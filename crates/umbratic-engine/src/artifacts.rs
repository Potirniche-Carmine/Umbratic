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

use std::collections::{HashMap, HashSet};
use std::path::{Component, Path, PathBuf};
use std::process::Stdio;
use std::sync::{LazyLock, Mutex};
use std::time::{Duration, UNIX_EPOCH};

use base64::Engine as _;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use tokio::io::{AsyncBufReadExt, BufReader};
use tokio::sync::{watch, Semaphore};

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
/// Limits for inlining a multi-file Claude artifact into one self-contained HTML page.
const MAX_BUNDLE_FILE_BYTES: u64 = 6 << 20;
const MAX_BUNDLE_TOTAL_BYTES: u64 = 12 << 20;
const MAX_PATHS_PER_CALL: usize = 40;
const MAX_CONCURRENT_FILE_READS: usize = 2;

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
        let listed_kind = item["listedKind"].as_str();
        Some(ClaudeArtifact {
            title: item["title"].as_str().unwrap_or("Untitled").to_owned(),
            url: url.to_owned(),
            updated_at: item["updatedAt"].as_str().unwrap_or_default().to_owned(),
            // Docs, designs and the like are apps of claude.ai's own: only a web page has a source to draw here.
            page: listed_kind.is_none_or(|kind| kind.starts_with("web page")),
            kind: listed_kind
                .map(|kind| kind.split(',').next().unwrap_or("").trim().to_owned())
                .unwrap_or_default(),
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

type ReadKey = (PathBuf, String, String);
type ReadWaiter = watch::Receiver<Option<Result<PathBuf, String>>>;
static CLAUDE_READS: LazyLock<Mutex<HashMap<ReadKey, ReadWaiter>>> = LazyLock::new(Default::default);
/// Versions whose multi-file bundling failed once in this engine run; we keep serving their plain page without retrying
/// in a loop until the engine restarts.
static CLAUDE_BUNDLE_FAILED: LazyLock<Mutex<HashSet<ReadKey>>> = LazyLock::new(Default::default);

struct ReadGuard {
    key: ReadKey,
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

fn read_key(data: &Path, id: &str, version: &str) -> ReadKey {
    let base = std::fs::canonicalize(data).unwrap_or_else(|_| data.to_path_buf());
    (base, id.to_owned(), version.to_owned())
}

fn bundle_failed(key: &ReadKey) -> bool {
    CLAUDE_BUNDLE_FAILED.lock().unwrap_or_else(|poisoned| poisoned.into_inner()).contains(key)
}

fn mark_bundle_failed(key: ReadKey) {
    CLAUDE_BUNDLE_FAILED.lock().unwrap_or_else(|poisoned| poisoned.into_inner()).insert(key);
}

// ---------------------------------------------------------------------------
// Multi-file Claude artifact bundling: pure HTML/CSS reference collection,
// path normalization, file selection, verification, and self-contained rewrite.
// ---------------------------------------------------------------------------

#[derive(Clone, Debug, PartialEq, Eq)]
struct ListedFile {
    /// Original path as returned by the Artifact tool's file list.
    path: String,
    /// Normalized relative path (no leading `/`, `.`, `..`, query or fragment).
    norm: String,
    content_type: String,
    size_bytes: u64,
    sha256: String,
}

#[derive(Clone, Debug)]
struct FetchedFile {
    content_type: String,
    bytes: Vec<u8>,
}

fn has_url_scheme(s: &str) -> bool {
    let bytes = s.as_bytes();
    if bytes.is_empty() || !bytes[0].is_ascii_alphabetic() {
        return false;
    }
    for &b in &bytes[1..] {
        if b == b':' {
            return true;
        }
        if !(b.is_ascii_alphanumeric() || b == b'+' || b == b'-' || b == b'.') {
            return false;
        }
    }
    false
}

fn hex_val(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    }
}

fn percent_decode(s: &str) -> String {
    let bytes = s.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' && i + 2 < bytes.len() {
            if let (Some(hi), Some(lo)) = (hex_val(bytes[i + 1]), hex_val(bytes[i + 2])) {
                out.push((hi << 4) | lo);
                i += 3;
                continue;
            }
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8(out).unwrap_or_else(|e| String::from_utf8_lossy(e.as_bytes()).into_owned())
}

fn unescape_html_attr(s: &str) -> String {
    if !s.contains('&') {
        return s.to_owned();
    }
    s.replace("&amp;", "&")
        .replace("&quot;", "\"")
        .replace("&#39;", "'")
        .replace("&apos;", "'")
        .replace("&lt;", "<")
        .replace("&gt;", ">")
}

fn ref_fragment(raw: &str) -> Option<&str> {
    let trimmed = raw.trim();
    trimmed.find('#').map(|i| &trimmed[i..])
}

fn parent_dir(path: &str) -> &str {
    path.rsplit_once('/').map_or("", |(dir, _)| dir)
}

/// Normalizes a local artifact reference against `base_dir` (empty string = artifact root).
/// Returns `None` for external URLs, schemes, anchors, empty paths, or paths escaping the root.
fn normalize_ref(raw: &str, base_dir: &str) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.starts_with('#') || trimmed.starts_with("//") || has_url_scheme(trimmed) {
        return None;
    }
    let no_frag = trimmed.split_once('#').map_or(trimmed, |(before, _)| before);
    let no_query = no_frag.split_once('?').map_or(no_frag, |(before, _)| before);
    if no_query.is_empty() {
        return None;
    }
    let decoded = percent_decode(no_query);
    let combined = if let Some(rooted) = decoded.strip_prefix('/') {
        rooted.to_owned()
    } else if base_dir.is_empty() {
        decoded
    } else {
        format!("{base_dir}/{decoded}")
    };
    let mut parts: Vec<&str> = Vec::new();
    for seg in combined.split('/') {
        match seg {
            "" | "." => {}
            ".." => {
                parts.pop()?;
            }
            other => parts.push(other),
        }
    }
    if parts.is_empty() {
        None
    } else {
        Some(parts.join("/"))
    }
}

fn push_unique(out: &mut Vec<String>, seen: &mut HashSet<String>, path: String) {
    if seen.insert(path.clone()) {
        out.push(path);
    }
}

fn data_url_for(content_type: &str, bytes: &[u8]) -> String {
    let mime = if content_type.is_empty() { "application/octet-stream" } else { content_type };
    format!("data:{mime};base64,{}", base64::engine::general_purpose::STANDARD.encode(bytes))
}

fn sha256_hex(bytes: &[u8]) -> String {
    let digest = Sha256::digest(bytes);
    let mut out = String::with_capacity(64);
    for byte in digest {
        use std::fmt::Write as _;
        let _ = write!(&mut out, "{byte:02x}");
    }
    out
}

/// Escapes `</{tag}` (case-insensitive) as `<\/{tag}` so inlined CSS/JS cannot close its enclosing element.
fn escape_closing_tag(content: &str, tag: &str) -> String {
    let bytes = content.as_bytes();
    let tag_bytes = tag.as_bytes();
    let needle_len = 2 + tag_bytes.len();
    if bytes.len() < needle_len {
        return content.to_owned();
    }
    let mut out = String::with_capacity(content.len());
    let mut last = 0;
    let mut i = 0;
    while i + needle_len <= bytes.len() {
        if bytes[i] == b'<'
            && bytes[i + 1] == b'/'
            && bytes[i + 2..i + needle_len].eq_ignore_ascii_case(tag_bytes)
        {
            out.push_str(&content[last..i]);
            out.push_str("<\\/");
            out.push_str(&content[i + 2..i + needle_len]);
            i += needle_len;
            last = i;
        } else {
            i += 1;
        }
    }
    if last == 0 {
        content.to_owned()
    } else {
        out.push_str(&content[last..]);
        out
    }
}

/// Parses an HTML `srcset` attribute into `(url, descriptor)` pairs without splitting on commas inside `data:` URLs.
fn parse_srcset(value: &str) -> Vec<(String, String)> {
    let bytes = value.as_bytes();
    let len = bytes.len();
    let mut out = Vec::new();
    let mut i = 0;
    while i < len {
        while i < len && (bytes[i].is_ascii_whitespace() || bytes[i] == b',') {
            i += 1;
        }
        if i >= len {
            break;
        }
        let url_start = i;
        while i < len && !bytes[i].is_ascii_whitespace() {
            i += 1;
        }
        let mut url = &value[url_start..i];
        if let Some(stripped) = url.strip_suffix(',') {
            url = stripped;
            if !url.is_empty() {
                out.push((url.to_owned(), String::new()));
            }
            continue;
        }
        while i < len && bytes[i].is_ascii_whitespace() {
            i += 1;
        }
        let desc_start = i;
        let mut parens = 0usize;
        while i < len {
            match bytes[i] {
                b'(' => parens += 1,
                b')' => parens = parens.saturating_sub(1),
                b',' if parens == 0 => break,
                _ => {}
            }
            i += 1;
        }
        let desc = value[desc_start..i].trim();
        if !url.is_empty() {
            out.push((url.to_owned(), desc.to_owned()));
        }
        if i < len && bytes[i] == b',' {
            i += 1;
        }
    }
    out
}

// --- CSS scanner ---

enum CssToken {
    Url { start: usize, end: usize, raw: String },
    Import { start: usize, end: usize, raw: String, rest: String },
}

fn is_css_ident_char(b: u8) -> bool {
    b.is_ascii_alphanumeric() || b == b'-' || b == b'_'
}

fn skip_css_ws_and_comments(bytes: &[u8], mut i: usize) -> usize {
    let len = bytes.len();
    loop {
        while i < len && bytes[i].is_ascii_whitespace() {
            i += 1;
        }
        if i + 1 < len && bytes[i] == b'/' && bytes[i + 1] == b'*' {
            i += 2;
            while i + 1 < len && !(bytes[i] == b'*' && bytes[i + 1] == b'/') {
                i += 1;
            }
            i = if i + 1 < len { i + 2 } else { len };
        } else {
            break;
        }
    }
    i
}

fn parse_css_string(css: &str, start: usize) -> Option<(String, usize)> {
    let bytes = css.as_bytes();
    let quote = *bytes.get(start)?;
    if quote != b'"' && quote != b'\'' {
        return None;
    }
    let mut out = String::new();
    let mut i = start + 1;
    while i < bytes.len() {
        if bytes[i] == b'\\' && i + 1 < bytes.len() {
            let next = bytes[i + 1];
            if next == b'\n' {
                i += 2;
                continue;
            }
            out.push(next as char);
            i += 2;
            continue;
        }
        if bytes[i] == quote {
            return Some((out, i + 1));
        }
        let ch = css[i..].chars().next()?;
        out.push(ch);
        i += ch.len_utf8();
    }
    None
}

fn parse_css_url_fn(css: &str, start: usize) -> Option<(String, usize)> {
    let bytes = css.as_bytes();
    if start + 4 > bytes.len() || !bytes[start..start + 4].eq_ignore_ascii_case(b"url(") {
        return None;
    }
    let i = skip_css_ws_and_comments(bytes, start + 4);
    if i >= bytes.len() {
        return None;
    }
    if bytes[i] == b'"' || bytes[i] == b'\'' {
        let (val, after) = parse_css_string(css, i)?;
        let after = skip_css_ws_and_comments(bytes, after);
        if bytes.get(after) == Some(&b')') {
            return Some((val, after + 1));
        }
        return None;
    }
    let mut val = String::new();
    let mut j = i;
    while j < bytes.len() {
        if bytes[j] == b'\\' && j + 1 < bytes.len() {
            val.push(bytes[j + 1] as char);
            j += 2;
            continue;
        }
        if bytes[j] == b')' {
            return Some((val.trim().to_owned(), j + 1));
        }
        let ch = css[j..].chars().next()?;
        val.push(ch);
        j += ch.len_utf8();
    }
    None
}

fn scan_css(css: &str) -> Vec<CssToken> {
    let bytes = css.as_bytes();
    let len = bytes.len();
    let mut tokens = Vec::new();
    let mut i = 0;
    while i < len {
        // Comments
        if i + 1 < len && bytes[i] == b'/' && bytes[i + 1] == b'*' {
            i += 2;
            while i + 1 < len && !(bytes[i] == b'*' && bytes[i + 1] == b'/') {
                i += 1;
            }
            i = if i + 1 < len { i + 2 } else { len };
            continue;
        }
        // Quoted strings outside url()/@import
        if bytes[i] == b'"' || bytes[i] == b'\'' {
            if let Some((_, after)) = parse_css_string(css, i) {
                i = after;
                continue;
            }
            i += 1;
            continue;
        }
        // @import
        if bytes[i] == b'@'
            && i + 7 <= len
            && bytes[i..i + 7].eq_ignore_ascii_case(b"@import")
            && (i + 7 == len || !is_css_ident_char(bytes[i + 7]))
        {
            let rule_start = i;
            let after_kw = skip_css_ws_and_comments(bytes, i + 7);
            let parsed = if after_kw < len && (bytes[after_kw] == b'"' || bytes[after_kw] == b'\'') {
                parse_css_string(css, after_kw)
            } else {
                parse_css_url_fn(css, after_kw)
            };
            if let Some((raw, after_url)) = parsed {
                let mut j = after_url;
                let mut parens = 0usize;
                while j < len {
                    if j + 1 < len && bytes[j] == b'/' && bytes[j + 1] == b'*' {
                        j += 2;
                        while j + 1 < len && !(bytes[j] == b'*' && bytes[j + 1] == b'/') {
                            j += 1;
                        }
                        j = if j + 1 < len { j + 2 } else { len };
                        continue;
                    }
                    if bytes[j] == b'"' || bytes[j] == b'\'' {
                        if let Some((_, after_s)) = parse_css_string(css, j) {
                            j = after_s;
                            continue;
                        }
                    }
                    match bytes[j] {
                        b'(' => parens += 1,
                        b')' => parens = parens.saturating_sub(1),
                        b';' if parens == 0 => break,
                        _ => {}
                    }
                    j += 1;
                }
                let rest = css[after_url..j].trim().to_owned();
                let rule_end = if j < len && bytes[j] == b';' { j + 1 } else { j };
                tokens.push(CssToken::Import { start: rule_start, end: rule_end, raw, rest });
                i = rule_end;
                continue;
            }
        }
        // url(...)
        if (bytes[i] == b'u' || bytes[i] == b'U')
            && (i == 0 || !is_css_ident_char(bytes[i - 1]))
            && i + 4 <= len
            && bytes[i..i + 4].eq_ignore_ascii_case(b"url(")
        {
            if let Some((raw, end)) = parse_css_url_fn(css, i) {
                tokens.push(CssToken::Url { start: i, end, raw });
                i = end;
                continue;
            }
        }
        i += 1;
    }
    tokens
}

fn collect_css_refs(css: &str, base_dir: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut seen = HashSet::new();
    for token in scan_css(css) {
        let raw = match token {
            CssToken::Url { raw, .. } | CssToken::Import { raw, .. } => raw,
        };
        if let Some(norm) = normalize_ref(&raw, base_dir) {
            push_unique(&mut out, &mut seen, norm);
        }
    }
    out
}

fn apply_edits(src: &str, mut edits: Vec<(usize, usize, String)>) -> String {
    if edits.is_empty() {
        return src.to_owned();
    }
    edits.sort_by_key(|(start, end, _)| (*start, *end));
    let mut out = String::with_capacity(src.len());
    let mut cursor = 0;
    for (start, end, replacement) in edits {
        if start < cursor || end < start || end > src.len() {
            continue;
        }
        out.push_str(&src[cursor..start]);
        out.push_str(&replacement);
        cursor = end;
    }
    out.push_str(&src[cursor..]);
    out
}

fn rewrite_css(css: &str, base_dir: &str, files: &HashMap<String, FetchedFile>, visited: &mut HashSet<String>) -> String {
    let mut edits = Vec::new();
    for token in scan_css(css) {
        match token {
            CssToken::Url { start, end, raw } => {
                let Some(norm) = normalize_ref(&raw, base_dir) else { continue };
                let Some(file) = files.get(&norm) else { continue };
                let frag = ref_fragment(&raw).unwrap_or("");
                let data = data_url_for(&file.content_type, &file.bytes);
                edits.push((start, end, format!("url({data}{frag})")));
            }
            CssToken::Import { start, end, raw, rest } => {
                let Some(norm) = normalize_ref(&raw, base_dir) else { continue };
                let Some(file) = files.get(&norm) else { continue };
                if !visited.insert(norm.clone()) {
                    edits.push((start, end, String::new()));
                    continue;
                }
                let imported = String::from_utf8_lossy(&file.bytes);
                let rewritten = rewrite_css(&imported, parent_dir(&norm), files, visited);
                visited.remove(&norm);
                let replacement = if rest.is_empty() {
                    rewritten
                } else {
                    let lower = rest.to_ascii_lowercase();
                    if lower.starts_with("layer") || lower.starts_with("supports") {
                        let data = data_url_for("text/css", rewritten.as_bytes());
                        format!("@import url({data}) {rest};")
                    } else {
                        format!("@media {rest} {{\n{rewritten}\n}}")
                    }
                };
                edits.push((start, end, replacement));
            }
        }
    }
    apply_edits(css, edits)
}

// --- HTML scanner ---

struct HtmlAttr {
    name_start: usize,
    name_end: usize,
    val_start: usize,
    val_end: usize,
    raw_val_start: usize,
    raw_val_end: usize,
    has_value: bool,
    quote: Option<u8>,
    full_start: usize,
    full_end: usize,
}

impl HtmlAttr {
    fn name<'a>(&self, html: &'a str) -> &'a str {
        &html[self.name_start..self.name_end]
    }

    fn value<'a>(&self, html: &'a str) -> Option<&'a str> {
        self.has_value.then(|| &html[self.val_start..self.val_end])
    }

    fn edit_value(&self, new_val: String) -> (usize, usize, String) {
        if self.quote.is_some() {
            (self.val_start, self.val_end, new_val)
        } else {
            (self.raw_val_start, self.raw_val_end, format!("\"{new_val}\""))
        }
    }
}

struct HtmlTag {
    name_start: usize,
    name_end: usize,
    tag_start: usize,
    tag_end: usize,
    /// For rawtext elements (`<script>`, `<style>`), the body and closing tag ranges.
    body_range: Option<(usize, usize)>,
    elem_end: usize,
    attrs: Vec<HtmlAttr>,
}

impl HtmlTag {
    fn name<'a>(&self, html: &'a str) -> &'a str {
        &html[self.name_start..self.name_end]
    }

    fn attr(&self, html: &str, wanted: &str) -> Option<&HtmlAttr> {
        self.attrs.iter().find(|a| a.name(html).eq_ignore_ascii_case(wanted))
    }
}

fn find_closing_tag(bytes: &[u8], from: usize, tag: &[u8]) -> Option<(usize, usize)> {
    let len = bytes.len();
    let mut i = from;
    while i + 2 + tag.len() < len {
        if bytes[i] == b'<'
            && bytes[i + 1] == b'/'
            && bytes[i + 2..i + 2 + tag.len()].eq_ignore_ascii_case(tag)
        {
            let after = i + 2 + tag.len();
            if bytes[after] == b'>' || bytes[after] == b'/' || bytes[after].is_ascii_whitespace() {
                let mut gt = after;
                while gt < len && bytes[gt] != b'>' {
                    gt += 1;
                }
                let close_end = if gt < len { gt + 1 } else { len };
                return Some((i, close_end));
            }
        }
        i += 1;
    }
    None
}

fn scan_html(html: &str) -> (Vec<HtmlTag>, Option<usize>) {
    let bytes = html.as_bytes();
    let len = bytes.len();
    let mut tags = Vec::new();
    let mut last_body_close = None;
    let mut i = 0;

    while i < len {
        let Some(rel_lt) = bytes[i..].iter().position(|&b| b == b'<') else {
            break;
        };
        let lt = i + rel_lt;
        if lt + 1 >= len {
            break;
        }
        let next = bytes[lt + 1];

        // Comments: <!-- ... -->
        if lt + 4 <= len && &bytes[lt..lt + 4] == b"<!--" {
            let mut j = lt + 4;
            while j + 2 < len && &bytes[j..j + 3] != b"-->" {
                j += 1;
            }
            i = if j + 2 < len { j + 3 } else { len };
            continue;
        }
        // CDATA: <![CDATA[ ... ]]>
        if lt + 9 <= len && bytes[lt..lt + 9].eq_ignore_ascii_case(b"<![CDATA[") {
            let mut j = lt + 9;
            while j + 2 < len && &bytes[j..j + 3] != b"]]>" {
                j += 1;
            }
            i = if j + 2 < len { j + 3 } else { len };
            continue;
        }
        // DOCTYPE / declarations / processing instructions
        if next == b'!' || next == b'?' {
            let mut j = lt + 2;
            while j < len && bytes[j] != b'>' {
                j += 1;
            }
            i = if j < len { j + 1 } else { len };
            continue;
        }
        // Closing tag: </name>
        if next == b'/' {
            let mut j = lt + 2;
            let name_start = j;
            while j < len && (bytes[j].is_ascii_alphanumeric() || bytes[j] == b'-' || bytes[j] == b'_' || bytes[j] == b':') {
                j += 1;
            }
            let name_end = j;
            while j < len && bytes[j] != b'>' {
                j += 1;
            }
            if bytes[name_start..name_end].eq_ignore_ascii_case(b"body") {
                last_body_close = Some(lt);
            }
            i = if j < len { j + 1 } else { len };
            continue;
        }
        // Not a tag start
        if !next.is_ascii_alphabetic() {
            i = lt + 1;
            continue;
        }

        // Opening tag
        let name_start = lt + 1;
        let mut j = name_start;
        while j < len && (bytes[j].is_ascii_alphanumeric() || bytes[j] == b'-' || bytes[j] == b'_' || bytes[j] == b':') {
            j += 1;
        }
        let name_end = j;

        let mut attrs = Vec::new();
        let mut tag_end = len;
        while j < len {
            while j < len && bytes[j].is_ascii_whitespace() {
                j += 1;
            }
            if j >= len {
                tag_end = len;
                break;
            }
            if bytes[j] == b'>' {
                tag_end = j + 1;
                break;
            }
            if bytes[j] == b'/' && j + 1 < len && bytes[j + 1] == b'>' {
                tag_end = j + 2;
                break;
            }
            if bytes[j] == b'/' {
                j += 1;
                continue;
            }
            let attr_start = j;
            while j < len && !bytes[j].is_ascii_whitespace() && bytes[j] != b'=' && bytes[j] != b'>' && bytes[j] != b'/' {
                j += 1;
            }
            let attr_name_end = j;
            if attr_name_end == attr_start {
                j += 1;
                continue;
            }
            let mut k = j;
            while k < len && bytes[k].is_ascii_whitespace() {
                k += 1;
            }
            if k < len && bytes[k] == b'=' {
                k += 1;
                while k < len && bytes[k].is_ascii_whitespace() {
                    k += 1;
                }
                if k < len && (bytes[k] == b'"' || bytes[k] == b'\'') {
                    let quote = bytes[k];
                    let raw_val_start = k;
                    let val_start = k + 1;
                    k += 1;
                    while k < len && bytes[k] != quote {
                        k += 1;
                    }
                    let val_end = k;
                    let raw_val_end = if k < len { k + 1 } else { len };
                    j = raw_val_end;
                    attrs.push(HtmlAttr {
                        name_start: attr_start,
                        name_end: attr_name_end,
                        val_start,
                        val_end,
                        raw_val_start,
                        raw_val_end,
                        has_value: true,
                        quote: Some(quote),
                        full_start: attr_start,
                        full_end: raw_val_end,
                    });
                } else {
                    let val_start = k;
                    while k < len && !bytes[k].is_ascii_whitespace() && bytes[k] != b'>' {
                        if bytes[k] == b'/' && k + 1 < len && bytes[k + 1] == b'>' {
                            break;
                        }
                        k += 1;
                    }
                    let val_end = k;
                    j = val_end;
                    attrs.push(HtmlAttr {
                        name_start: attr_start,
                        name_end: attr_name_end,
                        val_start,
                        val_end,
                        raw_val_start: val_start,
                        raw_val_end: val_end,
                        has_value: true,
                        quote: None,
                        full_start: attr_start,
                        full_end: val_end,
                    });
                }
            } else {
                j = attr_name_end;
                attrs.push(HtmlAttr {
                    name_start: attr_start,
                    name_end: attr_name_end,
                    val_start: attr_name_end,
                    val_end: attr_name_end,
                    raw_val_start: attr_name_end,
                    raw_val_end: attr_name_end,
                    has_value: false,
                    quote: None,
                    full_start: attr_start,
                    full_end: attr_name_end,
                });
            }
        }

        let name = &bytes[name_start..name_end];
        if name.eq_ignore_ascii_case(b"script") || name.eq_ignore_ascii_case(b"style") {
            let (body_end, elem_end) = find_closing_tag(bytes, tag_end, name).unwrap_or((len, len));
            tags.push(HtmlTag {
                name_start,
                name_end,
                tag_start: lt,
                tag_end,
                body_range: Some((tag_end, body_end)),
                elem_end,
                attrs,
            });
            i = elem_end;
        } else if name.eq_ignore_ascii_case(b"textarea") || name.eq_ignore_ascii_case(b"title") {
            let (_, elem_end) = find_closing_tag(bytes, tag_end, name).unwrap_or((len, len));
            i = elem_end;
        } else {
            tags.push(HtmlTag {
                name_start,
                name_end,
                tag_start: lt,
                tag_end,
                body_range: None,
                elem_end: tag_end,
                attrs,
            });
            i = tag_end;
        }
    }

    (tags, last_body_close)
}

fn link_kind(tag: &HtmlTag, html: &str) -> Option<&'static str> {
    let rel = tag.attr(html, "rel")?.value(html)?;
    let mut is_stylesheet = false;
    let mut is_icon = false;
    for tok in rel.split_ascii_whitespace() {
        if tok.eq_ignore_ascii_case("stylesheet") {
            is_stylesheet = true;
        } else if tok.eq_ignore_ascii_case("icon")
            || tok.eq_ignore_ascii_case("apple-touch-icon")
            || tok.eq_ignore_ascii_case("mask-icon")
        {
            is_icon = true;
        }
    }
    if is_stylesheet {
        Some("stylesheet")
    } else if is_icon {
        Some("icon")
    } else {
        None
    }
}

fn is_media_src_tag(name: &str) -> bool {
    name.eq_ignore_ascii_case("img")
        || name.eq_ignore_ascii_case("source")
        || name.eq_ignore_ascii_case("video")
        || name.eq_ignore_ascii_case("audio")
        || name.eq_ignore_ascii_case("track")
        || name.eq_ignore_ascii_case("embed")
        || name.eq_ignore_ascii_case("input")
}

/// Collects all local subresource references of an HTML page (deduplicated, in document order).
fn collect_html_refs(html: &str) -> Vec<String> {
    let (tags, _) = scan_html(html);
    let mut out = Vec::new();
    let mut seen = HashSet::new();

    for tag in &tags {
        let name = tag.name(html);
        if name.eq_ignore_ascii_case("link") {
            if link_kind(tag, html).is_some() {
                if let Some(val) = tag.attr(html, "href").and_then(|a| a.value(html)) {
                    let unescaped = unescape_html_attr(val);
                    if let Some(norm) = normalize_ref(&unescaped, "") {
                        push_unique(&mut out, &mut seen, norm);
                    }
                }
            }
        } else if name.eq_ignore_ascii_case("script") {
            if let Some(val) = tag.attr(html, "src").and_then(|a| a.value(html)) {
                let unescaped = unescape_html_attr(val);
                if let Some(norm) = normalize_ref(&unescaped, "") {
                    push_unique(&mut out, &mut seen, norm);
                }
            }
        } else if name.eq_ignore_ascii_case("style") {
            if let Some((b_start, b_end)) = tag.body_range {
                for r in collect_css_refs(&html[b_start..b_end], "") {
                    push_unique(&mut out, &mut seen, r);
                }
            }
        } else {
            if is_media_src_tag(name) {
                if let Some(val) = tag.attr(html, "src").and_then(|a| a.value(html)) {
                    let unescaped = unescape_html_attr(val);
                    if let Some(norm) = normalize_ref(&unescaped, "") {
                        push_unique(&mut out, &mut seen, norm);
                    }
                }
            }
            if name.eq_ignore_ascii_case("image") || name.eq_ignore_ascii_case("use") {
                for attr_name in ["href", "xlink:href"] {
                    if let Some(val) = tag.attr(html, attr_name).and_then(|a| a.value(html)) {
                        let unescaped = unescape_html_attr(val);
                        if let Some(norm) = normalize_ref(&unescaped, "") {
                            push_unique(&mut out, &mut seen, norm);
                        }
                    }
                }
            }
        }

        if let Some(val) = tag.attr(html, "poster").and_then(|a| a.value(html)) {
            let unescaped = unescape_html_attr(val);
            if let Some(norm) = normalize_ref(&unescaped, "") {
                push_unique(&mut out, &mut seen, norm);
            }
        }
        if let Some(val) = tag.attr(html, "srcset").and_then(|a| a.value(html)) {
            let unescaped = unescape_html_attr(val);
            for (url, _) in parse_srcset(&unescaped) {
                if let Some(norm) = normalize_ref(&url, "") {
                    push_unique(&mut out, &mut seen, norm);
                }
            }
        }
        if let Some(val) = tag.attr(html, "style").and_then(|a| a.value(html)) {
            let unescaped = unescape_html_attr(val);
            for r in collect_css_refs(&unescaped, "") {
                push_unique(&mut out, &mut seen, r);
            }
        }
    }

    out
}

fn is_classic_script_type(tag: &HtmlTag, html: &str) -> bool {
    let Some(val) = tag.attr(html, "type").and_then(|a| a.value(html)) else {
        return true;
    };
    let t = val.trim().to_ascii_lowercase();
    t.is_empty()
        || t == "text/javascript"
        || t == "application/javascript"
        || t == "text/ecmascript"
        || t == "application/ecmascript"
}

/// Rewrites an HTML page to inline fetched CSS, JS, and assets, leaving unfetched references and all other bytes intact.
fn rewrite_html(html: &str, artifact_url: &str, files: &HashMap<String, FetchedFile>) -> String {
    let (tags, last_body_close) = scan_html(html);
    let mut edits: Vec<(usize, usize, String)> = Vec::new();
    let mut deferred_scripts: Vec<String> = Vec::new();

    for tag in &tags {
        let name = tag.name(html);

        if name.eq_ignore_ascii_case("link") {
            match link_kind(tag, html) {
                Some("stylesheet") => {
                    if let Some(val) = tag.attr(html, "href").and_then(|a| a.value(html)) {
                        let unescaped = unescape_html_attr(val);
                        if let Some(norm) = normalize_ref(&unescaped, "") {
                            if let Some(file) = files.get(&norm) {
                                let css = String::from_utf8_lossy(&file.bytes);
                                let mut visited = HashSet::from([norm.clone()]);
                                let rewritten = rewrite_css(&css, parent_dir(&norm), files, &mut visited);
                                let escaped = escape_closing_tag(&rewritten, "style");
                                let open = match tag.attr(html, "media") {
                                    Some(media) => format!("<style {}>", &html[media.full_start..media.full_end]),
                                    None => "<style>".to_owned(),
                                };
                                edits.push((tag.tag_start, tag.tag_end, format!("{open}{escaped}</style>")));
                                continue;
                            }
                        }
                    }
                }
                Some("icon") => {
                    if let Some(attr) = tag.attr(html, "href") {
                        if let Some(val) = attr.value(html) {
                            let unescaped = unescape_html_attr(val);
                            if let Some(norm) = normalize_ref(&unescaped, "") {
                                if let Some(file) = files.get(&norm) {
                                    edits.push(attr.edit_value(data_url_for(&file.content_type, &file.bytes)));
                                }
                            }
                        }
                    }
                }
                _ => {}
            }
            continue;
        }

        if name.eq_ignore_ascii_case("script") {
            if let Some(src_attr) = tag.attr(html, "src") {
                if let Some(val) = src_attr.value(html) {
                    let unescaped = unescape_html_attr(val);
                    if let Some(norm) = normalize_ref(&unescaped, "") {
                        if let Some(file) = files.get(&norm) {
                            let js = String::from_utf8_lossy(&file.bytes);
                            let escaped = escape_closing_tag(&js, "script");
                            let mut kept = String::new();
                            for attr in &tag.attrs {
                                if !attr.name(html).eq_ignore_ascii_case("src") {
                                    kept.push(' ');
                                    kept.push_str(&html[attr.full_start..attr.full_end]);
                                }
                            }
                            let inline = format!("<script{kept}>{escaped}</script>");
                            let is_deferred_classic = tag.attr(html, "defer").is_some() && is_classic_script_type(tag, html);
                            if is_deferred_classic {
                                edits.push((tag.tag_start, tag.elem_end, String::new()));
                                deferred_scripts.push(inline);
                            } else {
                                edits.push((tag.tag_start, tag.elem_end, inline));
                            }
                            continue;
                        }
                    }
                }
            }
            continue;
        }

        if name.eq_ignore_ascii_case("style") {
            if let Some((b_start, b_end)) = tag.body_range {
                let body = &html[b_start..b_end];
                let mut visited = HashSet::new();
                let rewritten = rewrite_css(body, "", files, &mut visited);
                if rewritten != body {
                    edits.push((b_start, b_end, escape_closing_tag(&rewritten, "style")));
                }
            }
            continue;
        }

        if name.eq_ignore_ascii_case("a") {
            if let Some(attr) = tag.attr(html, "href") {
                if let Some(val) = attr.value(html) {
                    let unescaped = unescape_html_attr(val);
                    if normalize_ref(&unescaped, "").is_some() {
                        edits.push(attr.edit_value(artifact_url.to_owned()));
                    }
                }
            }
        }

        if is_media_src_tag(name) {
            if let Some(attr) = tag.attr(html, "src") {
                if let Some(val) = attr.value(html) {
                    let unescaped = unescape_html_attr(val);
                    if let Some(norm) = normalize_ref(&unescaped, "") {
                        if let Some(file) = files.get(&norm) {
                            edits.push(attr.edit_value(data_url_for(&file.content_type, &file.bytes)));
                        }
                    }
                }
            }
        }

        if name.eq_ignore_ascii_case("image") || name.eq_ignore_ascii_case("use") {
            let keep_frag = name.eq_ignore_ascii_case("use");
            for attr_name in ["href", "xlink:href"] {
                if let Some(attr) = tag.attr(html, attr_name) {
                    if let Some(val) = attr.value(html) {
                        let unescaped = unescape_html_attr(val);
                        if let Some(norm) = normalize_ref(&unescaped, "") {
                            if let Some(file) = files.get(&norm) {
                                let frag = if keep_frag { ref_fragment(&unescaped).unwrap_or("") } else { "" };
                                let data = data_url_for(&file.content_type, &file.bytes);
                                edits.push(attr.edit_value(format!("{data}{frag}")));
                            }
                        }
                    }
                }
            }
        }

        if let Some(attr) = tag.attr(html, "poster") {
            if let Some(val) = attr.value(html) {
                let unescaped = unescape_html_attr(val);
                if let Some(norm) = normalize_ref(&unescaped, "") {
                    if let Some(file) = files.get(&norm) {
                        edits.push(attr.edit_value(data_url_for(&file.content_type, &file.bytes)));
                    }
                }
            }
        }

        if let Some(attr) = tag.attr(html, "srcset") {
            if let Some(val) = attr.value(html) {
                let unescaped = unescape_html_attr(val);
                let items = parse_srcset(&unescaped);
                let mut changed = false;
                let mut parts = Vec::with_capacity(items.len());
                for (url, desc) in items {
                    let next_url = if let Some(norm) = normalize_ref(&url, "") {
                        if let Some(file) = files.get(&norm) {
                            changed = true;
                            data_url_for(&file.content_type, &file.bytes)
                        } else {
                            url
                        }
                    } else {
                        url
                    };
                    if desc.is_empty() {
                        parts.push(next_url);
                    } else {
                        parts.push(format!("{next_url} {desc}"));
                    }
                }
                if changed {
                    edits.push(attr.edit_value(parts.join(", ")));
                }
            }
        }

        if let Some(attr) = tag.attr(html, "style") {
            if let Some(val) = attr.value(html) {
                let unescaped = unescape_html_attr(val);
                let mut visited = HashSet::new();
                let rewritten = rewrite_css(&unescaped, "", files, &mut visited);
                if rewritten != unescaped {
                    edits.push(attr.edit_value(rewritten));
                }
            }
        }
    }

    if !deferred_scripts.is_empty() {
        let pos = last_body_close.unwrap_or(html.len());
        edits.push((pos, pos, deferred_scripts.join("\n")));
    }

    apply_edits(html, edits)
}

// --- File list parsing, selection, fetching, and verification ---

fn is_css_file(content_type: &str, path: &str) -> bool {
    content_type.to_ascii_lowercase().contains("css")
        || path.rsplit('.').next().is_some_and(|ext| ext.eq_ignore_ascii_case("css"))
}

fn is_css_or_js(file: &ListedFile) -> bool {
    let ct = file.content_type.to_ascii_lowercase();
    if ct.contains("css") || ct.contains("javascript") || ct.contains("ecmascript") {
        return true;
    }
    file.norm
        .rsplit('.')
        .next()
        .is_some_and(|ext| ext.eq_ignore_ascii_case("css") || ext.eq_ignore_ascii_case("js") || ext.eq_ignore_ascii_case("mjs"))
}

fn parse_file_list(data: &Value) -> Option<Vec<ListedFile>> {
    let files = data["file_list"]["files"].as_array()?;
    let mut out = Vec::with_capacity(files.len());
    for entry in files {
        let Some(path) = entry["path"].as_str() else { continue };
        let Some(norm) = normalize_ref(path, "") else { continue };
        let Some(sha256) = entry["sha256"].as_str().filter(|s| s.len() == 64 && s.bytes().all(|b| b.is_ascii_hexdigit())) else {
            continue;
        };
        let content_type = entry["content_type"]
            .as_str()
            .filter(|s| !s.is_empty())
            .unwrap_or("application/octet-stream")
            .to_owned();
        let size_bytes = entry["size_bytes"].as_u64().unwrap_or(0);
        out.push(ListedFile {
            path: path.to_owned(),
            norm,
            content_type,
            size_bytes,
            sha256: sha256.to_ascii_lowercase(),
        });
    }
    Some(out)
}

/// Intersects `refs` with `listed`, excluding already-fetched paths and files over 6 MB,
/// prioritizing CSS & JS first then smallest files, stopping at 12 MB total.
fn select_files(refs: &[String], listed: &[ListedFile], already: &HashSet<String>, mut used_bytes: u64) -> Vec<ListedFile> {
    let wanted: HashSet<&str> = refs.iter().map(String::as_str).collect();
    let mut candidates: Vec<ListedFile> = listed
        .iter()
        .filter(|f| wanted.contains(f.norm.as_str()) && !already.contains(&f.norm) && f.size_bytes <= MAX_BUNDLE_FILE_BYTES)
        .cloned()
        .collect();
    candidates.sort_by(|a, b| {
        is_css_or_js(b)
            .cmp(&is_css_or_js(a))
            .then_with(|| a.size_bytes.cmp(&b.size_bytes))
            .then_with(|| a.norm.cmp(&b.norm))
    });
    let mut chosen = Vec::new();
    let mut chosen_norms = HashSet::new();
    for file in candidates {
        if !chosen_norms.insert(file.norm.clone()) {
            continue;
        }
        if used_bytes.saturating_add(file.size_bytes) > MAX_BUNDLE_TOTAL_BYTES {
            continue;
        }
        used_bytes += file.size_bytes;
        chosen.push(file);
    }
    chosen
}

fn find_ascii_case_insensitive(haystack: &str, needle: &str) -> Option<usize> {
    let h = haystack.as_bytes();
    let n = needle.as_bytes();
    if n.is_empty() || h.len() < n.len() {
        return None;
    }
    h.windows(n.len()).position(|w| w.eq_ignore_ascii_case(n))
}

/// Extracts the scratchpad folder path from the Artifact tool's `read` response text.
fn parse_saved_dir(text: &str, single_path: Option<&str>) -> Option<PathBuf> {
    if let Some(pos) = find_ascii_case_insensitive(text, "saved under \"") {
        let after = &text[pos + "saved under \"".len()..];
        let end = after.find('"')?;
        let dir = &after[..end];
        if !dir.is_empty() {
            return Some(PathBuf::from(dir));
        }
    }
    if let Some(rel) = single_path {
        if let Some(pos) = find_ascii_case_insensitive(text, "saved to \"") {
            let after = &text[pos + "saved to \"".len()..];
            let end = after.find('"')?;
            let full = &after[..end];
            if let Some(stripped) = full.strip_suffix(rel).map(|s| s.trim_end_matches('/')) {
                if !stripped.is_empty() {
                    return Some(PathBuf::from(stripped));
                }
            }
        }
    }
    None
}

/// Reads only files inside `dir` that exist, are regular files whose canonical path stays inside the
/// canonical `dir`, fit within `MAX_BUNDLE_FILE_BYTES`, and match the expected SHA-256 digest.
fn read_verified_files(dir: &Path, expected: &[ListedFile]) -> HashMap<String, FetchedFile> {
    let Ok(canon_dir) = std::fs::canonicalize(dir) else {
        return HashMap::new();
    };
    if !canon_dir.is_dir() {
        return HashMap::new();
    }
    let mut out = HashMap::new();
    for file in expected {
        let candidate = canon_dir.join(&file.path);
        let Ok(canon_file) = std::fs::canonicalize(&candidate) else {
            continue;
        };
        if !canon_file.starts_with(&canon_dir) {
            continue;
        }
        let Ok(meta) = std::fs::metadata(&canon_file) else {
            continue;
        };
        if !meta.is_file() || meta.len() > MAX_BUNDLE_FILE_BYTES {
            continue;
        }
        let Ok(bytes) = std::fs::read(&canon_file) else {
            continue;
        };
        if bytes.len() as u64 > MAX_BUNDLE_FILE_BYTES {
            continue;
        }
        if !sha256_hex(&bytes).eq_ignore_ascii_case(&file.sha256) {
            continue;
        }
        out.insert(
            file.norm.clone(),
            FetchedFile {
                content_type: file.content_type.clone(),
                bytes,
            },
        );
    }
    out
}

/// Fetches `files` in chunks of at most 40 paths, running at most 2 `ask_claude` calls at once.
async fn fetch_claude_files(paths: &Paths, data: &Path, url: &str, files: &[ListedFile]) -> Result<HashMap<String, FetchedFile>, String> {
    if files.is_empty() {
        return Ok(HashMap::new());
    }
    let slots = Semaphore::new(MAX_CONCURRENT_FILE_READS);
    let parts = futures_util::future::try_join_all(files.chunks(MAX_PATHS_PER_CALL).map(|chunk| {
        let slots = &slots;
        async move {
            let _permit = slots.acquire().await.map_err(|_| "Claude file read cancelled.".to_owned())?;
            let req_paths: Vec<&str> = chunk.iter().map(|f| f.path.as_str()).collect();
            let input = json!({"action": "read", "url": url, "paths": req_paths});
            let (text, _) = ask_claude(paths, data, &input).await?;
            let single = (chunk.len() == 1).then(|| chunk[0].path.as_str());
            let dir = parse_saved_dir(&text, single)
                .ok_or_else(|| "Claude Code did not say where the artifact files were saved.".to_owned())?;
            let expected: Vec<ListedFile> = chunk.to_vec();
            tokio::task::spawn_blocking(move || read_verified_files(&dir, &expected))
                .await
                .map_err(|e| e.to_string())
        }
    }))
    .await?;
    let mut all = HashMap::new();
    for part in parts {
        all.extend(part);
    }
    Ok(all)
}

async fn bundle_claude_page(paths: &Paths, data: &Path, url: &str, html: &str, refs: &[String]) -> Result<String, String> {
    let (_, listed_data) = ask_claude(paths, data, &json!({"action": "list", "url": url, "scope": "files"})).await?;
    let listed = parse_file_list(&listed_data).ok_or_else(|| "Claude Code listed no artifact files.".to_owned())?;

    let mut fetched: HashMap<String, FetchedFile> = HashMap::new();
    let mut already: HashSet<String> = HashSet::new();
    let mut used_bytes: u64 = 0;

    // Round 1: direct HTML references.
    let round1 = select_files(refs, &listed, &already, used_bytes);
    if !round1.is_empty() {
        let got = fetch_claude_files(paths, data, url, &round1).await?;
        for (k, v) in got {
            used_bytes = used_bytes.saturating_add(v.bytes.len() as u64);
            already.insert(k.clone());
            fetched.insert(k, v);
        }
    }

    // Round 2: CSS sub-references (fonts, images, @imports) discovered in fetched stylesheets.
    let mut css_refs = Vec::new();
    let mut css_seen = HashSet::new();
    for (norm, file) in &fetched {
        if is_css_file(&file.content_type, norm) {
            let css = String::from_utf8_lossy(&file.bytes);
            for r in collect_css_refs(&css, parent_dir(norm)) {
                push_unique(&mut css_refs, &mut css_seen, r);
            }
        }
    }
    let round2 = select_files(&css_refs, &listed, &already, used_bytes);
    if !round2.is_empty() {
        let got = fetch_claude_files(paths, data, url, &round2).await?;
        fetched.extend(got);
    }

    Ok(rewrite_html(html, url, &fetched))
}

fn write_atomic(folder: &Path, target: &Path, content: &[u8]) -> std::io::Result<()> {
    let coming = folder.join(format!(".coming-{}", random_id(6)));
    if let Err(err) = std::fs::write(&coming, content).and_then(|()| std::fs::rename(&coming, target)) {
        let _ = std::fs::remove_file(&coming);
        return Err(err);
    }
    Ok(())
}

/// Where a version of a Claude artifact's page is kept, if its address is valid.
/// A kept plain `{version}.html` that still has local references points to `{version}.whole.html`
/// (which does not exist yet), so `claude_has_version` treats it as not ready.
pub fn claude_page_path(data: &Path, url: &str, version: &str) -> Option<PathBuf> {
    let id = claude_address(url)?;
    let version = claude_version(version);
    let folder = root(data).join(CLAUDE).join(id);
    let whole = folder.join(format!("{version}.whole.html"));
    if whole.is_file() {
        return Some(whole);
    }
    let plain = folder.join(format!("{version}.html"));
    if plain.is_file() {
        let needs_files = std::fs::read_to_string(&plain)
            .map(|html| !collect_html_refs(&html).is_empty())
            .unwrap_or(false);
        return Some(if needs_files { whole } else { plain });
    }
    Some(plain)
}

/// Whether this version of a Claude artifact's page is already saved and ready on disk.
pub fn claude_has_version(data: &Path, url: &str, version: &str) -> bool {
    claude_page_path(data, url, version).is_some_and(|file| file.is_file())
}

/// Whether an error from `claude_read` means Claude Code cannot reach the person's Claude artifacts.
pub fn is_claude_unreachable(error: &str) -> bool {
    error.contains("cannot reach your Claude artifacts") || error.contains("not installed")
}

/// Reads a page of the person's Claude account, once for each version of it, and gives the file it is kept in.
/// Multi-file pages have their referenced assets inlined into `{version}.whole.html`.
/// Concurrent callers for the same address and version share the one read.
pub async fn claude_read(paths: &Paths, data: &Path, url: &str, version: &str) -> Result<PathBuf, String> {
    let id = claude_address(url).ok_or("That is not an artifact on claude.ai.")?;
    let version = claude_version(version);
    let folder = root(data).join(CLAUDE).join(id);
    let whole = folder.join(format!("{version}.whole.html"));
    let plain = folder.join(format!("{version}.html"));
    let key = read_key(data, id, &version);

    if whole.is_file() {
        return Ok(whole);
    }
    if plain.is_file() {
        if bundle_failed(&key) {
            return Ok(plain);
        }
        if let Ok(html) = std::fs::read_to_string(&plain) {
            if collect_html_refs(&html).is_empty() {
                return Ok(plain);
            }
        }
    }

    let (mut waiting, guard) = {
        let mut inflight = CLAUDE_READS.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        if let Some(rx) = inflight.get(&key) {
            (Some(rx.clone()), None)
        } else {
            let (tx, rx) = watch::channel(None);
            inflight.insert(key.clone(), rx);
            (None, Some(ReadGuard { key: key.clone(), tx: Some(tx) }))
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
    let result = if whole.is_file() {
        Ok(whole)
    } else if plain.is_file() && bundle_failed(&key) {
        Ok(plain)
    } else {
        let page = if plain.is_file() {
            std::fs::read_to_string(&plain).map_err(|error| format!("The page could not be read: {error}."))
        } else {
            match ask_claude(paths, data, &json!({"action": "read", "url": url})).await {
                Ok((text, _)) => match claude_page(&text) {
                    Some(html) => {
                        remove_own_folder(&root(data).join(CLAUDE), &folder);
                        std::fs::create_dir_all(&folder)
                            .and_then(|()| write_atomic(&folder, &plain, html.as_bytes()))
                            .map(|()| html)
                            .map_err(|error| format!("The page could not be kept: {error}."))
                    }
                    None => Err("This artifact has no page to show here. Open it on claude.ai.".to_owned()),
                },
                Err(error) => Err(error),
            }
        };
        match page {
            Ok(html) => {
                let refs = collect_html_refs(&html);
                if refs.is_empty() {
                    Ok(plain)
                } else {
                    match bundle_claude_page(paths, data, url, &html, &refs).await {
                        Ok(bundled) => match write_atomic(&folder, &whole, bundled.as_bytes()) {
                            Ok(()) => {
                                crate::previews::clear(&folder);
                                Ok(whole)
                            }
                            Err(error) => {
                                crate::log_debug!("artifacts", "claude whole page could not be kept for {url}: {error}");
                                mark_bundle_failed(key.clone());
                                Ok(plain)
                            }
                        },
                        Err(error) => {
                            crate::log_debug!("artifacts", "claude artifact bundle failed for {url}: {error}");
                            mark_bundle_failed(key.clone());
                            Ok(plain)
                        }
                    }
                }
            }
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
            {"title": "Mock", "url": "https://claude.ai/artifact/Dsn1", "updatedAt": "2026-12-19T16:31:36Z", "listedKind": "Design"},
            {"title": "Elsewhere", "url": "https://example.com/artifact/x"}]}});
        let (text, data) = answer(&result.to_string(), &input).unwrap().unwrap();
        assert_eq!(text, "10 published");
        let listed = claude_listed(&data).unwrap();
        assert_eq!(
            listed.iter().map(|item| (item.title.as_str(), item.page, item.kind.as_str())).collect::<Vec<_>>(),
            [("Cinder", true, "web page"), ("Plan", false, "Docs"), ("Mock", false, "Design")]
        );
        assert!(claude_listed(&json!({})).is_none());

        // Lists saved before `kind` existed deserialize cleanly with empty `kind`.
        let legacy: ClaudeArtifact = serde_json::from_str(r#"{"title":"Old","url":"https://claude.ai/artifact/Old1","updatedAt":"2026-01-01T00:00:00Z","page":true}"#).unwrap();
        assert_eq!(legacy.kind, "");

        assert_eq!(claude_page("[Artifact x; raw HTML follows]\ndata:\n<cowritten-artifact-html>\n<!doctype html><p>Hi</p>\n</cowritten-artifact-html>").as_deref(), Some("<!doctype html><p>Hi</p>"));
        let scratch = tempfile::tempdir().unwrap();
        let saved = scratch.path().join("artifact-1.html");
        std::fs::write(&saved, "<p>Big</p>").unwrap();
        assert_eq!(claude_page(&format!("49.4KB total — full HTML saved to {} — that file", saved.display())).as_deref(), Some("<p>Big</p>"));
        assert_eq!(claude_page("nothing"), None);
        assert!(claude_address("https://claude.ai/artifact/a\"}, {").is_none() && claude_address("https://claude.ai/chat/x").is_none());
    }

    #[test]
    fn normalizes_local_references_and_ignores_external() {
        assert_eq!(normalize_ref("./assets/site.css?v=100", "").as_deref(), Some("assets/site.css"));
        assert_eq!(normalize_ref("../img/01-main.webp#hero", "assets").as_deref(), Some("img/01-main.webp"));
        assert_eq!(normalize_ref("/brand/mark.svg", "assets/sub").as_deref(), Some("brand/mark.svg"));
        assert_eq!(normalize_ref("img/my%20pic.png?w=200", "").as_deref(), Some("img/my pic.png"));
        assert_eq!(normalize_ref("a/b/../c.js", "").as_deref(), Some("a/c.js"));

        for ignored in [
            "",
            "   ",
            "#section",
            "?query=1",
            "//cdn.example.com/a.js",
            "http://example.com/a.css",
            "https://example.com/a.css",
            "data:image/png;base64,AAAA",
            "blob:https://example.com/uuid",
            "mailto:hi@example.com",
            "javascript:void(0)",
            "../../etc/passwd",
        ] {
            assert_eq!(normalize_ref(ignored, "assets"), None, "should ignore {ignored:?}");
        }
    }

    #[test]
    fn collects_html_and_css_references_skipping_comments() {
        let html = r#"<!doctype html>
<html>
<head>
  <!-- <link rel="stylesheet" href="commented.css"> <img src="commented.png"> -->
  <link rel="stylesheet" href="./assets/site.css?v=100">
  <link rel="shortcut icon" href="/brand/icon.png">
  <link rel="canonical" href="ignored-canonical.html">
  <style>
    /* url("commented-bg.png") @import "commented-imp.css"; */
    @import "assets/extra.css";
    body { background: url("./img/inline-bg.webp"); }
  </style>
  <script src="assets/app.js"></script>
  <script>const s = '<img src="inside-script.png">';</script>
</head>
<body>
  <a href="other.html">Other</a>
  <img src="img/01.webp" srcset="img/01.webp 1x, img/02.webp 2x, https://cdn.test/3.webp 3x">
  <video poster="img/poster.jpg" src="media/clip.mp4"><track src="media/sub.vtt"></video>
  <audio><source src="media/song.mp3"></audio>
  <embed src="media/doc.svg">
  <input type="image" src="img/btn.png">
  <div style="background-image: url('img/attr.png')"></div>
  <svg><image href="img/svg-img.png"/><use href="brand/icons.svg#arrow"/></svg>
</body>
</html>"#;

        assert_eq!(
            collect_html_refs(html),
            vec![
                "assets/site.css",
                "brand/icon.png",
                "assets/extra.css",
                "img/inline-bg.webp",
                "assets/app.js",
                "img/01.webp",
                "img/02.webp",
                "media/clip.mp4",
                "img/poster.jpg",
                "media/sub.vtt",
                "media/song.mp3",
                "media/doc.svg",
                "img/btn.png",
                "img/attr.png",
                "img/svg-img.png",
                "brand/icons.svg",
            ]
        );

        let css = r#"
/* @import "nope.css"; background: url(nope.png); */
@import "./tokens.css";
@import url("../shared/reset.css") screen;
@font-face { src: url('./fonts/inter.woff2?v=2#subset'); }
.hero { background: url(../img/hero.webp), url(https://cdn.test/x.png); }
"#;
        assert_eq!(
            collect_css_refs(css, "assets/css"),
            vec![
                "assets/css/tokens.css",
                "assets/shared/reset.css",
                "assets/css/fonts/inter.woff2",
                "assets/img/hero.webp",
            ]
        );
    }

    #[test]
    fn rewrites_html_and_css_preserving_untouched_bytes() {
        let html = concat!(
            "<!doctype html>\n<html><head>",
            "<link rel=\"stylesheet\" media=\"screen\" href=\"./assets/site.css?v=1\">",
            "<script defer src=\"assets/first.js\"></script>",
            "<script type=\"module\" src=\"assets/mod.js\"></script>",
            "<script src=\"assets/second.js\" defer></script>",
            "</head><body>",
            "<!-- keep me verbatim -->",
            "<p>Hello &amp; world</p>",
            "<img src=\"img/a.png\" srcset=\"img/a.png 1x, img/missing.png 2x\">",
            "<div style=\"background:url('img/a.png')\"></div>",
            "<svg><use href=\"brand/icons.svg#arrow\"/></svg>",
            "<a href=\"about.html\">About</a>",
            "<a href=\"#top\">Top</a>",
            "<a href=\"https://example.com\">Ext</a>",
            "</body></html>",
        );

        let mut files = HashMap::new();
        files.insert(
            "assets/site.css".to_owned(),
            FetchedFile {
                content_type: "text/css".to_owned(),
                bytes: b"@import \"sub.css\";\n.a{background:url(../img/a.png);content:'</style>'}" .to_vec(),
            },
        );
        files.insert(
            "assets/sub.css".to_owned(),
            FetchedFile {
                content_type: "text/css".to_owned(),
                bytes: b"h1{color:red}".to_vec(),
            },
        );
        files.insert(
            "assets/first.js".to_owned(),
            FetchedFile {
                content_type: "text/javascript".to_owned(),
                bytes: b"console.log('1</script>');".to_vec(),
            },
        );
        files.insert(
            "assets/mod.js".to_owned(),
            FetchedFile {
                content_type: "text/javascript".to_owned(),
                bytes: b"export const x = 1;".to_vec(),
            },
        );
        files.insert(
            "assets/second.js".to_owned(),
            FetchedFile {
                content_type: "text/javascript".to_owned(),
                bytes: b"console.log('2');".to_vec(),
            },
        );
        files.insert(
            "img/a.png".to_owned(),
            FetchedFile {
                content_type: "image/png".to_owned(),
                bytes: vec![1, 2, 3],
            },
        );
        files.insert(
            "brand/icons.svg".to_owned(),
            FetchedFile {
                content_type: "image/svg+xml".to_owned(),
                bytes: b"<svg id=\"arrow\"></svg>".to_vec(),
            },
        );

        let artifact_url = "https://claude.ai/artifact/AbCd1234";
        let out = rewrite_html(html, artifact_url, &files);
        let png_data = data_url_for("image/png", &[1, 2, 3]);
        let svg_data = data_url_for("image/svg+xml", b"<svg id=\"arrow\"></svg>");

        assert!(out.contains(&format!("<style media=\"screen\">h1{{color:red}}\n.a{{background:url({png_data});content:'<\\/style>'}}</style>")));
        assert!(out.contains("<script type=\"module\">export const x = 1;</script>"));
        assert!(out.contains("<!-- keep me verbatim --><p>Hello &amp; world</p>"));
        assert!(out.contains(&format!("<img src=\"{png_data}\" srcset=\"{png_data} 1x, img/missing.png 2x\">")));
        assert!(out.contains(&format!("<div style=\"background:url({png_data})\"></div>")));
        assert!(out.contains(&format!("<use href=\"{svg_data}#arrow\"/>")));
        assert!(out.contains(&format!("<a href=\"{artifact_url}\">About</a>")));
        assert!(out.contains("<a href=\"#top\">Top</a>"));
        assert!(out.contains("<a href=\"https://example.com\">Ext</a>"));

        // Deferred classic scripts moved to the end of body in order, with `</script` escaped.
        let body_close = out.rfind("</body>").unwrap();
        let first_pos = out.find("<script defer>console.log('1<\\/script>');</script>").unwrap();
        let second_pos = out.find("<script defer>console.log('2');</script>").unwrap();
        let mod_pos = out.find("<script type=\"module\">").unwrap();
        assert!(mod_pos < first_pos && first_pos < second_pos && second_pos < body_close);
    }

    #[test]
    fn selects_files_by_priority_and_size_caps() {
        let mk = |path: &str, ct: &str, size: u64| ListedFile {
            path: path.to_owned(),
            norm: path.to_owned(),
            content_type: ct.to_owned(),
            size_bytes: size,
            sha256: "0".repeat(64),
        };
        let listed = vec![
            mk("img/huge.png", "image/png", (6 << 20) + 1), // > 6 MB, skipped
            mk("img/big.png", "image/png", 5 << 20),
            mk("img/med.png", "image/png", 4 << 20),
            mk("img/small.png", "image/png", 1 << 20),
            mk("assets/app.js", "text/javascript", 2 << 20),
            mk("assets/site.css", "text/css", 1 << 20),
        ];
        let refs: Vec<String> = listed.iter().map(|f| f.norm.clone()).collect();
        let chosen = select_files(&refs, &listed, &HashSet::new(), 0);
        // Priority: CSS (1M), JS (2M), then smallest non-CSS/JS: small (1M), med (4M) -> total 8M; big (5M) would exceed 12M!
        let names: Vec<&str> = chosen.iter().map(|f| f.norm.as_str()).collect();
        assert_eq!(names, vec!["assets/site.css", "assets/app.js", "img/small.png", "img/med.png"]);
    }

    #[test]
    fn verifies_saved_files_against_canonical_dir_and_sha256() {
        let scratch = tempfile::tempdir().unwrap();
        let saved = scratch.path().join("saved");
        std::fs::create_dir_all(saved.join("assets")).unwrap();
        let ok_bytes = b"body{color:blue}";
        std::fs::write(saved.join("assets/ok.css"), ok_bytes).unwrap();
        std::fs::write(saved.join("assets/bad.css"), b"tampered").unwrap();
        std::fs::write(scratch.path().join("outside.txt"), b"secret").unwrap();
        #[cfg(unix)]
        std::os::unix::fs::symlink(scratch.path().join("outside.txt"), saved.join("assets/escape.txt")).unwrap();

        let expected = vec![
            ListedFile {
                path: "assets/ok.css".to_owned(),
                norm: "assets/ok.css".to_owned(),
                content_type: "text/css".to_owned(),
                size_bytes: ok_bytes.len() as u64,
                sha256: sha256_hex(ok_bytes),
            },
            ListedFile {
                path: "assets/bad.css".to_owned(),
                norm: "assets/bad.css".to_owned(),
                content_type: "text/css".to_owned(),
                size_bytes: ok_bytes.len() as u64,
                sha256: sha256_hex(ok_bytes),
            },
            ListedFile {
                path: "assets/escape.txt".to_owned(),
                norm: "assets/escape.txt".to_owned(),
                content_type: "text/plain".to_owned(),
                size_bytes: 6,
                sha256: sha256_hex(b"secret"),
            },
        ];

        let got = read_verified_files(&saved, &expected);
        assert_eq!(got.len(), 1);
        assert!(got.contains_key("assets/ok.css"));
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn claude_read_bundles_multi_file_page_end_to_end() {
        use std::os::unix::fs::PermissionsExt;

        let scratch = tempfile::tempdir().unwrap();
        let data = scratch.path().join("data");
        let bin = scratch.path().join("bin");
        let files_dir = scratch.path().join("scratchpad");
        let call_log = scratch.path().join("calls.log");
        std::fs::create_dir_all(&bin).unwrap();
        std::fs::create_dir_all(files_dir.join("assets")).unwrap();
        std::fs::create_dir_all(files_dir.join("img")).unwrap();

        let css = b"body { background: url('../img/bg.png'); }";
        let js = b"window.__loaded = '</script>';";
        let img1 = b"WEBP1";
        let img2 = b"WEBP2";
        let bg = b"PNGDATA";
        std::fs::write(files_dir.join("assets/site.css"), css).unwrap();
        std::fs::write(files_dir.join("assets/app.js"), js).unwrap();
        std::fs::write(files_dir.join("img/01-main.webp"), img1).unwrap();
        std::fs::write(files_dir.join("img/02-2x.webp"), img2).unwrap();
        std::fs::write(files_dir.join("img/bg.png"), bg).unwrap();

        let multi_html = concat!(
            "<!doctype html><html><head>",
            "<link rel=\"stylesheet\" href=\"./assets/site.css?v=100\">",
            "<script defer src=\"assets/app.js\"></script>",
            "</head><body>",
            "<img src=\"img/01-main.webp\" srcset=\"img/01-main.webp 1x, img/02-2x.webp 2x\">",
            "<a href=\"other.html\">More</a><a href=\"#top\">Top</a>",
            "</body></html>",
        );
        let single_html = "<!doctype html><html><body><h1>Plain</h1></body></html>";

        let file_list = json!({
            "file_list": {
                "url": "https://claude.ai/artifact/Multi1",
                "ver": "1796701538-8bb6",
                "files": [
                    {"path": "assets/site.css", "content_type": "text/css", "size_bytes": css.len(), "sha256": sha256_hex(css)},
                    {"path": "assets/app.js", "content_type": "text/javascript", "size_bytes": js.len(), "sha256": sha256_hex(js)},
                    {"path": "img/01-main.webp", "content_type": "image/webp", "size_bytes": img1.len(), "sha256": sha256_hex(img1)},
                    {"path": "img/02-2x.webp", "content_type": "image/webp", "size_bytes": img2.len(), "sha256": sha256_hex(img2)},
                    {"path": "img/bg.png", "content_type": "image/png", "size_bytes": bg.len(), "sha256": sha256_hex(bg)},
                ]
            }
        });

        let fixture = json!({
            "multi_html": multi_html,
            "single_html": single_html,
            "file_list": file_list,
            "files_dir": files_dir.display().to_string(),
            "call_log": call_log.display().to_string(),
        });
        let fixture_path = scratch.path().join("fixture.json");
        std::fs::write(&fixture_path, serde_json::to_vec(&fixture).unwrap()).unwrap();

        let script = format!(
            r#"#!/usr/bin/python3
import json, sys

with open({fixture_path:?}) as f:
    fx = json.load(f)

prompt = ""
for i, a in enumerate(sys.argv):
    if a == "-p" and i + 1 < len(sys.argv):
        prompt = sys.argv[i + 1]
        break

prefix = "Call the Artifact tool once with exactly "
inp = json.loads(prompt[prompt.index(prefix) + len(prefix):])

with open(fx["call_log"], "a") as log:
    log.write(json.dumps(inp, sort_keys=True) + "\n")

print(json.dumps({{"type": "system", "subtype": "init", "tools": ["Artifact"]}}), flush=True)
print(json.dumps({{"type": "assistant", "message": {{"content": [{{"type": "tool_use", "name": "Artifact", "input": inp}}]}}}}), flush=True)

action = inp.get("action")
url = inp.get("url", "")
if action == "read" and "paths" not in inp:
    html = fx["single_html"] if url.endswith("Single1") else fx["multi_html"]
    text = f"[Artifact; raw HTML follows]\ndata:\n<cowritten-artifact-html>\n{{html}}\n</cowritten-artifact-html>"
    print(json.dumps({{"type": "user", "message": {{"content": [{{"type": "tool_result", "content": text}}]}}, "tool_use_result": {{}}}}), flush=True)
elif action == "list" and inp.get("scope") == "files":
    if url.endswith("FailList"):
        print(json.dumps({{"type": "user", "message": {{"content": [{{"type": "tool_result", "content": "boom", "is_error": True}}]}}}}), flush=True)
    else:
        print(json.dumps({{"type": "user", "message": {{"content": [{{"type": "tool_result", "content": "5 files"}}]}}, "tool_use_result": fx["file_list"]}}), flush=True)
elif action == "read" and "paths" in inp:
    text = f'Files saved under "{{fx["files_dir"]}}" from version 1796701538-8bb6 of {{url}}.'
    print(json.dumps({{"type": "user", "message": {{"content": [{{"type": "tool_result", "content": text}}]}}, "tool_use_result": {{}}}}), flush=True)
"#,
            fixture_path = fixture_path.display().to_string()
        );
        let fake_claude = bin.join("claude");
        std::fs::write(&fake_claude, script).unwrap();
        std::fs::set_permissions(&fake_claude, std::fs::Permissions::from_mode(0o755)).unwrap();

        let paths = Paths::within(vec![bin]);

        // 1. Multi-file artifact: reads page, lists files, reads HTML refs (round 1), reads CSS bg (round 2).
        let url = "https://claude.ai/artifact/Multi1";
        let ver = "2026-12-31T00:00:00Z";
        assert!(!claude_has_version(&data, url, ver));
        let out_path = claude_read(&paths, &data, url, ver).await.unwrap();
        assert!(out_path.to_string_lossy().ends_with(".whole.html"), "{}", out_path.display());
        assert!(claude_has_version(&data, url, ver));
        assert_eq!(claude_page_path(&data, url, ver).as_deref(), Some(out_path.as_path()));

        let bundled = std::fs::read_to_string(&out_path).unwrap();
        let bg_data = data_url_for("image/png", bg);
        let img1_data = data_url_for("image/webp", img1);
        let img2_data = data_url_for("image/webp", img2);
        assert!(bundled.contains(&format!("<style>body {{ background: url({bg_data}); }}</style>")));
        assert!(bundled.contains(&format!("<img src=\"{img1_data}\" srcset=\"{img1_data} 1x, {img2_data} 2x\">")));
        assert!(bundled.contains(&format!("<a href=\"{url}\">More</a><a href=\"#top\">Top</a>")));
        let body_close = bundled.rfind("</body>").unwrap();
        let script_pos = bundled.find("<script defer>window.__loaded = '<\\/script>';</script>").unwrap();
        assert!(script_pos < body_close);

        // Second read uses cached .whole.html with zero extra claude calls.
        let calls_before = std::fs::read_to_string(&call_log).unwrap().lines().count();
        assert_eq!(calls_before, 4, "read page + list files + round 1 + round 2");
        assert_eq!(claude_read(&paths, &data, url, ver).await.unwrap(), out_path);
        assert_eq!(std::fs::read_to_string(&call_log).unwrap().lines().count(), calls_before);

        // 2. Single-file page with no local references: keeps `{version}.html`, no extra call.
        let single_url = "https://claude.ai/artifact/Single1";
        let single_path = claude_read(&paths, &data, single_url, ver).await.unwrap();
        assert!(single_path.to_string_lossy().ends_with(".html") && !single_path.to_string_lossy().ends_with(".whole.html"));
        assert!(claude_has_version(&data, single_url, ver));
        assert_eq!(std::fs::read_to_string(&call_log).unwrap().lines().count(), calls_before + 1);

        // 3. Upgrade from 0.5.4 kept plain page: counts as not ready, reuses kept HTML, clears old preview.
        let upgrade_url = "https://claude.ai/artifact/Upgrade1";
        let upgrade_dir = root(&data).join(CLAUDE).join("Upgrade1");
        std::fs::create_dir_all(&upgrade_dir).unwrap();
        std::fs::write(upgrade_dir.join(format!("{}.html", claude_version(ver))), multi_html).unwrap();
        let old_preview = upgrade_dir.join(".preview-light.png");
        std::fs::write(&old_preview, b"old-preview").unwrap();
        assert!(!claude_has_version(&data, upgrade_url, ver), "kept plain page with local refs is not ready");

        let before_upgrade_calls = std::fs::read_to_string(&call_log).unwrap().lines().count();
        let upgraded = claude_read(&paths, &data, upgrade_url, ver).await.unwrap();
        assert!(upgraded.to_string_lossy().ends_with(".whole.html"));
        assert!(!old_preview.exists(), "old preview from plain page must be cleared");
        assert!(claude_has_version(&data, upgrade_url, ver));
        // Only 3 calls (list + round 1 + round 2), NOT re-reading the HTML!
        assert_eq!(std::fs::read_to_string(&call_log).unwrap().lines().count(), before_upgrade_calls + 3);

        // 4. Failure fallback: returns plain page and does not retry in the same engine run.
        let fail_url = "https://claude.ai/artifact/FailList";
        let before_fail_calls = std::fs::read_to_string(&call_log).unwrap().lines().count();
        let fallback = claude_read(&paths, &data, fail_url, ver).await.unwrap();
        assert!(fallback.to_string_lossy().ends_with(".html") && !fallback.to_string_lossy().ends_with(".whole.html"));
        let after_first_fail = std::fs::read_to_string(&call_log).unwrap().lines().count();
        assert_eq!(after_first_fail, before_fail_calls + 2, "read page + failed list");
        // Calling again in the same run returns plain immediately with 0 extra calls.
        assert_eq!(claude_read(&paths, &data, fail_url, ver).await.unwrap(), fallback);
        assert_eq!(std::fs::read_to_string(&call_log).unwrap().lines().count(), after_first_fail);
    }
}
