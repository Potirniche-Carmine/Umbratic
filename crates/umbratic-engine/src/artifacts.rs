//! Artifacts: pages, documents and pictures an agent made to be looked at, kept per project so that they are found again
//! without the chat they came from.
//!
//! ```text
//! <data>/artifacts/
//!   <project>/<id>/          `artifact.json` and the file itself, named after its title
//!   claude/                  what the person's Claude account last listed (`list.json`), and the pages read from it
//! ```
//!
//! Those on the person's Claude account (claude.ai) are listed and read through Claude Code's own Artifact tool: there is
//! no command for it, so a session with that one tool makes the one call, and is ended as soon as the tool has answered.
//! What a page says never reaches a model that could act on it.

use std::collections::HashMap;
use std::path::{Component, Path, PathBuf};
use std::process::Stdio;
use std::sync::{LazyLock, Mutex};
use std::time::{Duration, UNIX_EPOCH};

use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use tokio::io::{AsyncBufReadExt, BufReader};
use tokio::sync::watch;

use crate::model::{Artifact, ClaudeArtifact, ClaudeArtifacts, ProviderId};
use crate::providers::Paths;
use crate::store::{now, random_id, remove_own_folder};

/// The largest file kept as an artifact: another computer takes 32 MB at most, and a picture goes as a `data:` URL.
const MOST_BYTES: u64 = 16 << 20;
const MOST_TITLE: usize = 120;
/// What the file viewer can show.
const KINDS: [&str; 13] = ["html", "htm", "md", "svg", "png", "jpg", "jpeg", "gif", "webp", "pdf", "csv", "docx", "pptx"];
const ABOUT: &str = "artifact.json";
const CLAUDE: &str = "claude";
const CLAUDE_LIMIT: Duration = Duration::from_secs(90);

/// What is kept beside an artifact's file.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct About {
    title: String,
    file: String,
    channel_id: String,
    provider: Option<ProviderId>,
    created_at: i64,
    updated_at: i64,
}

fn root(data: &Path) -> PathBuf {
    data.join("artifacts")
}

struct CachedList {
    dir_mtime_nanos: u128,
    items: Vec<Artifact>,
}

static CANONICAL_ROOTS: LazyLock<Mutex<HashMap<PathBuf, PathBuf>>> = LazyLock::new(Default::default);
static LIST_CACHE: LazyLock<Mutex<HashMap<(PathBuf, String), CachedList>>> = LazyLock::new(Default::default);
static CLAUDE_LIST_CACHE: LazyLock<Mutex<HashMap<PathBuf, (u64, u128, ClaudeArtifacts)>>> = LazyLock::new(Default::default);

fn modified_nanos(meta: &std::fs::Metadata) -> u128 {
    meta.modified()
        .ok()
        .and_then(|time| time.duration_since(UNIX_EPOCH).ok())
        .map_or(0, |since| since.as_nanos())
}

fn canonical_root(data: &Path) -> Option<PathBuf> {
    if let Some(cached) = CANONICAL_ROOTS.lock().unwrap_or_else(|poisoned| poisoned.into_inner()).get(data).cloned() {
        if cached.is_dir() {
            return Some(cached);
        }
    }
    let resolved = std::fs::canonicalize(root(data)).ok()?;
    CANONICAL_ROOTS
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .insert(data.to_path_buf(), resolved.clone());
    Some(resolved)
}

fn invalidate_list(data: &Path, project: &str) {
    LIST_CACHE
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .remove(&(data.to_path_buf(), project.to_owned()));
}

/// A name of Umbratic's own making, and so one folder deep: ids come back from a window or an agent.
fn plain(id: &str) -> bool {
    !id.is_empty() && id.len() <= 64 && id.chars().all(|ch| ch.is_ascii_alphanumeric() || ch == '-' || ch == '_')
}

fn folder(data: &Path, project: &str, id: &str) -> Result<PathBuf, String> {
    if plain(project) && plain(id) { Ok(root(data).join(project).join(id)) } else { Err("There is no such artifact.".to_owned()) }
}

fn about(folder: &Path) -> Option<About> {
    let about: About = serde_json::from_slice(&std::fs::read(folder.join(ABOUT)).ok()?).ok()?;
    let one = Path::new(&about.file).components().count() == 1 && matches!(Path::new(&about.file).components().next(), Some(Component::Normal(_)));
    one.then_some(about)
}

fn told(project: &str, id: &str, folder: &Path, about: About) -> Artifact {
    Artifact {
        id: id.to_owned(),
        project_id: project.to_owned(),
        channel_id: about.channel_id,
        title: about.title,
        path: folder.join(about.file).display().to_string(),
        provider: about.provider,
        created_at: about.created_at,
        updated_at: about.updated_at,
    }
}

/// A project's artifacts, the last changed first.
pub fn list(data: &Path, project: &str) -> Vec<Artifact> {
    if !plain(project) {
        return Vec::new();
    }
    let project_dir = root(data).join(project);
    let Ok(dir_meta) = std::fs::metadata(&project_dir) else {
        invalidate_list(data, project);
        return Vec::new();
    };
    let dir_mtime = modified_nanos(&dir_meta);
    let key = (data.to_path_buf(), project.to_owned());
    if let Some(cached) = LIST_CACHE.lock().unwrap_or_else(|poisoned| poisoned.into_inner()).get(&key) {
        if cached.dir_mtime_nanos == dir_mtime && dir_mtime != 0 {
            return cached.items.clone();
        }
    }
    let Ok(entries) = std::fs::read_dir(&project_dir) else {
        invalidate_list(data, project);
        return Vec::new();
    };
    let mut out: Vec<Artifact> = entries
        .flatten()
        .filter_map(|entry| {
            let id = entry.file_name().into_string().ok()?;
            Some(told(project, &id, &entry.path(), about(&entry.path())?))
        })
        .collect();
    out.sort_by(|a, b| b.updated_at.cmp(&a.updated_at).then_with(|| a.id.cmp(&b.id)));
    LIST_CACHE
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .insert(key, CachedList { dir_mtime_nanos: dir_mtime, items: out.clone() });
    out
}

/// The file name an artifact is kept by: its title's words, joined so that a link to it needs no escapes.
fn file_name(title: &str, extension: &str) -> String {
    let words: Vec<&str> = title.split(|ch: char| !ch.is_alphanumeric()).filter(|word| !word.is_empty()).collect();
    let name: String = words.join("-").chars().take(60).collect();
    format!("{}.{extension}", if name.is_empty() { "Artifact" } else { &name })
}

/// Keeps a copy of `source` as an artifact of `project`: a new one, or the next version of `id`. `within` are the
/// folders its file may come from: an agent has no other file of the person's kept or shown.
#[allow(clippy::too_many_arguments)]
pub fn save(data: &Path, project: &str, channel: &str, provider: Option<ProviderId>, title: &str, source: &Path, id: Option<&str>, within: &[PathBuf]) -> Result<Artifact, String> {
    let title = title.split_whitespace().collect::<Vec<_>>().join(" ");
    if title.is_empty() || title.chars().count() > MOST_TITLE {
        return Err(format!("An artifact needs a title of at most {MOST_TITLE} characters."));
    }
    let file = std::fs::canonicalize(source).map_err(|_| format!("{} could not be found.", source.display()))?;
    if !within.iter().filter_map(|folder| std::fs::canonicalize(folder).ok()).any(|folder| file.starts_with(folder)) {
        return Err("Only a file in this chat's folders, or a temporary one, can be kept as an artifact.".to_owned());
    }
    let extension = file.extension().and_then(|extension| extension.to_str()).unwrap_or_default().to_ascii_lowercase();
    if !KINDS.contains(&extension.as_str()) {
        return Err(format!("An artifact is one of: {}.", KINDS.join(", ")));
    }
    let metadata = std::fs::metadata(&file).map_err(|error| format!("{} could not be read: {error}.", file.display()))?;
    if !metadata.is_file() || metadata.len() > MOST_BYTES {
        return Err(format!("An artifact is a file of at most {} MB.", MOST_BYTES >> 20));
    }
    let at = now();
    let (id, before) = match id {
        Some(id) => {
            let before = about(&folder(data, project, id)?).ok_or("There is no such artifact in this project. Leave `id` out to make a new one.")?;
            (id.to_owned(), Some(before))
        }
        None => (random_id(8), None),
    };
    let folder = folder(data, project, &id)?;
    let cannot = |error: std::io::Error| format!("The artifact could not be kept: {error}.");
    std::fs::create_dir_all(&folder).map_err(cannot)?;
    let kept = About {
        file: file_name(&title, &extension),
        title,
        channel_id: channel.to_owned(),
        provider,
        created_at: before.as_ref().map_or(at, |before| before.created_at),
        updated_at: at,
    };
    // Whole or not at all: a window may be reading the version before.
    let coming = folder.join(".coming");
    std::fs::copy(&file, &coming).and_then(|_| std::fs::rename(&coming, folder.join(&kept.file))).map_err(cannot)?;
    std::fs::write(&coming, serde_json::to_vec(&kept).map_err(|error| error.to_string())?).and_then(|()| std::fs::rename(&coming, folder.join(ABOUT))).map_err(cannot)?;
    if let Some(old) = before.as_ref().filter(|before| before.file != kept.file) {
        let _ = std::fs::remove_file(folder.join(&old.file));
    }
    if before.is_some() {
        crate::previews::clear(&folder);
    }
    invalidate_list(data, project);
    Ok(told(project, &id, &folder, kept))
}

pub fn remove(data: &Path, project: &str, id: &str) -> Result<(), String> {
    let folder = folder(data, project, id)?;
    remove_own_folder(&root(data).join(project), &folder);
    invalidate_list(data, project);
    Ok(())
}

/// Forgets a project's artifacts, with the project.
pub fn remove_project(data: &Path, project: &str) {
    if plain(project) {
        remove_own_folder(&root(data), &root(data).join(project));
        invalidate_list(data, project);
    }
}

/// Whether `path` is an artifact's file, or a page read from the person's Claude account.
pub fn holds(data: &Path, path: &Path) -> bool {
    let (Some(root), Ok(path)) = (canonical_root(data), std::fs::canonicalize(path)) else { return false };
    path.starts_with(root)
        && path.is_file()
        && path.file_name().is_some_and(|name| {
            let name = name.to_string_lossy();
            name != ABOUT && name != "list.json" && !name.starts_with(".preview-")
        })
}

/// An artifact of the person's Claude account by its address, or None for an address that is not one: it goes into
/// what Claude Code is asked.
fn claude_address(url: &str) -> Option<&str> {
    let id = url.strip_prefix("https://claude.ai/artifact/").or_else(|| url.strip_prefix("https://claude.ai/code/artifact/"))?;
    plain(id).then_some(id)
}

/// What the Artifact tool answered `input`: its text for a model, and its data.
async fn ask_claude(paths: &Paths, data: &Path, input: &Value) -> Result<(String, Value), String> {
    let program = paths.find("claude").ok_or("Claude Code is not installed on this computer.")?;
    let place = root(data).join(CLAUDE);
    std::fs::create_dir_all(&place).map_err(|error| format!("{} could not be made: {error}.", place.display()))?;
    let prompt = format!("Call the Artifact tool once with exactly {input}");
    let mut child = paths
        .command(&program)
        .args(["-p", &prompt, "--model", "haiku", "--tools", "Artifact", "--allowedTools", "Artifact", "--strict-mcp-config", "--setting-sources", ""])
        .args(["--system-prompt", "You make the one tool call you are given.", "--no-session-persistence", "--output-format", "stream-json", "--verbose"])
        // The tool is off in a session without a terminal unless it is asked for.
        .env("CLAUDE_CODE_ARTIFACT", "1")
        .current_dir(&place)
        .stderr(Stdio::null())
        .spawn()
        .map_err(|error| format!("Claude Code could not be started: {error}."))?;
    let output = child.stdout.take().ok_or("Claude Code said nothing.")?;
    let answered = tokio::time::timeout(CLAUDE_LIMIT, async {
        let mut lines = BufReader::new(output).lines();
        while let Ok(Some(line)) = lines.next_line().await {
            if let Some(answer) = answer(&line, input) {
                return answer;
            }
        }
        Err("Claude Code gave no answer.".to_owned())
    })
    .await
    .unwrap_or_else(|_| Err("Claude Code took too long.".to_owned()));
    let _ = child.kill().await;
    answered
}

/// What one line of Claude Code's output settles: the tool's answer, or why there will be none. None goes on reading.
fn answer(line: &str, input: &Value) -> Option<Result<(String, Value), String>> {
    let said: Value = serde_json::from_str(line).ok()?;
    match said["type"].as_str()? {
        "system" if said["subtype"] == "init" => {
            let has = said["tools"].as_array().is_some_and(|tools| tools.iter().any(|tool| tool == "Artifact"));
            (!has).then(|| Err("Claude Code cannot reach your Claude artifacts. It needs a sign-in with a Claude plan, and a recent version.".to_owned()))
        }
        // Only the call that was asked for: any other is not let run on.
        "assistant" => said["message"]["content"]
            .as_array()?
            .iter()
            .any(|part| part["type"] == "tool_use" && (part["name"] != "Artifact" || part["input"] != *input))
            .then(|| Err("Claude Code did not do what was asked.".to_owned())),
        "user" => {
            let part = said["message"]["content"].as_array()?.iter().find(|part| part["type"] == "tool_result")?;
            let text = match &part["content"] {
                Value::String(text) => text.clone(),
                Value::Array(parts) => parts.iter().filter_map(|part| part["text"].as_str()).collect::<Vec<_>>().join("\n"),
                _ => String::new(),
            };
            Some(if part["is_error"] == true {
                Err(format!("Claude Code could not reach your Claude artifacts: {}", text.replace("<tool_use_error>", "").replace("</tool_use_error>", "")))
            } else {
                Ok((text, said["tool_use_result"].clone()))
            })
        }
        "result" => Some(Err(said["result"].as_str().filter(|why| !why.is_empty()).unwrap_or("Claude Code gave no answer.").to_owned())),
        _ => None,
    }
}

fn claude_listed(data: &Value) -> Option<Vec<ClaudeArtifact>> {
    let listed = data["artifacts"].as_array()?.iter().filter_map(|item| {
        let url = item["url"].as_str().filter(|url| claude_address(url).is_some())?;
        Some(ClaudeArtifact {
            title: item["title"].as_str().unwrap_or("Untitled").to_owned(),
            url: url.to_owned(),
            updated_at: item["updatedAt"].as_str().unwrap_or_default().to_owned(),
            // Docs, designs and the like are apps of claude.ai's own: only a web page has a source to draw here.
            page: item["listedKind"].as_str().is_none_or(|kind| kind.starts_with("web page")),
        })
    });
    Some(listed.collect())
}

/// The artifacts of the person's Claude account: as last listed, or asked anew with `refresh`.
pub async fn claude(paths: &Paths, data: &Path, refresh: bool) -> Result<ClaudeArtifacts, String> {
    let kept = root(data).join(CLAUDE).join("list.json");
    if !refresh {
        let Ok(meta) = std::fs::metadata(&kept) else {
            CLAUDE_LIST_CACHE.lock().unwrap_or_else(|poisoned| poisoned.into_inner()).remove(&kept);
            return Ok(ClaudeArtifacts::default());
        };
        let (len, mtime) = (meta.len(), modified_nanos(&meta));
        if let Some((c_len, c_mtime, cached)) = CLAUDE_LIST_CACHE.lock().unwrap_or_else(|poisoned| poisoned.into_inner()).get(&kept) {
            if *c_len == len && *c_mtime == mtime && mtime != 0 {
                return Ok(cached.clone());
            }
        }
        let parsed: ClaudeArtifacts = std::fs::read(&kept).ok().and_then(|bytes| serde_json::from_slice(&bytes).ok()).unwrap_or_default();
        CLAUDE_LIST_CACHE
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .insert(kept, (len, mtime, parsed.clone()));
        return Ok(parsed);
    }
    let (_, listed) = ask_claude(paths, data, &json!({"action": "list", "limit": 200})).await?;
    let items = claude_listed(&listed).ok_or("Claude Code listed no artifacts.")?;
    let listed = ClaudeArtifacts { at: Some(now()), items };
    if let Ok(bytes) = serde_json::to_vec(&listed) {
        if std::fs::write(&kept, bytes).is_ok() {
            if let Ok(meta) = std::fs::metadata(&kept) {
                CLAUDE_LIST_CACHE
                    .lock()
                    .unwrap_or_else(|poisoned| poisoned.into_inner())
                    .insert(kept, (meta.len(), modified_nanos(&meta), listed.clone()));
            }
        }
    }
    Ok(listed)
}

/// The page in what the Artifact tool answered a read: in the text itself, or in the file it says it saved.
fn claude_page(text: &str) -> Option<String> {
    if let Some((_, after)) = text.split_once("full HTML saved to ") {
        let end = after.find(".html")? + ".html".len();
        return std::fs::read_to_string(&after[..end]).ok();
    }
    let start = text.find("artifact-html>\n<").map(|at| at + "artifact-html>\n".len())?;
    let end = text.rfind("</cowritten-artifact-html>").or_else(|| text.rfind("</artifact-html>")).filter(|end| *end > start).unwrap_or(text.len());
    Some(text[start..end].trim_end().to_owned())
}

type ReadWaiter = watch::Receiver<Option<Result<PathBuf, String>>>;
static CLAUDE_READS: LazyLock<Mutex<HashMap<(String, String), ReadWaiter>>> = LazyLock::new(Default::default);

struct ReadGuard {
    key: (String, String),
    tx: Option<watch::Sender<Option<Result<PathBuf, String>>>>,
}

impl ReadGuard {
    fn finish(mut self, result: &Result<PathBuf, String>) {
        CLAUDE_READS.lock().unwrap_or_else(|poisoned| poisoned.into_inner()).remove(&self.key);
        if let Some(tx) = self.tx.take() {
            let _ = tx.send(Some(result.clone()));
        }
    }
}

impl Drop for ReadGuard {
    fn drop(&mut self) {
        if let Some(tx) = self.tx.take() {
            CLAUDE_READS.lock().unwrap_or_else(|poisoned| poisoned.into_inner()).remove(&self.key);
            let _ = tx.send(Some(Err("Claude Code read was stopped.".to_owned())));
        }
    }
}

fn claude_version(version: &str) -> String {
    version.chars().filter(char::is_ascii_alphanumeric).take(32).collect()
}

/// Where a version of a Claude artifact's page is kept, if its address is valid.
pub fn claude_page_path(data: &Path, url: &str, version: &str) -> Option<PathBuf> {
    let id = claude_address(url)?;
    Some(root(data).join(CLAUDE).join(id).join(format!("{}.html", claude_version(version))))
}

/// Whether this version of a Claude artifact's page is already saved on disk.
pub fn claude_has_version(data: &Path, url: &str, version: &str) -> bool {
    claude_page_path(data, url, version).is_some_and(|file| file.is_file())
}

/// Whether an error from `claude_read` means Claude Code cannot reach the person's Claude artifacts.
pub fn is_claude_unreachable(error: &str) -> bool {
    error.contains("cannot reach your Claude artifacts") || error.contains("not installed")
}

/// Reads a page of the person's Claude account, once for each version of it, and gives the file it is kept in.
/// Concurrent callers for the same address and version share the one read.
pub async fn claude_read(paths: &Paths, data: &Path, url: &str, version: &str) -> Result<PathBuf, String> {
    let id = claude_address(url).ok_or("That is not an artifact on claude.ai.")?;
    let version = claude_version(version);
    let folder = root(data).join(CLAUDE).join(id);
    let file = folder.join(format!("{version}.html"));
    if file.is_file() {
        return Ok(file);
    }
    let key = (id.to_owned(), version);
    let (mut waiting, guard) = {
        let mut inflight = CLAUDE_READS.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        if let Some(rx) = inflight.get(&key) {
            (Some(rx.clone()), None)
        } else {
            let (tx, rx) = watch::channel(None);
            inflight.insert(key.clone(), rx);
            (None, Some(ReadGuard { key, tx: Some(tx) }))
        }
    };
    if let Some(rx) = waiting.as_mut() {
        loop {
            if let Some(result) = rx.borrow().clone() {
                return result;
            }
            if rx.changed().await.is_err() {
                return Err("Claude Code read was stopped.".to_owned());
            }
        }
    }
    let guard = guard.expect("guard set when not waiting");
    let result = if file.is_file() {
        Ok(file)
    } else {
        match ask_claude(paths, data, &json!({"action": "read", "url": url})).await {
            Ok((text, _)) => match claude_page(&text) {
                Some(page) => {
                    remove_own_folder(&root(data).join(CLAUDE), &folder);
                    std::fs::create_dir_all(&folder)
                        .and_then(|()| std::fs::write(&file, page))
                        .map(|()| file)
                        .map_err(|error| format!("The page could not be kept: {error}."))
                }
                None => Err("This artifact has no page to show here. Open it on claude.ai.".to_owned()),
            },
            Err(error) => Err(error),
        }
    };
    guard.finish(&result);
    result
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn artifacts_are_kept_changed_listed_and_removed() {
        let scratch = tempfile::tempdir().unwrap();
        let (data, work) = (scratch.path().join("data"), scratch.path().join("work"));
        std::fs::create_dir_all(&work).unwrap();
        std::fs::write(work.join("a.html"), "<h1>One</h1>").unwrap();
        let within = [work.clone()];
        let save = |title: &str, file: &Path, id: Option<&str>| super::save(&data, "p1", "c1", Some(ProviderId::Codex), title, file, id, &within);

        let one = save("Sales: Q3/Q4", &work.join("a.html"), None).unwrap();
        assert!(one.path.ends_with("Sales-Q3-Q4.html"), "{}", one.path);
        std::fs::write(work.join("a.html"), "<h1>Two</h1>").unwrap();
        let two = save("Sales", &work.join("a.html"), Some(&one.id)).unwrap();
        assert_eq!((two.id.as_str(), two.created_at), (one.id.as_str(), one.created_at));
        assert_eq!(std::fs::read_to_string(&two.path).unwrap(), "<h1>Two</h1>");
        assert!(!Path::new(&one.path).exists(), "the version before goes when its name changes");
        assert_eq!(list(&data, "p1").len(), 1);
        assert!(list(&data, "p2").is_empty() && list(&data, "../p1").is_empty());
        assert!(holds(&data, Path::new(&two.path)) && !holds(&data, &work.join("a.html")));

        // Nothing from outside the chat's folders, nothing that is not shown here, and no made-up ids.
        std::fs::write(scratch.path().join("secret.md"), "x").unwrap();
        assert!(save("Out", &scratch.path().join("secret.md"), None).unwrap_err().contains("this chat's folders"));
        assert!(save("Out", &work.join("../secret.md"), None).is_err());
        #[cfg(unix)]
        {
            std::os::unix::fs::symlink(scratch.path().join("secret.md"), work.join("link.md")).unwrap();
            assert!(save("Out", &work.join("link.md"), None).is_err());
        }
        std::fs::write(work.join("run.sh"), "x").unwrap();
        assert!(save("Run", &work.join("run.sh"), None).unwrap_err().contains("one of"));
        assert!(save("Two", &work.join("a.html"), Some("nope")).is_err() && save("Two", &work.join("a.html"), Some("../p1")).is_err());
        assert!(save("  ", &work.join("a.html"), None).is_err());

        remove(&data, "p1", &one.id).unwrap();
        assert!(list(&data, "p1").is_empty() && remove(&data, "p1", "..").is_err());
    }

    #[test]
    fn claude_answers_are_read() {
        let input = json!({"action": "list"});
        let init = |tools: Value| json!({"type": "system", "subtype": "init", "tools": tools}).to_string();
        assert!(answer(&init(json!(["Artifact"])), &input).is_none());
        assert!(answer(&init(json!(["Read"])), &input).unwrap().unwrap_err().contains("sign-in"));
        let call = |input: Value| json!({"type": "assistant", "message": {"content": [{"type": "tool_use", "name": "Artifact", "input": input}]}}).to_string();
        assert!(answer(&call(input.clone()), &input).is_none());
        assert!(answer(&call(json!({"action": "delete"})), &input).unwrap().is_err());
        let result = json!({"type": "user", "message": {"content": [{"type": "tool_result", "content": "10 published"}]}, "tool_use_result": {"artifacts": [
            {"title": "Cinder", "url": "https://claude.ai/artifact/QPad", "updatedAt": "2026-08-31T21:35:52Z", "listedKind": "web page, not a Doc"},
            {"title": "Plan", "url": "https://claude.ai/artifact/HKDk", "updatedAt": "2026-12-18T16:31:36Z", "listedKind": "Docs"},
            {"title": "Elsewhere", "url": "https://example.com/artifact/x"}]}});
        let (text, data) = answer(&result.to_string(), &input).unwrap().unwrap();
        assert_eq!(text, "10 published");
        let listed = claude_listed(&data).unwrap();
        assert_eq!(listed.iter().map(|item| (item.title.as_str(), item.page)).collect::<Vec<_>>(), [("Cinder", true), ("Plan", false)]);
        assert!(claude_listed(&json!({})).is_none());

        assert_eq!(claude_page("[Artifact x; raw HTML follows]\ndata:\n<cowritten-artifact-html>\n<!doctype html><p>Hi</p>\n</cowritten-artifact-html>").as_deref(), Some("<!doctype html><p>Hi</p>"));
        let scratch = tempfile::tempdir().unwrap();
        let saved = scratch.path().join("artifact-1.html");
        std::fs::write(&saved, "<p>Big</p>").unwrap();
        assert_eq!(claude_page(&format!("49.4KB total — full HTML saved to {} — that file", saved.display())).as_deref(), Some("<p>Big</p>"));
        assert_eq!(claude_page("nothing"), None);
        assert!(claude_address("https://claude.ai/artifact/a\"}, {").is_none() && claude_address("https://claude.ai/chat/x").is_none());
    }
}
