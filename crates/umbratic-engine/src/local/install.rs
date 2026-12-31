//! Unified download and install pipeline: fetching archives/files with stall retry, SHA-256 checking,
//! unpacking, Splash/Strata installers, and GitHub release lookup.

use std::collections::HashMap;
use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::{Duration, Instant};

use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use tokio::io::{AsyncBufReadExt, AsyncReadExt, BufReader};

use crate::model::{LocalEngine, LocalStep};
use crate::providers;

use super::catalog::{
    downloads_from, engine_spec, is_build, llama_asset, macos_version, published, runs, splash_asset, strata_asset, tag_of, Entry, File, Release, Source,
    STRATA_CONTEXT,
};
use super::scan::Prepared;
use super::server::{free_port, splash_arguments, strata_config, strata_python, strata_update_arguments};
use super::{Local, Progress, ENGINE, INSTALLER, READY, STALL_RESTARTS, STOP_GRACE};

const GB: u64 = 1_000_000_000;
// `-q` comes first so the person's .curlrc is not read.
const CURL_FLAGS: &[&str] = &[
    "-q",
    "--fail",
    "--location",
    "--silent",
    "--show-error",
    "--proto",
    "=https,file",
    "--proto-redir",
    "=https",
    "--retry",
    "5",
    "--retry-delay",
    "3",
    "--connect-timeout",
    "30",
    "--continue-at",
    "-",
    "--output",
];

/// What one try of a download came to: done, or stopped for getting no further.
pub(super) enum Try {
    Done(Result<(), String>),
    Stalled { got_further: bool },
}

/// Whether a download gets further.
struct Watch {
    most: u64,
    since: Instant,
    got_further: bool,
}

impl Watch {
    /// The local models kept under `root`, as `catalog` offers them. Leaves nothing behind of a run of the engine that
    /// ended without stopping: an unpacking cut short, a server still running.
    fn new(done: u64) -> Watch {
        Watch { most: done, since: Instant::now(), got_further: false }
    }

    /// Told how far it is, whether it has got no further for `limit`.
    fn stalled(&mut self, done: u64, limit: Duration) -> bool {
        if done > self.most {
            self.most = done;
            self.since = Instant::now();
            self.got_further = true;
        }
        self.since.elapsed() >= limit
    }
}

/// Runs a download until it is done, starting it again each time it stalls; it fails once it has stalled
/// `STALL_RESTARTS` times in a row without getting any further.
pub(super) async fn restarting<F, Fut>(mut attempt: F) -> Result<(), String>
where
    F: FnMut() -> Fut,
    Fut: std::future::Future<Output = Try>,
{
    let mut in_a_row = 0;
    loop {
        match attempt().await {
            Try::Done(done) => return done,
            Try::Stalled { got_further } => {
                in_a_row = if got_further { 0 } else { in_a_row + 1 };
                crate::log_warn!("local", "a download got no further; starting it again ({in_a_row} in a row without progress)");
                if in_a_row >= STALL_RESTARTS {
                    return Err(
                        "The download stopped getting further. Check the internet connection, then download it again: it goes on from where it stopped."
                            .to_owned(),
                    );
                }
            }
        }
    }
}

pub(super) struct FetchTarget<'a> {
    pub(super) url: &'a str,
    pub(super) part: &'a Path,
    pub(super) size: u64,
}

struct SplashTarget<'a> {
    engine: &'a Path,
    model: &'a str,
    revision: Option<&'a str>,
    model_dir: &'a Path,
}

struct StrataRun<'a> {
    control: &'a Path,
    arguments: &'a [OsString],
    install: &'a Path,
}

/// One step in the unified install pipeline (used by models, engine updates, and dictation).
pub(super) enum Step {
    EnsureEngine { release: Release, total: u64 },
    FetchFiles { dir: PathBuf, files: Vec<File>, offset: u64, total: u64 },
    SplashInstall { model: String, revision: Option<String>, model_dir: PathBuf, offset: u64, total: u64, size: u64 },
    StrataInstall { family: String, model: String, model_dir: PathBuf, offset: u64, total: u64, size: u64 },
    MarkReady { dir: PathBuf, label: String },
}

/// What Strata's programs have said, from their JSON lines: the bytes of each file they fetch, and why they failed.
/// Its setup tells a file as `progress` with `done_bytes` of `total_bytes`, its update with `done` of `total`, each
/// with a `label`; a failure is an `error` with its `message` and `hint`, or an update's last line with `ok` false.
#[derive(Default)]
pub(super) struct StrataTold {
    fetched: HashMap<String, u64>,
    pub(super) failure: Option<String>,
    lines: u64,
}

impl StrataTold {
    pub(super) fn read(&mut self, line: &str) {
        self.lines += 1;
        let Ok(said) = serde_json::from_str::<Value>(line.trim()) else { return };
        match said["event"].as_str() {
            Some("progress") => {
                let label = said["label"].as_str().or(said["component"].as_str()).unwrap_or_default();
                let done = said["done_bytes"].as_u64().or(said["done"].as_u64());
                // Checking a file it fetched is no more of it.
                if let (false, Some(done)) = (label.starts_with("Verifying "), done) {
                    self.fetched.insert(label.to_owned(), done);
                }
            }
            Some("error") => {
                let msg = said["message"].as_str().unwrap_or("it failed.").trim().to_owned();
                self.failure = Some(match said["hint"].as_str().filter(|h| !h.trim().is_empty()) {
                    Some(h) => format!("{msg} {}", h.trim()),
                    None => msg,
                });
            }
            None if said["ok"] == false => {
                let why = said["error"]
                    .as_str()
                    .or(said["error"]["message"].as_str())
                    .map(str::to_owned)
                    .or_else(|| said["results"].as_array()?.iter().find_map(|r| r["error"].as_str().or(r["note"].as_str()).map(str::to_owned)));
                self.failure.get_or_insert(why.unwrap_or_else(|| "it did not finish.".to_owned()));
            }
            _ => {}
        }
    }

    pub(super) fn done(&self) -> u64 {
        self.fetched.values().sum()
    }
}

/// Where Splash records how its start on `port` goes, under the HOME it runs with.
fn splash_record(home: &Path, port: u16) -> PathBuf {
    home.join("Library/Application Support/Splash/runtime").join(format!("serve-{port}.json"))
}

/// The phase of a Splash start its record says, and why it failed when it did.
pub(super) fn splash_phase(record: &Path) -> Option<(String, Option<String>)> {
    let said: Value = serde_json::from_str(&std::fs::read_to_string(record).ok()?).ok()?;
    Some((said["phase"].as_str()?.to_owned(), said["failure"]["message"].as_str().map(str::to_owned)))
}

/// "Downloading unsloth/Qwen3.6-35B-A3B-GGUF: 4.26 of 12.29 GB (34%)": the repository and the bytes it has.
pub(super) fn splash_downloading(line: &str) -> Option<(String, u64)> {
    let (repo, rest) = line.trim().strip_prefix("Downloading ")?.split_once(": ")?;
    let done: f64 = rest.split_whitespace().next()?.parse().ok()?;
    Some((repo.to_owned(), (done * GB as f64) as u64))
}

fn splash_poll_result(record: &Path, said: &[String]) -> Option<Result<(), String>> {
    match splash_phase(record) {
        Some((p, _)) if matches!(p.as_str(), "loading" | "warming" | "ready") => Some(Ok(())),
        Some((p, why)) if p == "failed" => Some(Err(why.unwrap_or_else(|| tail(said)))),
        _ => None,
    }
}

fn splash_exit_result(record: &Path, status: std::io::Result<std::process::ExitStatus>, said: &[String]) -> Result<(), String> {
    match splash_phase(record) {
        Some((p, _)) if matches!(p.as_str(), "loading" | "warming" | "ready") => Ok(()),
        Some((_, Some(why))) => Err(why),
        _ => Err(format!("Splash stopped ({}): {}", status.map(|s| s.to_string()).unwrap_or_default(), tail(said))),
    }
}

/// The system's own curl and tar, never one found on the PATH: Windows 10 and later ship both, and their tar unpacks
/// zip archives too.
fn system_program(unix: &str, windows: &str) -> PathBuf {
    if cfg!(windows) {
        std::env::var_os("SystemRoot").map(PathBuf::from).unwrap_or_else(|| PathBuf::from("C:\\Windows")).join("System32").join(windows)
    } else {
        PathBuf::from(unix)
    }
}

/// Checks a file against its SHA-256.
async fn check(path: &Path, sha256: &str) -> Result<(), String> {
    let (path, expected) = (path.to_owned(), sha256.to_ascii_lowercase());
    let got = tokio::task::spawn_blocking(move || -> std::io::Result<String> {
        use std::io::Read;
        let mut file = std::fs::File::open(&path)?;
        let (mut hasher, mut buf) = (Sha256::new(), vec![0u8; 4 << 20]);
        loop {
            let n = file.read(&mut buf)?;
            if n == 0 {
                break;
            }
            hasher.update(&buf[..n]);
        }
        Ok(hasher.finalize().iter().map(|b| format!("{b:02x}")).collect())
    })
    .await
    .map_err(|e| e.to_string())?
    .map_err(|e| format!("The download could not be checked: {e}."))?;
    if got == expected {
        Ok(())
    } else {
        Err("The download was damaged: its checksum is not the published one. Try again.".to_owned())
    }
}

pub(super) fn size_of(path: &Path) -> u64 {
    std::fs::metadata(path).map(|m| m.len()).unwrap_or(0)
}

/// The bytes of the files in a folder and the folders in it. Links are not followed.
pub(super) fn on_disk(dir: &Path) -> u64 {
    let Ok(entries) = std::fs::read_dir(dir) else { return 0 };
    entries
        .flatten()
        .map(|e| match e.file_type() {
            Ok(k) if k.is_dir() => on_disk(&e.path()),
            Ok(k) if k.is_file() => e.metadata().map(|m| m.len()).unwrap_or(0),
            _ => 0,
        })
        .sum()
}

/// The last lines a program printed, for an error.
pub(super) fn tail(lines: &[String]) -> String {
    let lines: Vec<&str> = lines.iter().map(|l| l.trim()).filter(|l| !l.is_empty()).collect();
    let tail = lines[lines.len().saturating_sub(4)..].join("\n");
    let clipped: String = tail.chars().rev().take(600).collect::<Vec<_>>().into_iter().rev().collect();
    providers::strip_ansi(&clipped)
}

fn pipe_lines(stream: impl tokio::io::AsyncRead + Send + Unpin + 'static, tx: tokio::sync::mpsc::UnboundedSender<String>) {
    tokio::spawn(async move {
        let mut reader = BufReader::new(stream).lines();
        while let Ok(Some(line)) = reader.next_line().await {
            if tx.send(line).is_err() {
                break;
            }
        }
    });
}

pub(super) enum Tick {
    Continue(u64),
    Finish(Result<(), String>),
}

/// Waits on a child process while reading stdout/stderr lines and polling progress/stall every 500ms.
/// On early finish or stall, stops the process and returns `Err(Try)`.
pub(super) async fn run_watched<S>(
    (mut proc, mut lines): (providers::Process, tokio::sync::mpsc::UnboundedReceiver<String>),
    (initial, stall): (u64, Duration),
    state: &mut S,
    mut on_line: impl FnMut(&mut S, String),
    mut on_tick: impl FnMut(&mut S) -> Tick,
) -> Result<(providers::Process, std::io::Result<std::process::ExitStatus>), Try> {
    let (mut watch, mut open) = (Watch::new(initial), true);
    loop {
        tokio::select! {
            line = lines.recv(), if open => match line {
                Some(l) => on_line(state, l),
                None => open = false,
            },
            status = proc.child.wait() => {
                while let Ok(l) = lines.try_recv() { on_line(state, l); }
                return Ok((proc, status));
            }
            _ = tokio::time::sleep(Duration::from_millis(500)) => match on_tick(state) {
                Tick::Finish(res) => {
                    proc.stop(STOP_GRACE).await;
                    return Err(Try::Done(res));
                }
                Tick::Continue(done) if watch.stalled(done, stall) => {
                    proc.stop(STOP_GRACE).await;
                    return Err(Try::Stalled { got_further: watch.got_further });
                }
                Tick::Continue(_) => {}
            }
        }
    }
}

pub(super) fn read_tail(stream: Option<tokio::process::ChildStderr>) -> tokio::task::JoinHandle<String> {
    tokio::spawn(async move {
        let Some(mut stream) = stream else { return String::new() };
        let mut said = Vec::new();
        let _ = stream.read_to_end(&mut said).await;
        tail(&String::from_utf8_lossy(&said).lines().map(str::to_owned).collect::<Vec<_>>())
    })
}

impl Local {
    /// Runs an ordered install pipeline for a model, engine update, or dictation.
    pub(super) async fn run_steps(&self, id: &str, steps: &[Step]) -> Result<(), String> {
        for step in steps {
            match step {
                Step::EnsureEngine { release, total } => {
                    let dir = self.root.join("engines").join(&release.name);
                    let _one = self.fetching_engine.lock().await;
                    if !dir.join(READY).is_file() {
                        self.fetch_engine(id, release, *total).await?;
                    }
                }
                Step::FetchFiles { dir, files, offset, total } => {
                    std::fs::create_dir_all(dir).map_err(|e| format!("{} could not be made: {e}.", dir.display()))?;
                    let at = |done: u64, step: LocalStep| Progress { done: offset + done, total: *total, step: Some(step) };
                    self.fetch_files(id, dir, files, at).await?;
                }
                Step::SplashInstall { model, revision, model_dir, offset, total, size } => {
                    let engine = self.engine_dir().ok_or("This computer has no engine for local models.")?;
                    let target = SplashTarget { engine: &engine, model, revision: revision.as_deref(), model_dir };
                    let at = |done: u64, step: LocalStep| Progress { done: offset + done.min(*size), total: *total, step: Some(step) };
                    self.splash_install(id, &target, at).await?;
                }
                Step::StrataInstall { family, model, model_dir, offset, total, size } => {
                    let at = |done: u64, step: LocalStep| Progress { done: offset + done.min(*size), total: *total, step: Some(step) };
                    self.strata_install(id, (family, model), model_dir, at).await?;
                }
                Step::MarkReady { dir, label } => {
                    std::fs::write(dir.join(READY), b"").map_err(|e| format!("{label} could not be kept: {e}."))?;
                }
            }
        }
        Ok(())
    }

    pub(super) async fn fetch(&self, entry: &Entry) -> Result<(), String> {
        let release = self.release().ok_or("This computer has no engine for local models.")?;
        let engine_total = if self.engine_ready() { 0 } else { release.size };
        let total = engine_total + entry.size;
        let model_dir = self.model_dir(&entry.id);
        std::fs::create_dir_all(&model_dir).map_err(|e| format!("{} could not be made: {e}.", model_dir.display()))?;
        let main = match &entry.source {
            Source::Gguf { files } => Step::FetchFiles { dir: model_dir.clone(), files: files.clone(), offset: engine_total, total },
            Source::Splash { model, revision } => Step::SplashInstall {
                model: model.clone(),
                revision: revision.clone(),
                model_dir: model_dir.clone(),
                offset: engine_total,
                total,
                size: entry.size,
            },
            Source::Strata { family, model } => Step::StrataInstall {
                family: family.clone(),
                model: model.clone(),
                model_dir: model_dir.clone(),
                offset: engine_total,
                total,
                size: entry.size,
            },
            Source::Brought { .. } => return Err("A model brought into the models folder is not downloaded.".to_owned()),
        };
        let steps = [
            Step::EnsureEngine { release: release.clone(), total: entry.size + release.size },
            main,
            Step::MarkReady { dir: model_dir, label: entry.name.clone() },
        ];
        self.run_steps(&entry.id, &steps).await
    }

    /// What a brought model wants before it runs: the engine, and on a Mac the draft model Splash runs it with.
    pub(super) async fn fetch_for_brought(&self, entry: &Entry) -> Result<(), String> {
        let catalog = self.catalog.as_ref().ok_or("This computer has no engine for local models.")?;
        let release = self.release().ok_or("This computer has no engine for local models.")?;
        let size = release.size;
        self.run_steps(&entry.id, &[Step::EnsureEngine { release, total: size }]).await?;
        if catalog.engine != LocalEngine::Splash {
            return Ok(());
        }
        self.progress(&entry.id, Progress { done: 0, total: 0, step: Some(LocalStep::Checking) });
        if let Prepared::Wants(repo) = self.prepare_brought(&entry.id).await? {
            self.fetch_draft(&entry.id, &repo).await?;
            self.progress(&entry.id, Progress { done: 0, total: 0, step: Some(LocalStep::Checking) });
            if let Some(b) = self.held().brought.iter_mut().find(|b| b.id == entry.id) {
                b.prepared = None;
            }
            if let Prepared::Wants(repo) = self.prepare_brought(&entry.id).await? {
                return Err(format!("Splash did not find its draft model, {repo}, after downloading it."));
            }
        }
        Ok(())
    }

    pub(super) async fn bring_engine(&self, engine: LocalEngine, release: &Release) -> Result<(), String> {
        let engines = self.root.join("engines");
        let dir = engines.join(&release.name);
        self.run_steps(ENGINE, &[Step::EnsureEngine { release: release.clone(), total: release.size }]).await?;
        if !runs(engine, &dir) {
            crate::store::remove_own_folder(&engines, &dir);
            return Err(format!("{} is not made as Umbratic expects, so it is not used.", release.name));
        }
        self.use_engine(Some(release)).await?;
        // Strata's engine for the graphics card goes with its Control: once a model is here to run on it, the new
        // Control brings it up to what it runs with.
        let installed = self.catalog.as_ref().is_some_and(|c| c.models.iter().any(|e| self.model_dir(&e.id).join(READY).is_file()));
        if engine == LocalEngine::Strata && installed {
            let update = strata_update_arguments();
            self.strata(ENGINE, &StrataRun { control: &dir, arguments: &update, install: &self.root.join("strata") }, |_| Progress {
                done: 0,
                total: 0,
                step: Some(LocalStep::Engine),
            })
            .await
            .map_err(|why| format!("Strata could not bring its engine up to date: {why}"))?;
        }
        Ok(())
    }

    /// The newest release an engine's makers publish, with the archive for this computer. Splash's newest release has
    /// it. llama.cpp's archives are in its builds, "b13361", and a numbered release names the build it is in a file.
    /// Strata's newest release has its Control, of a version of its own: "strata-control-0.1.84-windows-x86_64.zip".
    pub(super) async fn newest_release(&self, engine: LocalEngine, from: &str) -> Result<Release, String> {
        let spec = engine_spec(engine);
        let mut said = self.asked(&format!("{from}/repos/{}/releases/latest", spec.repo)).await?;
        match engine {
            LocalEngine::Splash => {
                let tag = tag_of(&said)?;
                let macos = macos_version().and_then(|v| v.split('.').next()?.parse::<u64>().ok()).unwrap_or(0);
                let names = said["assets"].as_array().into_iter().flatten().filter_map(|a| a["name"].as_str());
                let asset = splash_asset(names, tag, macos).ok_or("The newest Splash has no download for this Mac's macOS.")?;
                published(&said, format!("{}{tag}", spec.prefix), from, |n| n == asset)
            }
            LocalEngine::Llamacpp => {
                if !is_build(tag_of(&said)?) {
                    let url = said["assets"]
                        .as_array()
                        .into_iter()
                        .flatten()
                        .find(|a| a["name"] == "nightly-tag.txt")
                        .and_then(|a| a["browser_download_url"].as_str())
                        .filter(|u| downloads_from(u, from));
                    let build = self.fetched(url.ok_or("The newest llama.cpp does not name its build.")?).await?;
                    let build = build.trim();
                    if !is_build(build) {
                        return Err("The newest llama.cpp does not name its build.".to_owned());
                    }
                    said = self.asked(&format!("{from}/repos/{}/releases/tags/{build}", spec.repo)).await?;
                }
                let tag = tag_of(&said)?;
                let asset = llama_asset(tag, std::env::consts::OS, std::env::consts::ARCH).ok_or("llama.cpp has no build for this computer.")?;
                published(&said, format!("{}{tag}", spec.prefix), from, |n| n == asset)
            }
            LocalEngine::Strata => {
                let names = said["assets"].as_array().into_iter().flatten().filter_map(|a| a["name"].as_str());
                let (asset, ver) = strata_asset(names).ok_or("The newest Strata has no Control for Windows.")?;
                let (asset, ver) = (asset.to_owned(), ver.to_owned());
                published(&said, format!("{}{ver}", spec.prefix), from, |n| n == asset)
            }
        }
    }

    /// What an address answers, as JSON.
    async fn asked(&self, url: &str) -> Result<Value, String> {
        serde_json::from_str(&self.fetched(url).await?).map_err(|_| "The newest release could not be read.".to_owned())
    }

    /// What an address answers, with `curl`: a small text.
    async fn fetched(&self, url: &str) -> Result<String, String> {
        let failed = |why: String| format!("The newest release could not be looked up: {why}");
        let args: Vec<OsString> = [
            "-q",
            "--fail",
            "--location",
            "--silent",
            "--show-error",
            "--proto",
            "=https,file",
            "--proto-redir",
            "=https",
            "--connect-timeout",
            "20",
            "--max-time",
            "60",
            "--max-filesize",
            "4000000",
            "--header",
            "Accept: application/vnd.github+json",
            url,
        ]
        .iter()
        .map(OsString::from)
        .collect();
        let mut curl = providers::start_process(
            &system_program("/usr/bin/curl", "curl.exe"),
            &args,
            &self.environment(None, true),
            None,
            (Stdio::null(), Stdio::piped(), Stdio::piped()),
        )
        .map_err(|e| failed(format!("{e}.")))?;
        let complaints = read_tail(curl.child.stderr.take());
        let mut said = Vec::new();
        if let Some(mut output) = curl.child.stdout.take() {
            let _ = output.read_to_end(&mut said).await;
        }
        let status = curl.child.wait().await.map_err(|e| failed(format!("{e}.")))?;
        curl.ended();
        if !status.success() {
            let why = complaints.await.unwrap_or_default();
            return Err(failed(if why.is_empty() { format!("curl ended with {status}.") } else { why }));
        }
        Ok(String::from_utf8_lossy(&said).into_owned())
    }

    async fn fetch_checked(
        &self,
        id: &str,
        target: &FetchTarget<'_>,
        (sha256, dest, label): (&str, &Path, &str),
        at: impl Fn(u64, LocalStep) -> Progress,
    ) -> Result<(), String> {
        self.curl(id, target, |done| at(done, LocalStep::Model)).await?;
        self.progress(id, at(target.size, LocalStep::Checking));
        check(target.part, sha256).await.inspect_err(|_| {
            let _ = std::fs::remove_file(target.part);
        })?;
        std::fs::rename(target.part, dest).map_err(|e| format!("{label} could not be kept: {e}."))
    }

    /// Fetches a model's files into `dir`, each checked against its SHA-256 before it takes its name. One that is
    /// here whole is left as it is.
    pub(super) async fn fetch_files(&self, id: &str, dir: &Path, files: &[File], at: impl Fn(u64, LocalStep) -> Progress) -> Result<(), String> {
        let mut before = 0;
        for file in files {
            let path = dir.join(&file.name);
            if !path.is_file() || size_of(&path) != file.size {
                let part = dir.join(format!("{}.part", file.name));
                self.fetch_checked(id, &FetchTarget { url: &file.url, part: &part, size: file.size }, (&file.sha256, &path, &file.name), |done, step| {
                    at(before + done, step)
                })
                .await?;
            }
            before += file.size;
        }
        Ok(())
    }

    /// Fetches the engine's archive, checks it, and unpacks it into `engines/`.
    pub(super) async fn fetch_engine(&self, id: &str, release: &Release, total: u64) -> Result<(), String> {
        let (downloads, engines) = (self.root.join("downloads"), self.root.join("engines"));
        std::fs::create_dir_all(&downloads)
            .and_then(|()| std::fs::create_dir_all(&engines))
            .map_err(|e| format!("The engine's folder could not be made: {e}."))?;
        let file = release.url.rsplit('/').next().unwrap_or("engine");
        let (part, archive) = (downloads.join(format!("{file}.part")), downloads.join(file));
        self.fetch_checked(id, &FetchTarget { url: &release.url, part: &part, size: release.size }, (&release.sha256, &archive, "The engine"), |done, step| {
            Progress { done, total, step: Some(if step == LocalStep::Model { LocalStep::Engine } else { step }) }
        })
        .await?;
        let unpacking = engines.join(format!("{}.tmp", release.name));
        crate::store::remove_own_folder(&engines, &unpacking);
        std::fs::create_dir_all(&unpacking).map_err(|e| format!("The engine could not be unpacked: {e}."))?;
        let args: Vec<OsString> = vec!["-xf".into(), archive.clone().into(), "-C".into(), unpacking.clone().into()];
        let mut tar = providers::start_process(
            &system_program("/usr/bin/tar", "tar.exe"),
            &args,
            &self.environment(None, false),
            None,
            (Stdio::null(), Stdio::null(), Stdio::piped()),
        )
        .map_err(|e| format!("The engine could not be unpacked: {e}."))?;
        let complaints = read_tail(tar.child.stderr.take());
        let status = tar.child.wait().await.map_err(|e| format!("The engine could not be unpacked: {e}."))?;
        tar.ended();
        if !status.success() {
            return Err(format!("The engine could not be unpacked: {}", complaints.await.unwrap_or_default()));
        }
        // An archive that holds one folder is that folder.
        let listed: Vec<PathBuf> = std::fs::read_dir(&unpacking).map(|es| es.flatten().map(|e| e.path()).collect()).unwrap_or_default();
        let unpacked = match listed.as_slice() {
            [only] if only.is_dir() => only.clone(),
            _ => unpacking.clone(),
        };
        let dir = engines.join(&release.name);
        crate::store::remove_own_folder(&engines, &dir);
        std::fs::rename(&unpacked, &dir).map_err(|e| format!("The engine could not be kept: {e}."))?;
        crate::store::remove_own_folder(&engines, &unpacking);
        let _ = std::fs::remove_file(&archive);
        std::fs::write(dir.join(READY), b"").map_err(|e| format!("The engine could not be kept: {e}."))
    }

    /// Downloads `url` into `part` with `curl`, going on from what `part` holds, and tells how far it got. Started again
    /// when it gets no further (`restarting`).
    pub(super) async fn curl(&self, id: &str, target: &FetchTarget<'_>, at: impl Fn(u64) -> Progress) -> Result<(), String> {
        let at = &at;
        restarting(move || self.curl_once(id, target, at)).await
    }

    async fn curl_once(&self, id: &str, target: &FetchTarget<'_>, at: &impl Fn(u64) -> Progress) -> Try {
        let (url, part, size) = (target.url, target.part, target.size);
        let had = size_of(part);
        if had == size {
            return Try::Done(Ok(()));
        }
        if had > size {
            let _ = std::fs::remove_file(part);
        }
        let args: Vec<OsString> = CURL_FLAGS.iter().map(OsString::from).chain([part.as_os_str().to_owned(), OsString::from(url)]).collect();
        let mut curl = match providers::start_process(
            &system_program("/usr/bin/curl", "curl.exe"),
            &args,
            &self.environment(None, true),
            None,
            (Stdio::null(), Stdio::null(), Stdio::piped()),
        ) {
            Ok(c) => c,
            Err(e) => return Try::Done(Err(format!("The download could not be started: {e}."))),
        };
        let complaints = read_tail(curl.child.stderr.take());
        let (_, rx) = tokio::sync::mpsc::unbounded_channel();
        let (curl, status) = match run_watched(
            (curl, rx),
            (size_of(part), self.stall),
            &mut (),
            |_, _| {},
            |_| {
                let done = size_of(part).min(size);
                self.progress(id, at(done));
                Tick::Continue(done)
            },
        )
        .await
        {
            Ok(done) => done,
            Err(early) => return early,
        };
        let status = match status {
            Ok(s) => s,
            Err(e) => return Try::Done(Err(format!("The download stopped: {e}."))),
        };
        curl.ended();
        if !status.success() {
            let said = complaints.await.unwrap_or_default();
            return Try::Done(Err(format!("The download stopped: {}", if said.is_empty() { format!("curl ended with {status}.") } else { said })));
        }
        Try::Done(match size_of(part) {
            got if got == size => Ok(()),
            got => {
                let _ = std::fs::remove_file(part);
                Err(format!("The download was {got} bytes where {size} were expected. Try again."))
            }
        })
    }

    /// Has Splash download a model and its draft into the model's own HOME and install them, as its own first start
    /// does: it is started online, and stopped as it starts to load the model, by which point it has installed it.
    /// Started again when it gets no further (`restarting`): it goes on from what it fetched.
    async fn splash_install(&self, id: &str, target: &SplashTarget<'_>, at: impl Fn(u64, LocalStep) -> Progress) -> Result<(), String> {
        let at = &at;
        restarting(move || async move {
            match self.splash_once(id, target, at).await {
                Ok(done) => done,
                Err(why) => Try::Done(Err(why)),
            }
        })
        .await
        .map_err(|why| format!("Splash could not install the model: {why}"))
    }

    async fn splash_once(&self, id: &str, target: &SplashTarget<'_>, at: &impl Fn(u64, LocalStep) -> Progress) -> Result<Try, String> {
        let (engine, model, revision, model_dir) = (target.engine, target.model, target.revision, target.model_dir);
        let home = model_dir.join("home");
        std::fs::create_dir_all(&home).map_err(|e| format!("The model's folder could not be made: {e}."))?;
        let port = free_port()?;
        let record = splash_record(&home, port);
        let _ = std::fs::remove_file(&record);
        let mut args = splash_arguments(model, revision, port);
        args.retain(|a| a != "--offline");
        let mut splash = providers::start_process(
            &engine.join("python/bin/python3"),
            &args,
            &self.environment(Some(&home), true),
            Some(engine),
            (Stdio::null(), Stdio::piped(), Stdio::piped()),
        )
        .map_err(|e| format!("Splash could not be started: {e}."))?;
        // So that a run of the engine that ends without stopping it leaves it to the next to stop (`tidy`).
        let installer = model_dir.join(INSTALLER);
        if let Some(pid) = splash.id() {
            let _ = std::fs::write(&installer, json!({"pid": pid}).to_string());
        }
        let (lines_tx, lines) = tokio::sync::mpsc::unbounded_channel();
        if let Some(o) = splash.child.stdout.take() {
            pipe_lines(o, lines_tx.clone());
        }
        if let Some(e) = splash.child.stderr.take() {
            pipe_lines(e, lines_tx.clone());
        }
        drop(lines_tx);
        let hub = home.join(".cache/huggingface/hub");
        let had = on_disk(&hub);
        let mut seen = (HashMap::<String, u64>::new(), Vec::<String>::new());
        // Whatever Splash writes, the model's files or its own, is getting further.
        let outcome = match run_watched(
            (splash, lines),
            (on_disk(&home), self.stall),
            &mut seen,
            |(fetched, said), l| {
                if let Some((repo, done)) = splash_downloading(&l) {
                    fetched.insert(repo, done);
                }
                said.push(l);
                if said.len() > 40 {
                    said.remove(0);
                }
            },
            |(fetched, said)| {
                if let Some(res) = splash_poll_result(&record, said) {
                    return Tick::Finish(res);
                }
                let told: u64 = fetched.values().sum();
                self.progress(id, at(told.max(on_disk(&hub).saturating_sub(had)), LocalStep::Model));
                Tick::Continue(told.max(on_disk(&home)))
            },
        )
        .await
        {
            Ok((splash, status)) => {
                splash.stop(STOP_GRACE).await;
                Try::Done(splash_exit_result(&record, status, &seen.1))
            }
            Err(early) => early,
        };
        if matches!(outcome, Try::Done(Ok(()))) {
            self.progress(id, at(u64::MAX, LocalStep::Checking));
        }
        let _ = std::fs::remove_file(&installer);
        let _ = std::fs::remove_file(&record);
        Ok(outcome)
    }

    /// Has Strata install a model into its folder: the engine for this computer's graphics card first, when Strata has
    /// none usable here yet (`update --want-engine`, which fetches it from Strata's signed feed), then the model with
    /// Strata's setup, which fetches its files, checks each, and writes the configuration it is served with into the
    /// same folder. Both go on from what they fetched when started again.
    async fn strata_install(&self, id: &str, (family, model): (&str, &str), model_dir: &Path, at: impl Fn(u64, LocalStep) -> Progress) -> Result<(), String> {
        let control = self.engine_dir().ok_or("This computer has no engine for local models.")?;
        if !self.strata_engine_usable(&control, model_dir).await {
            let update = strata_update_arguments();
            self.strata(id, &StrataRun { control: &control, arguments: &update, install: model_dir }, |_| at(0, LocalStep::Engine))
                .await
                .map_err(|why| format!("Strata could not install its engine: {why}"))?;
        }
        let mut setup: Vec<OsString> =
            ["setup.py", "--yes", "--no-start", "--output", "jsonl", "--family", family, "--model", model, "--data-dir"].iter().map(OsString::from).collect();
        setup.extend([model_dir.as_os_str().to_owned(), "--context".into(), STRATA_CONTEXT.to_string().into()]);
        self.strata(id, &StrataRun { control: &control, arguments: &setup, install: model_dir }, |done| at(done, LocalStep::Model))
            .await
            .map_err(|why| format!("Strata could not install the model: {why}"))?;
        strata_config(model_dir).map(|_| ()).ok_or_else(|| "Strata's setup wrote no configuration for the model.".to_owned())
    }

    /// Whether Strata has an engine it can run on this computer (`components engine`), which reads only its files.
    async fn strata_engine_usable(&self, control: &Path, install: &Path) -> bool {
        let args: Vec<OsString> = ["strata.py", "components", "engine", "--output", "json"].iter().map(OsString::from).collect();
        let Ok(mut asking) = providers::start_process(
            &strata_python(control),
            &args,
            &self.strata_environment(install, false),
            Some(control),
            (Stdio::null(), Stdio::piped(), Stdio::null()),
        ) else {
            return false;
        };
        let mut out = String::new();
        if let Some(mut stdout) = asking.child.stdout.take() {
            let _ = tokio::time::timeout(Duration::from_secs(60), (&mut stdout).take(1 << 20).read_to_string(&mut out)).await;
        }
        let status = tokio::time::timeout(Duration::from_secs(5), asking.child.wait()).await;
        asking.ended();
        matches!(status, Ok(Ok(s)) if s.success()) && serde_json::from_str::<Value>(out.trim()).is_ok_and(|s| s["ok"] == true)
    }

    /// Runs one of Strata Control's programs that say how they go in JSON lines (`--output jsonl`), in `control`, its
    /// folder, with Strata's own state kept in Umbratic's and `install` the folder it writes a model's configuration
    /// to. How many bytes it has fetched is told as it goes. Started again when it gets no further (`restarting`): Strata
    /// goes on from what it fetched.
    async fn strata(&self, id: &str, run: &StrataRun<'_>, at: impl Fn(u64) -> Progress) -> Result<(), String> {
        let at = &at;
        restarting(move || async move { self.strata_once(id, run, at).await }).await
    }

    async fn strata_once(&self, id: &str, run: &StrataRun<'_>, at: &impl Fn(u64) -> Progress) -> Try {
        let (control, arguments, install) = (run.control, run.arguments, run.install);
        let mut strata = match providers::start_process(
            &strata_python(control),
            arguments,
            &self.strata_environment(install, true),
            Some(control),
            (Stdio::null(), Stdio::piped(), Stdio::piped()),
        ) {
            Ok(s) => s,
            Err(e) => return Try::Done(Err(format!("Strata could not be started: {e}."))),
        };
        let complaints = read_tail(strata.child.stderr.take());
        let (lines_tx, lines) = tokio::sync::mpsc::unbounded_channel();
        if let Some(out) = strata.child.stdout.take() {
            pipe_lines(out, lines_tx);
        }
        let mut told = StrataTold::default();
        // Every line it writes is getting further, as is every byte it fetches.
        let (strata, status) = match run_watched(
            (strata, lines),
            (0, self.stall),
            &mut told,
            |t, l| t.read(&l),
            |t| {
                self.progress(id, at(t.done()));
                Tick::Continue(t.done() + t.lines)
            },
        )
        .await
        {
            Ok(done) => done,
            Err(early) => return early,
        };
        strata.ended();
        match status {
            Ok(s) if s.success() && told.failure.is_none() => Try::Done(Ok(())),
            Ok(s) => {
                let said = complaints.await.unwrap_or_default();
                Try::Done(Err(told.failure.unwrap_or_else(|| if said.is_empty() { format!("it ended with {s}.") } else { said })))
            }
            Err(e) => Try::Done(Err(format!("it stopped: {e}."))),
        }
    }
}
