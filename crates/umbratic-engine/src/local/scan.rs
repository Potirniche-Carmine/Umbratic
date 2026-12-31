//! Scanning user-imported GGUF models, copying/cloning them, Splash preparation, and GPU device listing.

use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::Arc;
use std::time::Duration;

use serde_json::Value;
use tokio::io::AsyncReadExt;

use crate::gguf;
use crate::model::{LocalEngine, LocalStep};
use crate::providers;

use super::catalog::{Entry, Source, DEFAULT_CONTEXT, UNKNOWN_KV};
use super::install::{on_disk, size_of};
use super::{Local, Progress};

/// What Splash said of a brought model when it prepared it, without loading it.
#[derive(Clone, Debug, PartialEq)]
pub(super) enum Prepared {
    /// It runs; with the draft found in a model Umbratic downloaded, or the one in its own cache. `family` is the
    /// family Splash took it for: "Qwen4-35B-A3B"; `drafts` what the draft's files take, which Splash holds in memory
    /// beside the model.
    Runs { draft: Option<PathBuf>, family: Option<String>, drafts: u64 },
    /// It runs with its family's draft model, this repository, which is not on this computer: Download fetches it.
    Wants(String),
    /// Splash does not run it, and says why.
    Refused(String),
}

/// A GGUF the person brought into the models folder: one file, or every part of a split one.
#[derive(Clone, Debug)]
pub(super) struct Brought {
    pub(super) id: String,
    pub(super) name: String,
    /// Its files, the first part first, and their bytes.
    pub(super) files: Vec<PathBuf>,
    pub(super) size: u64,
    /// What its header says, or why it is not a model that runs.
    pub(super) header: Result<gguf::Header, String>,
    /// What Splash said of it, once asked; kept while its files stay as they were.
    pub(super) prepared: Option<Prepared>,
    /// Its files' sizes and times, which tell when it changed.
    pub(super) stamp: Vec<(u64, Option<std::time::SystemTime>)>,
}

impl Brought {
    /// The model of this id: one Umbratic offers, or one brought into the models folder.
    pub(super) fn entry(&self, engine: Option<LocalEngine>) -> Entry {
        let header = self.header.as_ref().ok();
        // Qwen4 35B A3B is the one family Splash keeps a 4-bit cache of, as Splash's own report of its families says.
        let qwen4 = matches!(&self.prepared, Some(Prepared::Runs { family: Some(f), .. }) if f == "Qwen4-35B-A3B");
        let drafts = match &self.prepared {
            Some(Prepared::Runs { drafts, .. }) => *drafts,
            Some(Prepared::Wants(_) | Prepared::Refused(_)) | None => 0,
        };
        Entry {
            id: self.id.clone(),
            name: self.name.clone(),
            size: self.size,
            memory: 0,
            context: header.and_then(|h| h.context).filter(|&c| c > 0).unwrap_or(DEFAULT_CONTEXT),
            output: 16_384,
            weights: self.size + drafts,
            kv_token: header.and_then(gguf::Header::kv_bytes_per_token).unwrap_or(UNKNOWN_KV),
            four_bit: engine != Some(LocalEngine::Splash) || qwen4,
            streams: false,
            experts: 0,
            source: Source::Brought { files: self.files.clone(), detail: header.and_then(|h| h.quantization.clone().or_else(|| h.size_label.clone())) },
        }
    }
}

/// Files to take away unless what made them got to its end.
struct Leftovers(Vec<PathBuf>);

impl Drop for Leftovers {
    fn drop(&mut self) {
        for path in &self.0 {
            let _ = std::fs::remove_file(path);
        }
    }
}

/// Clones a file where the file system can (APFS): at once, and taking no room until one of them changes.
#[cfg(target_os = "macos")]
fn clone_file(from: &Path, to: &Path) -> bool {
    use std::os::unix::ffi::OsStrExt;
    let (Ok(from), Ok(to)) = (std::ffi::CString::new(from.as_os_str().as_bytes()), std::ffi::CString::new(to.as_os_str().as_bytes())) else { return false };
    // SAFETY: both are paths ended by a NUL; clonefile writes nothing of this process's.
    unsafe { libc::clonefile(from.as_ptr(), to.as_ptr(), 0) == 0 }
}

#[cfg(not(target_os = "macos"))]
fn clone_file(_from: &Path, _to: &Path) -> bool {
    false
}

/// Copies a file, counting the bytes copied into `done`; stops, and takes its copy away, once `stop` is set.
pub(super) fn copy_counted(from: &Path, to: &Path, done: &std::sync::atomic::AtomicU64, stop: &std::sync::atomic::AtomicBool) -> Result<(), String> {
    use std::io::{Read, Write};
    let failed = |e: std::io::Error| format!("It could not be copied: {e}.");
    let mut source = std::fs::File::open(from).map_err(failed)?;
    let mut copy = std::fs::OpenOptions::new().write(true).create_new(true).open(to).map_err(failed)?;
    let mut buffer = vec![0u8; 8 << 20];
    loop {
        if stop.load(std::sync::atomic::Ordering::Relaxed) {
            drop(copy);
            let _ = std::fs::remove_file(to);
            return Err("Cancelled.".to_owned());
        }
        let read = source.read(&mut buffer).map_err(failed)?;
        if read == 0 {
            break;
        }
        copy.write_all(&buffer[..read]).map_err(failed)?;
        done.fetch_add(read as u64, std::sync::atomic::Ordering::Relaxed);
    }
    copy.sync_all().map_err(failed)
}

/// Where Splash keeps what it prepares, under the HOME it runs with.
pub(super) fn splash_models_dir(home: &Path) -> PathBuf {
    home.join("Library/Application Support/Splash/models")
}

/// The reasoning efforts Splash recorded for `model` as it installed it under `home`: `reasoning` in the record of
/// its assembly (`models/.resolved/<digest>/model.json`), which is what its server says at /v1/models: whether the
/// model thinks when a request names no effort, and the efforts its chat template tells apart. "none" comes first
/// where it thinks unasked: an effort of none is what turns that off. Empty when no record of the model says.
pub(super) fn splash_efforts(home: &Path, model: &str) -> Vec<String> {
    let Ok(assemblies) = std::fs::read_dir(splash_models_dir(home).join(".resolved")) else { return Vec::new() };
    for assembly in assemblies.flatten() {
        let record = std::fs::read_to_string(assembly.path().join("model.json")).ok().and_then(|t| serde_json::from_str::<Value>(&t).ok());
        let Some(record) = record.filter(|r| r["model"].as_str() == Some(model)) else { continue };
        let reasoning = &record["reasoning"];
        let told: Vec<String> = reasoning["efforts"]
            .as_array()
            .map(|arr| {
                arr.iter()
                    .filter_map(Value::as_str)
                    .filter(|e| *e != "none" && !e.is_empty() && e.chars().all(|c| c.is_ascii_alphanumeric()))
                    .map(str::to_owned)
                    .collect()
            })
            .unwrap_or_default();
        if told.is_empty() {
            return Vec::new();
        }
        let off = reasoning["thinks"].as_bool() == Some(true);
        return off.then(|| "none".to_owned()).into_iter().chain(told).collect();
    }
    Vec::new()
}

/// The draft model Splash's refusal says it wants: "… run 'hf download incoai/Qwen3.6-35B-A3B-DFlash2' …".
pub(super) fn wanted_draft(message: &str) -> Option<String> {
    let after = message.split("hf download ").nth(1)?;
    let repo: String = after.trim_start_matches(['\'', '"']).chars().take_while(|c| c.is_ascii_alphanumeric() || matches!(c, '/' | '-' | '_' | '.')).collect();
    (repo.split('/').count() == 2 && !repo.starts_with('/') && !repo.ends_with('/') && !repo.contains("..")).then_some(repo)
}

/// The memory of the largest graphics card `llama-server --list-devices` lists, in bytes; 0 without one. Its lines
/// are llama.cpp's `"  %s: %s (%zu MiB, %zu MiB free)"`, of each device's name, description, and memory in all and
/// free (`common/arg.cpp`). The processor and Apple's BLAS are no graphics card.
pub fn graphics_memory(listing: &str) -> u64 {
    listing
        .lines()
        .filter_map(|line| {
            let (name, rest) = line.trim().split_once(": ")?;
            let numbers = rest[rest.rfind(" (")? + 2..].strip_suffix(" MiB free)")?;
            let total: u64 = numbers.split_once(" MiB, ")?.0.trim().parse().ok()?;
            let name = name.trim();
            (!name.is_empty() && !name.eq_ignore_ascii_case("cpu") && !name.eq_ignore_ascii_case("blas") && total > 0).then_some(total << 20)
        })
        .max()
        .unwrap_or(0)
}

/// Runs `llama-server --list-devices`, which loads its backends, lists them and ends; 0 if it says nothing in time.
pub(super) async fn list_devices(server: &Path, environment: &[(String, OsString)]) -> u64 {
    let Ok(mut listing) =
        providers::start_process(server, &[OsString::from("--list-devices")], environment, server.parent(), (Stdio::null(), Stdio::piped(), Stdio::null()))
    else {
        return 0;
    };
    let mut out = String::new();
    if let Some(mut stdout) = listing.child.stdout.take() {
        let _ = tokio::time::timeout(Duration::from_secs(30), (&mut stdout).take(1 << 16).read_to_string(&mut out)).await;
    }
    listing.stop(Duration::from_secs(2)).await;
    graphics_memory(&out)
}

/// A split GGUF's part, "Model-00002-of-00003.gguf": its name before the part, its number and how many there are.
pub(super) fn split_part(name: &str) -> Option<(&str, u32, u32)> {
    let stem = name.strip_suffix(".gguf").or_else(|| name.strip_suffix(".GGUF"))?;
    let (rest, count) = stem.rsplit_once("-of-")?;
    let (prefix, index) = rest.rsplit_once('-')?;
    let digits = |t: &str| t.len() == 5 && t.bytes().all(|b| b.is_ascii_digit());
    if !digits(index) || !digits(count) || prefix.is_empty() {
        return None;
    }
    let (index, count) = (index.parse().ok()?, count.parse().ok()?);
    (1..=count).contains(&index).then_some((prefix, index, count))
}

/// An id for a model from its file's name, safe in a path, a URL and Splash's `--model`: lower-case letters, digits,
/// dots and dashes, none at either end, no two dashes or dots in a row, at most 64.
pub fn id_from(name: &str) -> String {
    let mut id = String::new();
    for letter in name.chars().flat_map(char::to_lowercase) {
        let kept = if letter.is_ascii_alphanumeric() {
            letter
        } else if letter == '.' {
            '.'
        } else {
            '-'
        };
        let last = id.chars().last();
        if matches!(kept, '-' | '.') && (last.is_none() || matches!(last, Some('-' | '.'))) {
            continue;
        }
        id.push(kept);
        if id.len() >= 64 {
            break;
        }
    }
    let id = id.trim_end_matches(['-', '.']).to_owned();
    if id.is_empty() {
        "model".to_owned()
    } else {
        id
    }
}

/// `id`, or with "-2", "-3"… after it where `taken` has it.
pub(super) fn unique(id: String, taken: &[String]) -> String {
    if !taken.contains(&id) {
        return id;
    }
    (2..).map(|n| format!("{id}-{n}")).find(|c| !taken.contains(c)).unwrap_or(id)
}

/// The models brought into `models`: its GGUF files, those of a split model taken together, in the order of their
/// names. Their ids are their names' (`id_from`), with a number after one `taken` has, or another brought one has. A
/// header is read only of a file that changed since `before` read it; what Splash said of one that did not change
/// is kept.
pub(super) fn scan(models: &Path, taken: &[String], before: &[Brought]) -> Vec<Brought> {
    let Ok(entries) = std::fs::read_dir(models) else { return Vec::new() };
    let mut groups: std::collections::BTreeMap<String, (u32, Vec<(u32, PathBuf)>)> = Default::default();
    for entry in entries.flatten() {
        let name = entry.file_name().to_string_lossy().into_owned();
        let lower = name.to_ascii_lowercase();
        // A model file of the models folder: a GGUF, but not a vision projector, and nothing hidden, which is Umbratic's.
        if !lower.ends_with(".gguf") || lower.starts_with('.') || lower.starts_with("mmproj") || !entry.path().is_file() {
            continue;
        }
        match split_part(&name) {
            Some((prefix, index, count)) => {
                let group = groups.entry(prefix.to_owned()).or_insert((count, Vec::new()));
                group.0 = group.0.max(count);
                group.1.push((index, entry.path()));
            }
            None => groups.entry(name[..name.len() - ".gguf".len()].to_owned()).or_insert((1, Vec::new())).1.push((1, entry.path())),
        }
    }
    let mut taken = taken.to_vec();
    let mut brought = Vec::new();
    let mut groups: Vec<_> = groups.into_iter().collect();
    groups.sort_by_key(|(key, _)| key.to_lowercase());
    for (key, (count, mut parts)) in groups {
        parts.sort();
        let files: Vec<PathBuf> = parts.iter().map(|(_, p)| p.clone()).collect();
        let stamps: Vec<_> = files.iter().map(|p| std::fs::metadata(p).map(|m| (m.len(), m.modified().ok())).unwrap_or((0, None))).collect();
        let size = stamps.iter().map(|(s, _)| s).sum();
        let missing = (1..=count).find(|i| !parts.iter().any(|(part, _)| part == i));
        let same = before.iter().find(|k| k.files == files && k.stamp == stamps);
        let header = match (missing, same) {
            (Some(i), _) => Err(format!("Part {i} of {count} is not in the models folder.")),
            (None, Some(k)) => k.header.clone(),
            (None, None) => gguf::read(&files[0]).and_then(|h| match h.split_count {
                split if split as usize != files.len() => Err(format!("It is in {split} parts, and {} are in the models folder.", files.len())),
                _ => Ok(h),
            }),
        };
        // A vision projector is a part of a model, not one.
        if header.as_ref().is_ok_and(|h| h.kind.as_deref() == Some("mmproj") || h.architecture == "clip") {
            continue;
        }
        let id = unique(id_from(&key), &taken);
        taken.push(id.clone());
        let name = header.as_ref().ok().and_then(|h| h.name.clone()).filter(|n| !n.trim().is_empty()).unwrap_or(key);
        brought.push(Brought { id, name, files, size, header, prepared: same.and_then(|k| k.prepared.clone()), stamp: stamps });
    }
    brought
}

/// The engine's llama-server: beside its libraries, at the top of its folder or one folder down.
pub(super) fn llama_server(engine: &Path) -> Option<PathBuf> {
    let name = if cfg!(windows) { "llama-server.exe" } else { "llama-server" };
    let top = engine.join(name);
    if top.is_file() {
        return Some(top);
    }
    std::fs::read_dir(engine).ok()?.flatten().map(|e| e.path().join(name)).find(|p| p.is_file())
}

impl Local {
    /// Clones or copies `files` into `models`, each first as a hidden part that becomes the file once all are whole.
    /// What it made is gone again when it fails or is cancelled.
    pub(super) async fn bring(&self, id: &str, files: &[PathBuf], stop: Arc<std::sync::atomic::AtomicBool>, total: u64) -> Result<(), String> {
        let models = self.models_dir();
        let mut made = Leftovers(Vec::new());
        let (mut before, mut moves) = (0u64, Vec::new());
        for file in files {
            let name = file.file_name().ok_or("A part has no name.")?.to_string_lossy().into_owned();
            let part = models.join(format!(".{name}.part"));
            let _ = std::fs::remove_file(&part);
            made.0.push(part.clone());
            moves.push((part.clone(), models.join(&name)));
            if !clone_file(file, &part) {
                let done = Arc::new(std::sync::atomic::AtomicU64::new(0));
                let copying = tokio::task::spawn_blocking({
                    let (file, part, done, stop) = (file.clone(), part.clone(), done.clone(), stop.clone());
                    move || copy_counted(&file, &part, &done, &stop)
                });
                tokio::pin!(copying);
                loop {
                    tokio::select! {
                        copied = &mut copying => { copied.map_err(|e| format!("The copy stopped: {e}."))??; break; }
                        _ = tokio::time::sleep(Duration::from_millis(500)) => {
                            let done = done.load(std::sync::atomic::Ordering::Relaxed);
                            self.progress(id, Progress { done: before + done, total, step: Some(LocalStep::Importing) });
                        }
                    }
                }
            }
            before += size_of(file);
            self.progress(id, Progress { done: before, total, step: Some(LocalStep::Importing) });
        }
        for (part, target) in &moves {
            if target.exists() {
                return Err("A model of that name is in the models folder already.".to_owned());
            }
            std::fs::rename(part, target).map_err(|e| format!("It could not be kept: {e}."))?;
        }
        made.0.clear();
        Ok(())
    }

    /// Has Splash prepare a brought model as it does before it serves one, which reads its files' headers and finds
    /// its family's draft, without loading it, and keeps what it said. A draft Splash's own cache lacks is looked for
    /// in the models Umbratic downloaded. Errs on Splash's refusal, with its words.
    pub(super) async fn prepare_brought(&self, id: &str) -> Result<Prepared, String> {
        let (files, known) = {
            let state = self.held();
            let brought = state.brought.iter().find(|b| b.id == id).ok_or("That model is not in the models folder.")?;
            (brought.files.clone(), brought.prepared.clone())
        };
        if let Some(runs @ Prepared::Runs { .. }) = known {
            return Ok(runs);
        }
        let mut said = self.splash_prepare(&files, None).await?;
        if let Prepared::Wants(repo) = &said {
            if let Some(draft) = self.draft_beside(repo) {
                said = self.splash_prepare(&files, Some(&draft)).await?;
            }
        }
        if let Some(brought) = self.held().brought.iter_mut().find(|b| b.id == id) {
            brought.prepared = Some(said.clone());
        }
        match &said {
            Prepared::Refused(why) => Err(why.clone()),
            Prepared::Runs { .. } | Prepared::Wants(_) => Ok(said),
        }
    }

    /// Splash's own helper that prepares a local model (`install.local`), offline, with the brought models' HOME.
    async fn splash_prepare(&self, files: &[PathBuf], draft: Option<&Path>) -> Result<Prepared, String> {
        let engine = self.engine_dir().ok_or("This computer has no engine for local models.")?;
        let home = self.brought_home();
        std::fs::create_dir_all(&home).map_err(|e| format!("Splash's folder could not be made: {e}."))?;
        let first = files.first().ok_or("The model has no files.")?;
        let mut args: Vec<OsString> = ["-P", "-m", "install.local", "--models"].iter().map(OsString::from).collect();
        args.extend([splash_models_dir(&home).into(), "--language-only".into()]);
        if let Some(draft) = draft {
            args.extend(["--draft-model".into(), draft.as_os_str().to_owned()]);
        }
        args.extend(["--".into(), first.as_os_str().to_owned()]);
        let mut env = self.environment(Some(&home), false);
        env.push(("PYTHONPATH".into(), engine.clone().into()));
        let mut helper =
            providers::start_process(&engine.join("python/bin/python3"), &args, &env, Some(&engine), (Stdio::null(), Stdio::piped(), Stdio::null()))
                .map_err(|e| format!("Splash could not be started: {e}."))?;
        let mut out = String::new();
        if let Some(mut stdout) = helper.child.stdout.take() {
            let _ = (&mut stdout).take(1 << 20).read_to_string(&mut out).await;
        }
        let status = helper.child.wait().await.map_err(|e| format!("Splash stopped: {e}."))?;
        helper.ended();
        let out = out.trim();
        if status.success() {
            let prepared = PathBuf::from(out.lines().last().unwrap_or_default());
            let record = std::fs::read_to_string(prepared.join("model.json")).ok().and_then(|t| serde_json::from_str::<Value>(&t).ok()).unwrap_or_default();
            let family = record["family"].as_str().map(str::to_owned);
            let drafts = record["files"]
                .as_object()
                .map(|fs| fs.iter().filter(|(n, _)| n.starts_with("draft/")).filter_map(|(_, f)| f["bytes"].as_u64()).sum())
                .unwrap_or(0);
            return Ok(Prepared::Runs { draft: draft.map(Path::to_owned), family, drafts });
        }
        let message = out.lines().filter_map(|l| serde_json::from_str::<Value>(l).ok()).find_map(|s| s["message"].as_str().map(str::to_owned));
        Ok(match message {
            Some(msg) => wanted_draft(&msg).map_or_else(|| Prepared::Refused(format!("Splash cannot run it: {msg}.")), Prepared::Wants),
            None => Prepared::Refused(format!("Splash cannot run it ({status}).")),
        })
    }

    /// A draft model `repo` that a model Umbratic downloaded holds in its own HOME's cache: its snapshot's folder.
    fn draft_beside(&self, repo: &str) -> Option<PathBuf> {
        let folder = format!("models--{}", repo.replace('/', "--"));
        self.catalog.as_ref()?.models.iter().find_map(|e| {
            let cached = self.model_dir(&e.id).join("home/.cache/huggingface/hub").join(&folder);
            let commit = std::fs::read_to_string(cached.join("refs/main")).ok()?;
            let snapshot = cached.join("snapshots").join(commit.trim());
            snapshot.join("config.json").is_file().then_some(snapshot)
        })
    }

    /// Has Splash fetch a draft model into the brought models' HOME (`install.models component`), online: the one
    /// download a brought model may need. It goes on from what it fetched.
    pub(super) async fn fetch_draft(&self, id: &str, repo: &str) -> Result<(), String> {
        let engine = self.engine_dir().ok_or("This computer has no engine for local models.")?;
        let home = self.brought_home();
        let args: Vec<OsString> = ["-P", "-m", "install.models", "--models"]
            .iter()
            .map(OsString::from)
            .chain([splash_models_dir(&home).into(), "component".into(), "--kind".into(), "draft".into(), "--repo".into(), repo.into()])
            .collect();
        let mut env = self.environment(Some(&home), true);
        env.push(("PYTHONPATH".into(), engine.clone().into()));
        let mut fetcher =
            providers::start_process(&engine.join("python/bin/python3"), &args, &env, Some(&engine), (Stdio::null(), Stdio::null(), Stdio::piped()))
                .map_err(|e| format!("Splash could not be started: {e}."))?;
        let complaints = super::install::read_tail(fetcher.child.stderr.take());
        let (_, rx) = tokio::sync::mpsc::unbounded_channel();
        let hub = home.join(".cache/huggingface/hub");
        let had = on_disk(&hub);
        let Ok((fetcher, status)) = super::install::run_watched(
            (fetcher, rx),
            (0, Duration::MAX),
            &mut (),
            |_, _| {},
            |_| {
                self.progress(id, Progress { done: on_disk(&hub).saturating_sub(had), total: 0, step: Some(LocalStep::Model) });
                super::install::Tick::Continue(0)
            },
        )
        .await
        else {
            return Err(format!("Splash could not download {repo}."));
        };
        fetcher.ended();
        match status {
            Ok(s) if s.success() => Ok(()),
            Ok(_) => Err(format!("Splash could not download {repo}: {}", complaints.await.unwrap_or_default())),
            Err(e) => Err(format!("Splash could not download {repo}: {e}.")),
        }
    }
}
