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
use std::future::Future;
use std::hash::Hash;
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
const KINDS: [&str; 13] = ["html", "htm", "md", "svg", "png", "jpg", "jpeg", "gif", "webp", "pdf", "csv", "docx", "pptx"];
const ABOUT: &str = "artifact.json";
const CLAUDE: &str = "claude";
const CLAUDE_LIMIT: Duration = Duration::from_secs(90);
const MAX_BUNDLE_FILE_BYTES: u64 = 6 << 20;
const MAX_BUNDLE_TOTAL_BYTES: u64 = 12 << 20;
const MAX_PATHS_PER_CALL: usize = 40;
const MAX_CONCURRENT_FILE_READS: usize = 2;

// ---- Shared crate helpers (atomic write, base64/data URL, mtime, singleflight queue)

pub(crate) fn write_atomic(target: &Path, content: &[u8]) -> std::io::Result<()> {
    let dir = target.parent().unwrap_or_else(|| Path::new("."));
    let coming = dir.join(format!(".coming-{}", random_id(6)));
    if let Err(err) = std::fs::write(&coming, content).and_then(|()| std::fs::rename(&coming, target)) {
        let _ = std::fs::remove_file(&coming);
        return Err(err);
    }
    Ok(())
}

pub(crate) fn b64_encode(bytes: &[u8]) -> String {
    base64::engine::general_purpose::STANDARD.encode(bytes)
}

pub(crate) fn b64_decode(text: &str) -> Option<Vec<u8>> {
    base64::engine::general_purpose::STANDARD.decode(text).ok()
}

pub(crate) fn data_url(content_type: &str, bytes: &[u8]) -> String {
    let mime = if content_type.is_empty() { "application/octet-stream" } else { content_type };
    format!("data:{mime};base64,{}", b64_encode(bytes))
}

pub(crate) fn modified_nanos(meta: &std::fs::Metadata) -> u128 {
    meta.modified().ok().and_then(|time| time.duration_since(UNIX_EPOCH).ok()).map_or(0, |since| since.as_nanos())
}

/// Deduplicates concurrent async work by key: followers wait for the leader's result.
pub(crate) struct Inflight<K, V> {
    map: Mutex<HashMap<K, watch::Receiver<Option<V>>>>,
}

impl<K, V> Default for Inflight<K, V> {
    fn default() -> Self {
        Self { map: Mutex::new(HashMap::new()) }
    }
}

struct InflightGuard<'a, K: Eq + Hash, V: Clone> {
    map: &'a Mutex<HashMap<K, watch::Receiver<Option<V>>>>,
    key: K,
    tx: Option<watch::Sender<Option<V>>>,
    cancelled: fn() -> V,
}

impl<K: Eq + Hash, V: Clone> InflightGuard<'_, K, V> {
    fn finish(mut self, value: &V) {
        self.map.lock().unwrap_or_else(std::sync::PoisonError::into_inner).remove(&self.key);
        if let Some(tx) = self.tx.take() {
            let _ = tx.send(Some(value.clone()));
        }
    }
}

impl<K: Eq + Hash, V: Clone> Drop for InflightGuard<'_, K, V> {
    fn drop(&mut self) {
        if let Some(tx) = self.tx.take() {
            self.map.lock().unwrap_or_else(std::sync::PoisonError::into_inner).remove(&self.key);
            let _ = tx.send(Some((self.cancelled)()));
        }
    }
}

impl<K: Eq + Hash + Clone, V: Clone> Inflight<K, V> {
    pub(crate) async fn run<F, Fut>(&self, key: K, cancelled: fn() -> V, work: F) -> V
    where
        F: FnOnce() -> Fut,
        Fut: Future<Output = V>,
    {
        let entry = {
            let mut guard = self.map.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
            if let Some(rx) = guard.get(&key) {
                Err(rx.clone())
            } else {
                let (tx, rx) = watch::channel(None);
                guard.insert(key.clone(), rx);
                Ok(InflightGuard { map: &self.map, key, tx: Some(tx), cancelled })
            }
        };
        match entry {
            Err(mut rx) => loop {
                if let Some(value) = rx.borrow().clone() {
                    return value;
                }
                if rx.changed().await.is_err() {
                    return cancelled();
                }
            },
            Ok(guard) => {
                let result = work().await;
                guard.finish(&result);
                result
            }
        }
    }
}

// ---- Artifact storage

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

type Cache<K, V> = LazyLock<Mutex<HashMap<K, V>>>;

static CANONICAL_ROOTS: Cache<PathBuf, PathBuf> = LazyLock::new(Default::default);
static LIST_CACHE: Cache<(PathBuf, String), (u128, Vec<Artifact>)> = LazyLock::new(Default::default);
static CLAUDE_LIST_CACHE: Cache<PathBuf, (u64, u128, ClaudeArtifacts)> = LazyLock::new(Default::default);
static CLAUDE_READS: LazyLock<Inflight<ReadKey, Result<PathBuf, String>>> = LazyLock::new(Default::default);
static CLAUDE_BUNDLE_FAILED: LazyLock<Mutex<HashSet<ReadKey>>> = LazyLock::new(Default::default);

fn canonical_root(data: &Path) -> Option<PathBuf> {
    if let Some(cached) = CANONICAL_ROOTS.lock().unwrap_or_else(std::sync::PoisonError::into_inner).get(data).cloned() {
        if cached.is_dir() {
            return Some(cached);
        }
    }
    let resolved = std::fs::canonicalize(root(data)).ok()?;
    CANONICAL_ROOTS.lock().unwrap_or_else(std::sync::PoisonError::into_inner).insert(data.to_path_buf(), resolved.clone());
    Some(resolved)
}

fn invalidate_list(data: &Path, project: &str) {
    LIST_CACHE.lock().unwrap_or_else(std::sync::PoisonError::into_inner).remove(&(data.to_path_buf(), project.to_owned()));
}

fn plain(id: &str) -> bool {
    !id.is_empty() && id.len() <= 64 && id.chars().all(|ch| ch.is_ascii_alphanumeric() || ch == '-' || ch == '_')
}

fn folder(data: &Path, project: &str, id: &str) -> Result<PathBuf, String> {
    if plain(project) && plain(id) {
        Ok(root(data).join(project).join(id))
    } else {
        Err("There is no such artifact.".to_owned())
    }
}

fn about(folder: &Path) -> Option<About> {
    let about: About = serde_json::from_slice(&std::fs::read(folder.join(ABOUT)).ok()?).ok()?;
    let mut comps = Path::new(&about.file).components();
    matches!((comps.next(), comps.next()), (Some(Component::Normal(_)), None)).then_some(about)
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
    if let Some((mtime, items)) = LIST_CACHE.lock().unwrap_or_else(std::sync::PoisonError::into_inner).get(&key) {
        if *mtime == dir_mtime && dir_mtime != 0 {
            return items.clone();
        }
    }
    let Ok(entries) = std::fs::read_dir(&project_dir) else {
        invalidate_list(data, project);
        return Vec::new();
    };
    let mut out: Vec<Artifact> =
        entries.flatten().filter_map(|e| Some(told(project, &e.file_name().into_string().ok()?, &e.path(), about(&e.path())?))).collect();
    out.sort_by(|a, b| b.updated_at.cmp(&a.updated_at).then_with(|| a.id.cmp(&b.id)));
    LIST_CACHE.lock().unwrap_or_else(std::sync::PoisonError::into_inner).insert(key, (dir_mtime, out.clone()));
    out
}

fn file_name(title: &str, extension: &str) -> String {
    let name: String = title.split(|ch: char| !ch.is_alphanumeric()).filter(|w| !w.is_empty()).collect::<Vec<_>>().join("-").chars().take(60).collect();
    format!("{}.{extension}", if name.is_empty() { "Artifact" } else { &name })
}

/// Keeps a copy of `source` as an artifact of `project`: a new one, or the next version of `id`. `within` are the
/// folders its file may come from: an agent has no other file of the person's kept or shown.
pub fn save(
    data: &Path,
    (project, channel, provider): (&str, &str, Option<ProviderId>),
    (title, id): (&str, Option<&str>),
    source: &Path,
    within: &[PathBuf],
) -> Result<Artifact, String> {
    let title = title.split_whitespace().collect::<Vec<_>>().join(" ");
    if title.is_empty() || title.chars().count() > MOST_TITLE {
        return Err(format!("An artifact needs a title of at most {MOST_TITLE} characters."));
    }
    let file = std::fs::canonicalize(source).map_err(|_| format!("{} could not be found.", source.display()))?;
    if !within.iter().filter_map(|folder| std::fs::canonicalize(folder).ok()).any(|folder| file.starts_with(folder)) {
        return Err("Only a file in this chat's folders, or a temporary one, can be kept as an artifact.".to_owned());
    }
    let extension = file.extension().and_then(|e| e.to_str()).unwrap_or_default().to_ascii_lowercase();
    if !KINDS.contains(&extension.as_str()) {
        return Err(format!("An artifact is one of: {}.", KINDS.join(", ")));
    }
    let metadata = std::fs::metadata(&file).map_err(|e| format!("{} could not be read: {e}.", file.display()))?;
    if !metadata.is_file() || metadata.len() > MOST_BYTES {
        return Err(format!("An artifact is a file of at most {} MB.", MOST_BYTES >> 20));
    }
    let at = now();
    let (id, before) = match id {
        Some(id) => {
            (id.to_owned(), Some(about(&folder(data, project, id)?).ok_or("There is no such artifact in this project. Leave `id` out to make a new one.")?))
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
        created_at: before.as_ref().map_or(at, |b| b.created_at),
        updated_at: at,
    };
    let coming = folder.join(format!(".coming-{}", random_id(6)));
    std::fs::copy(&file, &coming).and_then(|_| std::fs::rename(&coming, folder.join(&kept.file))).map_err(cannot)?;
    write_atomic(&folder.join(ABOUT), &serde_json::to_vec(&kept).map_err(|e| e.to_string())?).map_err(cannot)?;
    if let Some(old) = before.as_ref().filter(|b| b.file != kept.file) {
        let _ = std::fs::remove_file(folder.join(&old.file));
    }
    if before.is_some() {
        crate::previews::clear(&folder);
    }
    invalidate_list(data, project);
    Ok(told(project, &id, &folder, kept))
}

pub fn remove(data: &Path, project: &str, id: &str) -> Result<(), String> {
    remove_own_folder(&root(data).join(project), &folder(data, project, id)?);
    invalidate_list(data, project);
    Ok(())
}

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

// ---- Claude account artifacts (typed serde parsing at the edge)

#[derive(Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
enum ClaudeEvent {
    System {
        subtype: Option<String>,
        #[serde(default)]
        tools: Vec<String>,
    },
    Assistant {
        message: ClaudeMessage,
    },
    User {
        message: ClaudeMessage,
        #[serde(default)]
        tool_use_result: Value,
    },
    Result {
        #[serde(default)]
        result: String,
    },
    #[serde(other)]
    Other,
}

#[derive(Deserialize)]
struct ClaudeMessage {
    #[serde(default)]
    content: Vec<ClaudeBlock>,
}

#[derive(Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
enum ClaudeBlock {
    ToolUse {
        name: String,
        input: Value,
    },
    ToolResult {
        #[serde(default)]
        content: ToolContent,
        #[serde(default)]
        is_error: bool,
    },
    #[serde(other)]
    Other,
}

#[derive(Default, Deserialize)]
#[serde(untagged)]
enum ToolContent {
    Text(String),
    Parts(Vec<TextPart>),
    #[default]
    Empty,
}

#[derive(Deserialize)]
struct TextPart {
    text: Option<String>,
}

#[derive(Deserialize)]
struct ListedArtifacts {
    artifacts: Vec<RawClaudeArtifact>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct RawClaudeArtifact {
    title: Option<String>,
    url: String,
    #[serde(default)]
    updated_at: String,
    listed_kind: Option<String>,
}

#[derive(Deserialize)]
struct FileListWrap {
    file_list: FileListInner,
}

#[derive(Deserialize)]
struct FileListInner {
    files: Vec<RawListedFile>,
}

#[derive(Deserialize)]
struct RawListedFile {
    path: String,
    sha256: String,
    content_type: Option<String>,
    #[serde(default)]
    size_bytes: u64,
}

fn claude_address(url: &str) -> Option<&str> {
    let id = url.strip_prefix("https://claude.ai/artifact/").or_else(|| url.strip_prefix("https://claude.ai/code/artifact/"))?;
    plain(id).then_some(id)
}

async fn ask_claude(paths: &Paths, data: &Path, input: &Value) -> Result<(String, Value), String> {
    let program = paths.find("claude").ok_or("Claude Code is not installed on this computer.")?;
    let place = root(data).join(CLAUDE);
    std::fs::create_dir_all(&place).map_err(|e| format!("{} could not be made: {e}.", place.display()))?;
    let prompt = format!("Call the Artifact tool once with exactly {input}");
    let mut child = paths
        .command(&program)
        .args(["-p", &prompt, "--model", "haiku", "--tools", "Artifact", "--allowedTools", "Artifact", "--strict-mcp-config", "--setting-sources", ""])
        .args(["--system-prompt", "You make the one tool call you are given.", "--no-session-persistence", "--output-format", "stream-json", "--verbose"])
        .env("CLAUDE_CODE_ARTIFACT", "1")
        .current_dir(&place)
        .stderr(Stdio::null())
        .spawn()
        .map_err(|e| format!("Claude Code could not be started: {e}."))?;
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

fn answer(line: &str, input: &Value) -> Option<Result<(String, Value), String>> {
    match serde_json::from_str::<ClaudeEvent>(line).ok()? {
        ClaudeEvent::System { subtype, tools } if subtype.as_deref() == Some("init") => (!tools.iter().any(|t| t == "Artifact"))
            .then(|| Err("Claude Code cannot reach your Claude artifacts. It needs a sign-in with a Claude plan, and a recent version.".to_owned())),
        ClaudeEvent::Assistant { message } => message
            .content
            .iter()
            .any(|b| matches!(b, ClaudeBlock::ToolUse { name, input: got } if name != "Artifact" || got != input))
            .then(|| Err("Claude Code did not do what was asked.".to_owned())),
        ClaudeEvent::User { message, tool_use_result } => {
            let (content, is_error) = message.content.into_iter().find_map(|b| match b {
                ClaudeBlock::ToolResult { content, is_error } => Some((content, is_error)),
                ClaudeBlock::ToolUse { .. } | ClaudeBlock::Other => None,
            })?;
            let text = match content {
                ToolContent::Text(t) => t,
                ToolContent::Parts(parts) => parts.into_iter().filter_map(|p| p.text).collect::<Vec<_>>().join("\n"),
                ToolContent::Empty => String::new(),
            };
            Some(if is_error {
                Err(format!("Claude Code could not reach your Claude artifacts: {}", text.replace("<tool_use_error>", "").replace("</tool_use_error>", "")))
            } else {
                Ok((text, tool_use_result))
            })
        }
        ClaudeEvent::Result { result } => Some(Err(if result.is_empty() { "Claude Code gave no answer.".to_owned() } else { result })),
        ClaudeEvent::System { .. } | ClaudeEvent::Other => None,
    }
}

fn claude_listed(data: &Value) -> Option<Vec<ClaudeArtifact>> {
    let parsed: ListedArtifacts = serde_json::from_value(data.clone()).ok()?;
    Some(
        parsed
            .artifacts
            .into_iter()
            .filter(|item| claude_address(&item.url).is_some())
            .map(|item| ClaudeArtifact {
                title: item.title.unwrap_or_else(|| "Untitled".to_owned()),
                url: item.url,
                updated_at: item.updated_at,
                page: item.listed_kind.as_deref().is_none_or(|k| k.starts_with("web page")),
                kind: item.listed_kind.map(|k| k.split(',').next().unwrap_or("").trim().to_owned()).unwrap_or_default(),
            })
            .collect(),
    )
}

/// The artifacts of the person's Claude account: as last listed, or asked anew with `refresh`.
pub async fn claude(paths: &Paths, data: &Path, refresh: bool) -> Result<ClaudeArtifacts, String> {
    let kept = root(data).join(CLAUDE).join("list.json");
    if !refresh {
        let Ok(meta) = std::fs::metadata(&kept) else {
            CLAUDE_LIST_CACHE.lock().unwrap_or_else(std::sync::PoisonError::into_inner).remove(&kept);
            return Ok(ClaudeArtifacts::default());
        };
        let (len, mtime) = (meta.len(), modified_nanos(&meta));
        if let Some((c_len, c_mtime, cached)) = CLAUDE_LIST_CACHE.lock().unwrap_or_else(std::sync::PoisonError::into_inner).get(&kept) {
            if *c_len == len && *c_mtime == mtime && mtime != 0 {
                return Ok(cached.clone());
            }
        }
        let parsed: ClaudeArtifacts = std::fs::read(&kept).ok().and_then(|bytes| serde_json::from_slice(&bytes).ok()).unwrap_or_default();
        CLAUDE_LIST_CACHE.lock().unwrap_or_else(std::sync::PoisonError::into_inner).insert(kept, (len, mtime, parsed.clone()));
        return Ok(parsed);
    }
    let (_, listed) = ask_claude(paths, data, &json!({"action": "list", "limit": 200})).await?;
    let items = claude_listed(&listed).ok_or("Claude Code listed no artifacts.")?;
    let listed = ClaudeArtifacts { at: Some(now()), items };
    if let Ok(bytes) = serde_json::to_vec(&listed) {
        if write_atomic(&kept, &bytes).is_ok() {
            if let Ok(meta) = std::fs::metadata(&kept) {
                CLAUDE_LIST_CACHE.lock().unwrap_or_else(std::sync::PoisonError::into_inner).insert(kept, (meta.len(), modified_nanos(&meta), listed.clone()));
            }
        }
    }
    Ok(listed)
}

fn claude_page(text: &str) -> Option<String> {
    if let Some((_, after)) = text.split_once("full HTML saved to ") {
        let end = after.find(".html")? + ".html".len();
        return std::fs::read_to_string(&after[..end]).ok();
    }
    let start = text.find("artifact-html>\n<").map(|at| at + "artifact-html>\n".len())?;
    let end = text.rfind("</cowritten-artifact-html>").or_else(|| text.rfind("</artifact-html>")).filter(|e| *e > start).unwrap_or(text.len());
    Some(text[start..end].trim_end().to_owned())
}

type ReadKey = (PathBuf, String, String);

fn claude_version(version: &str) -> String {
    version.chars().filter(char::is_ascii_alphanumeric).take(32).collect()
}

fn read_key(data: &Path, id: &str, version: &str) -> ReadKey {
    (std::fs::canonicalize(data).unwrap_or_else(|_| data.to_path_buf()), id.to_owned(), version.to_owned())
}

// ---- Multi-file Claude artifact bundling

#[derive(Clone, Debug, PartialEq, Eq)]
struct ListedFile {
    path: String,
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
    let b = s.as_bytes();
    b.first().is_some_and(u8::is_ascii_alphabetic) && b[1..].iter().find(|&&c| !(c.is_ascii_alphanumeric() || matches!(c, b'+' | b'-' | b'.'))) == Some(&b':')
}

fn percent_decode(s: &str) -> String {
    let (bytes, mut out, mut i) = (s.as_bytes(), Vec::with_capacity(s.len()), 0);
    let hex = |b: u8| (b as char).to_digit(16).map(|v| v as u8);
    while i < bytes.len() {
        if bytes[i] == b'%' && i + 2 < bytes.len() {
            if let (Some(hi), Some(lo)) = (hex(bytes[i + 1]), hex(bytes[i + 2])) {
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
    s.replace("&amp;", "&").replace("&quot;", "\"").replace("&#39;", "'").replace("&apos;", "'").replace("&lt;", "<").replace("&gt;", ">")
}

fn ref_fragment(raw: &str) -> Option<&str> {
    let trimmed = raw.trim();
    trimmed.find('#').map(|i| &trimmed[i..])
}

fn parent_dir(path: &str) -> &str {
    path.rsplit_once('/').map_or("", |(dir, _)| dir)
}

fn normalize_ref(raw: &str, base_dir: &str) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.starts_with('#') || trimmed.starts_with("//") || has_url_scheme(trimmed) {
        return None;
    }
    let clean = trimmed.split(['#', '?']).next().unwrap_or("");
    if clean.is_empty() {
        return None;
    }
    let decoded = percent_decode(clean);
    let combined = match decoded.strip_prefix('/') {
        Some(rooted) => rooted.to_owned(),
        None if base_dir.is_empty() => decoded,
        None => format!("{base_dir}/{decoded}"),
    };
    let mut parts = Vec::new();
    for seg in combined.split('/') {
        match seg {
            "" | "." => {}
            ".." => {
                parts.pop()?;
            }
            other => parts.push(other),
        }
    }
    (!parts.is_empty()).then(|| parts.join("/"))
}

fn push_unique(out: &mut Vec<String>, seen: &mut HashSet<String>, path: String) {
    if seen.insert(path.clone()) {
        out.push(path);
    }
}

fn sha256_hex(bytes: &[u8]) -> String {
    use std::fmt::Write as _;
    Sha256::digest(bytes).iter().fold(String::with_capacity(64), |mut out, b| {
        let _ = write!(&mut out, "{b:02x}");
        out
    })
}

fn escape_closing_tag(content: &str, tag: &str) -> String {
    let (bytes, tb, n) = (content.as_bytes(), tag.as_bytes(), 2 + tag.len());
    if bytes.len() < n {
        return content.to_owned();
    }
    let (mut out, mut last, mut i) = (String::with_capacity(content.len()), 0, 0);
    while i + n <= bytes.len() {
        if bytes[i] == b'<' && bytes[i + 1] == b'/' && bytes[i + 2..i + n].eq_ignore_ascii_case(tb) {
            out.push_str(&content[last..i]);
            out.push_str("<\\/");
            out.push_str(&content[i + 2..i + n]);
            i += n;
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

fn parse_srcset(value: &str) -> Vec<(String, String)> {
    let (b, mut out, mut i) = (value.as_bytes(), Vec::new(), 0);
    while i < b.len() {
        while i < b.len() && (b[i].is_ascii_whitespace() || b[i] == b',') {
            i += 1;
        }
        if i >= b.len() {
            break;
        }
        let start = i;
        while i < b.len() && !b[i].is_ascii_whitespace() {
            i += 1;
        }
        let url = &value[start..i];
        if let Some(stripped) = url.strip_suffix(',') {
            if !stripped.is_empty() {
                out.push((stripped.to_owned(), String::new()));
            }
            continue;
        }
        while i < b.len() && b[i].is_ascii_whitespace() {
            i += 1;
        }
        let (desc_start, mut parens) = (i, 0usize);
        while i < b.len() {
            match b[i] {
                b'(' => parens += 1,
                b')' => parens = parens.saturating_sub(1),
                b',' if parens == 0 => break,
                _ => {}
            }
            i += 1;
        }
        if !url.is_empty() {
            out.push((url.to_owned(), value[desc_start..i].trim().to_owned()));
        }
        if i < b.len() && b[i] == b',' {
            i += 1;
        }
    }
    out
}

// --- CSS scanner & rewriter

enum CssToken {
    Url { start: usize, end: usize, raw: String },
    Import { start: usize, end: usize, raw: String, rest: String },
}

fn is_css_ident_char(b: u8) -> bool {
    b.is_ascii_alphanumeric() || b == b'-' || b == b'_'
}

fn skip_css_comment(bytes: &[u8], i: usize) -> Option<usize> {
    if i + 1 < bytes.len() && bytes[i] == b'/' && bytes[i + 1] == b'*' {
        let mut j = i + 2;
        while j + 1 < bytes.len() && !(bytes[j] == b'*' && bytes[j + 1] == b'/') {
            j += 1;
        }
        return Some(if j + 1 < bytes.len() { j + 2 } else { bytes.len() });
    }
    None
}

fn skip_css_ws(bytes: &[u8], mut i: usize) -> usize {
    loop {
        while i < bytes.len() && bytes[i].is_ascii_whitespace() {
            i += 1;
        }
        match skip_css_comment(bytes, i) {
            Some(next) => i = next,
            None => return i,
        }
    }
}

fn parse_css_string(css: &str, start: usize) -> Option<(String, usize)> {
    let bytes = css.as_bytes();
    let quote = *bytes.get(start)?;
    if quote != b'"' && quote != b'\'' {
        return None;
    }
    let (mut out, mut i) = (String::new(), start + 1);
    while i < bytes.len() {
        if bytes[i] == b'\\' && i + 1 < bytes.len() {
            if bytes[i + 1] != b'\n' {
                out.push(bytes[i + 1] as char);
            }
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
    let i = skip_css_ws(bytes, start + 4);
    let &first = bytes.get(i)?;
    if first == b'"' || first == b'\'' {
        let (val, after) = parse_css_string(css, i)?;
        let after = skip_css_ws(bytes, after);
        return (bytes.get(after) == Some(&b')')).then_some((val, after + 1));
    }
    let (mut val, mut j) = (String::new(), i);
    while j < bytes.len() {
        if bytes[j] == b'\\' && j + 1 < bytes.len() {
            val.push(bytes[j + 1] as char);
            j += 2;
        } else if bytes[j] == b')' {
            return Some((val.trim().to_owned(), j + 1));
        } else {
            let ch = css[j..].chars().next()?;
            val.push(ch);
            j += ch.len_utf8();
        }
    }
    None
}

fn scan_css_import(css: &str, i: usize) -> Option<CssToken> {
    let bytes = css.as_bytes();
    let after_kw = skip_css_ws(bytes, i + 7);
    let (raw, after_url) =
        if bytes.get(after_kw).is_some_and(|&b| b == b'"' || b == b'\'') { parse_css_string(css, after_kw)? } else { parse_css_url_fn(css, after_kw)? };
    let (mut j, mut parens) = (after_url, 0usize);
    while j < bytes.len() {
        if let Some(next) = skip_css_comment(bytes, j) {
            j = next;
        } else if let Some((_, next)) = parse_css_string(css, j) {
            j = next;
        } else {
            match bytes[j] {
                b'(' => parens += 1,
                b')' => parens = parens.saturating_sub(1),
                b';' if parens == 0 => break,
                _ => {}
            }
            j += 1;
        }
    }
    let end = if bytes.get(j) == Some(&b';') { j + 1 } else { j };
    Some(CssToken::Import { start: i, end, raw, rest: css[after_url..j].trim().to_owned() })
}

fn scan_css(css: &str) -> Vec<CssToken> {
    let (bytes, mut tokens, mut i) = (css.as_bytes(), Vec::new(), 0);
    while i < bytes.len() {
        if let Some(next) = skip_css_comment(bytes, i) {
            i = next;
            continue;
        }
        if bytes[i] == b'"' || bytes[i] == b'\'' {
            i = parse_css_string(css, i).map_or(i + 1, |(_, after)| after);
            continue;
        }
        if bytes[i] == b'@'
            && i + 7 <= bytes.len()
            && bytes[i..i + 7].eq_ignore_ascii_case(b"@import")
            && bytes.get(i + 7).is_none_or(|&b| !is_css_ident_char(b))
        {
            if let Some(tok @ CssToken::Import { end, .. }) = scan_css_import(css, i) {
                tokens.push(tok);
                i = end;
                continue;
            }
        }
        if (bytes[i] == b'u' || bytes[i] == b'U') && (i == 0 || !is_css_ident_char(bytes[i - 1])) {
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
    let (mut out, mut seen) = (Vec::new(), HashSet::new());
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
    let (mut out, mut cursor) = (String::with_capacity(src.len()), 0);
    for (start, end, replacement) in edits {
        if start >= cursor && end >= start && end <= src.len() {
            out.push_str(&src[cursor..start]);
            out.push_str(&replacement);
            cursor = end;
        }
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
                edits.push((start, end, format!("url({}{frag})", data_url(&file.content_type, &file.bytes))));
            }
            CssToken::Import { start, end, raw, rest } => {
                let Some(norm) = normalize_ref(&raw, base_dir) else { continue };
                let Some(file) = files.get(&norm) else { continue };
                if !visited.insert(norm.clone()) {
                    edits.push((start, end, String::new()));
                    continue;
                }
                let rewritten = rewrite_css(&String::from_utf8_lossy(&file.bytes), parent_dir(&norm), files, visited);
                visited.remove(&norm);
                let replacement = if rest.is_empty() {
                    rewritten
                } else if rest.to_ascii_lowercase().starts_with("layer") || rest.to_ascii_lowercase().starts_with("supports") {
                    format!("@import url({}) {rest};", data_url("text/css", rewritten.as_bytes()))
                } else {
                    format!("@media {rest} {{\n{rewritten}\n}}")
                };
                edits.push((start, end, replacement));
            }
        }
    }
    apply_edits(css, edits)
}

// --- HTML scanner & rewriter

struct HtmlAttr {
    name: (usize, usize),
    full: (usize, usize),
    value: Option<(usize, usize, bool)>,
}

impl HtmlAttr {
    fn name<'a>(&self, html: &'a str) -> &'a str {
        &html[self.name.0..self.name.1]
    }

    fn value<'a>(&self, html: &'a str) -> Option<&'a str> {
        self.value.map(|(s, e, _)| &html[s..e])
    }

    fn edit_value(&self, new_val: String) -> (usize, usize, String) {
        let (s, e, quoted) = self.value.unwrap_or((self.full.1, self.full.1, false));
        if quoted {
            (s, e, new_val)
        } else {
            (s, e, format!("\"{new_val}\""))
        }
    }
}

struct HtmlTag {
    name: (usize, usize),
    tag: (usize, usize),
    body: Option<(usize, usize)>,
    elem_end: usize,
    attrs: Vec<HtmlAttr>,
}

impl HtmlTag {
    fn name<'a>(&self, html: &'a str) -> &'a str {
        &html[self.name.0..self.name.1]
    }

    fn attr(&self, html: &str, wanted: &str) -> Option<&HtmlAttr> {
        self.attrs.iter().find(|a| a.name(html).eq_ignore_ascii_case(wanted))
    }

    fn ref_attr(&self, html: &str, wanted: &str) -> Option<(&HtmlAttr, String, String)> {
        let attr = self.attr(html, wanted)?;
        let unescaped = unescape_html_attr(attr.value(html)?);
        let norm = normalize_ref(&unescaped, "")?;
        Some((attr, unescaped, norm))
    }
}

fn find_closing_tag(bytes: &[u8], mut i: usize, tag: &[u8]) -> Option<(usize, usize)> {
    while i + 2 + tag.len() < bytes.len() {
        if bytes[i] == b'<' && bytes[i + 1] == b'/' && bytes[i + 2..i + 2 + tag.len()].eq_ignore_ascii_case(tag) {
            let after = i + 2 + tag.len();
            if matches!(bytes[after], b'>' | b'/') || bytes[after].is_ascii_whitespace() {
                let gt = bytes[after..].iter().position(|&b| b == b'>').map_or(bytes.len(), |p| after + p + 1);
                return Some((i, gt));
            }
        }
        i += 1;
    }
    None
}

fn scan_attrs(bytes: &[u8], mut j: usize) -> (Vec<HtmlAttr>, usize) {
    let mut attrs = Vec::new();
    while j < bytes.len() {
        while j < bytes.len() && bytes[j].is_ascii_whitespace() {
            j += 1;
        }
        if j >= bytes.len() {
            return (attrs, bytes.len());
        }
        if bytes[j] == b'>' {
            return (attrs, j + 1);
        }
        if bytes[j] == b'/' {
            if bytes.get(j + 1) == Some(&b'>') {
                return (attrs, j + 2);
            }
            j += 1;
            continue;
        }
        let name_start = j;
        while j < bytes.len() && !bytes[j].is_ascii_whitespace() && !matches!(bytes[j], b'=' | b'>' | b'/') {
            j += 1;
        }
        let name_end = j;
        if name_end == name_start {
            j += 1;
            continue;
        }
        let mut k = j;
        while k < bytes.len() && bytes[k].is_ascii_whitespace() {
            k += 1;
        }
        if bytes.get(k) == Some(&b'=') {
            k += 1;
            while k < bytes.len() && bytes[k].is_ascii_whitespace() {
                k += 1;
            }
            if matches!(bytes.get(k), Some(b'"' | b'\'')) {
                let quote = bytes[k];
                let val_start = k + 1;
                k = val_start;
                while k < bytes.len() && bytes[k] != quote {
                    k += 1;
                }
                let full_end = if k < bytes.len() { k + 1 } else { bytes.len() };
                attrs.push(HtmlAttr { name: (name_start, name_end), full: (name_start, full_end), value: Some((val_start, k, true)) });
                j = full_end;
            } else {
                let val_start = k;
                while k < bytes.len() && !bytes[k].is_ascii_whitespace() && bytes[k] != b'>' && !(bytes[k] == b'/' && bytes.get(k + 1) == Some(&b'>')) {
                    k += 1;
                }
                attrs.push(HtmlAttr { name: (name_start, name_end), full: (name_start, k), value: Some((val_start, k, false)) });
                j = k;
            }
        } else {
            attrs.push(HtmlAttr { name: (name_start, name_end), full: (name_start, name_end), value: None });
            j = name_end;
        }
    }
    (attrs, bytes.len())
}

fn scan_html(html: &str) -> (Vec<HtmlTag>, Option<usize>) {
    let (bytes, len, mut tags, mut last_body_close, mut i) = (html.as_bytes(), html.len(), Vec::new(), None, 0);
    let is_name = |b: u8| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b':');
    while let Some(rel) = bytes[i..].iter().position(|&b| b == b'<') {
        let lt = i + rel;
        let Some(&next) = bytes.get(lt + 1) else { break };
        if bytes[lt..].starts_with(b"<!--") {
            i = bytes[lt + 4..].windows(3).position(|w| w == b"-->").map_or(len, |p| lt + 7 + p);
            continue;
        }
        if lt + 9 <= len && bytes[lt..lt + 9].eq_ignore_ascii_case(b"<![CDATA[") {
            i = bytes[lt + 9..].windows(3).position(|w| w == b"]]>").map_or(len, |p| lt + 12 + p);
            continue;
        }
        if matches!(next, b'!' | b'?') {
            i = bytes[lt + 2..].iter().position(|&b| b == b'>').map_or(len, |p| lt + 3 + p);
            continue;
        }
        if next == b'/' {
            let ns = lt + 2;
            let mut j = ns;
            while j < len && is_name(bytes[j]) {
                j += 1;
            }
            if bytes[ns..j].eq_ignore_ascii_case(b"body") {
                last_body_close = Some(lt);
            }
            i = bytes[j..].iter().position(|&b| b == b'>').map_or(len, |p| j + p + 1);
            continue;
        }
        if !next.is_ascii_alphabetic() {
            i = lt + 1;
            continue;
        }
        let name_start = lt + 1;
        let mut name_end = name_start;
        while name_end < len && is_name(bytes[name_end]) {
            name_end += 1;
        }
        let (attrs, tag_end) = scan_attrs(bytes, name_end);
        let name = &bytes[name_start..name_end];
        if name.eq_ignore_ascii_case(b"script") || name.eq_ignore_ascii_case(b"style") {
            let (body_end, elem_end) = find_closing_tag(bytes, tag_end, name).unwrap_or((len, len));
            tags.push(HtmlTag { name: (name_start, name_end), tag: (lt, tag_end), body: Some((tag_end, body_end)), elem_end, attrs });
            i = elem_end;
        } else if name.eq_ignore_ascii_case(b"textarea") || name.eq_ignore_ascii_case(b"title") {
            i = find_closing_tag(bytes, tag_end, name).map_or(len, |(_, end)| end);
        } else {
            tags.push(HtmlTag { name: (name_start, name_end), tag: (lt, tag_end), body: None, elem_end: tag_end, attrs });
            i = tag_end;
        }
    }
    (tags, last_body_close)
}

fn link_kind(tag: &HtmlTag, html: &str) -> Option<&'static str> {
    let rel = tag.attr(html, "rel")?.value(html)?;
    let mut icon = false;
    for tok in rel.split_ascii_whitespace() {
        if tok.eq_ignore_ascii_case("stylesheet") {
            return Some("stylesheet");
        }
        if tok.eq_ignore_ascii_case("icon") || tok.eq_ignore_ascii_case("apple-touch-icon") || tok.eq_ignore_ascii_case("mask-icon") {
            icon = true;
        }
    }
    icon.then_some("icon")
}

fn is_media_src_tag(name: &str) -> bool {
    ["img", "source", "video", "audio", "track", "embed", "input"].iter().any(|t| name.eq_ignore_ascii_case(t))
}

fn collect_html_refs(html: &str) -> Vec<String> {
    let (tags, _) = scan_html(html);
    let (mut out, mut seen) = (Vec::new(), HashSet::new());
    let mut add = |norm: String| push_unique(&mut out, &mut seen, norm);
    for tag in &tags {
        let name = tag.name(html);
        if name.eq_ignore_ascii_case("link") {
            if link_kind(tag, html).is_some() {
                if let Some((_, _, norm)) = tag.ref_attr(html, "href") {
                    add(norm);
                }
            }
        } else if name.eq_ignore_ascii_case("script") {
            if let Some((_, _, norm)) = tag.ref_attr(html, "src") {
                add(norm);
            }
        } else if name.eq_ignore_ascii_case("style") {
            if let Some((s, e)) = tag.body {
                collect_css_refs(&html[s..e], "").into_iter().for_each(&mut add);
            }
        } else {
            if is_media_src_tag(name) {
                if let Some((_, _, norm)) = tag.ref_attr(html, "src") {
                    add(norm);
                }
            }
            if name.eq_ignore_ascii_case("image") || name.eq_ignore_ascii_case("use") {
                ["href", "xlink:href"].into_iter().filter_map(|a| tag.ref_attr(html, a)).for_each(|(_, _, norm)| add(norm));
            }
        }
        if let Some((_, _, norm)) = tag.ref_attr(html, "poster") {
            add(norm);
        }
        if let Some(val) = tag.attr(html, "srcset").and_then(|a| a.value(html)) {
            for (url, _) in parse_srcset(&unescape_html_attr(val)) {
                if let Some(norm) = normalize_ref(&url, "") {
                    add(norm);
                }
            }
        }
        if let Some(val) = tag.attr(html, "style").and_then(|a| a.value(html)) {
            collect_css_refs(&unescape_html_attr(val), "").into_iter().for_each(&mut add);
        }
    }
    out
}

fn is_classic_script_type(tag: &HtmlTag, html: &str) -> bool {
    let Some(val) = tag.attr(html, "type").and_then(|a| a.value(html)) else { return true };
    matches!(val.trim().to_ascii_lowercase().as_str(), "" | "text/javascript" | "application/javascript" | "text/ecmascript" | "application/ecmascript")
}

fn inline_attr(tag: &HtmlTag, html: &str, attr_name: &str, files: &HashMap<String, FetchedFile>, edits: &mut Vec<(usize, usize, String)>) {
    if let Some((attr, unescaped, norm)) = tag.ref_attr(html, attr_name) {
        if let Some(file) = files.get(&norm) {
            let frag = if attr_name != "poster" && tag.name(html).eq_ignore_ascii_case("use") { ref_fragment(&unescaped).unwrap_or("") } else { "" };
            edits.push(attr.edit_value(format!("{}{frag}", data_url(&file.content_type, &file.bytes))));
        }
    }
}

fn inline_stylesheet(tag: &HtmlTag, html: &str, files: &HashMap<String, FetchedFile>, edits: &mut Vec<(usize, usize, String)>) {
    let Some((_, _, norm)) = tag.ref_attr(html, "href") else { return };
    let Some(file) = files.get(&norm) else { return };
    let mut visited = HashSet::from([norm.clone()]);
    let rewritten = rewrite_css(&String::from_utf8_lossy(&file.bytes), parent_dir(&norm), files, &mut visited);
    let escaped = escape_closing_tag(&rewritten, "style");
    let open = tag.attr(html, "media").map_or_else(|| "<style>".to_owned(), |m| format!("<style {}>", &html[m.full.0..m.full.1]));
    edits.push((tag.tag.0, tag.tag.1, format!("{open}{escaped}</style>")));
}

fn inline_script(tag: &HtmlTag, html: &str, files: &HashMap<String, FetchedFile>, edits: &mut Vec<(usize, usize, String)>, deferred: &mut Vec<String>) {
    let Some((_, _, norm)) = tag.ref_attr(html, "src") else { return };
    let Some(file) = files.get(&norm) else { return };
    let escaped = escape_closing_tag(&String::from_utf8_lossy(&file.bytes), "script");
    let kept: String = tag.attrs.iter().filter(|a| !a.name(html).eq_ignore_ascii_case("src")).map(|a| format!(" {}", &html[a.full.0..a.full.1])).collect();
    let inline = format!("<script{kept}>{escaped}</script>");
    if tag.attr(html, "defer").is_some() && is_classic_script_type(tag, html) {
        edits.push((tag.tag.0, tag.elem_end, String::new()));
        deferred.push(inline);
    } else {
        edits.push((tag.tag.0, tag.elem_end, inline));
    }
}

fn inline_srcset(tag: &HtmlTag, html: &str, files: &HashMap<String, FetchedFile>, edits: &mut Vec<(usize, usize, String)>) {
    let Some(attr) = tag.attr(html, "srcset") else { return };
    let Some(val) = attr.value(html) else { return };
    let mut changed = false;
    let parts: Vec<String> = parse_srcset(&unescape_html_attr(val))
        .into_iter()
        .map(|(url, desc)| {
            let next = normalize_ref(&url, "").and_then(|n| files.get(&n)).map_or(url, |f| {
                changed = true;
                data_url(&f.content_type, &f.bytes)
            });
            if desc.is_empty() {
                next
            } else {
                format!("{next} {desc}")
            }
        })
        .collect();
    if changed {
        edits.push(attr.edit_value(parts.join(", ")));
    }
}

fn rewrite_html(html: &str, artifact_url: &str, files: &HashMap<String, FetchedFile>) -> String {
    let (tags, last_body_close) = scan_html(html);
    let (mut edits, mut deferred_scripts) = (Vec::new(), Vec::new());

    for tag in &tags {
        let name = tag.name(html);
        if name.eq_ignore_ascii_case("link") {
            match link_kind(tag, html) {
                Some("stylesheet") => inline_stylesheet(tag, html, files, &mut edits),
                Some("icon") => inline_attr(tag, html, "href", files, &mut edits),
                _ => {}
            }
            continue;
        }
        if name.eq_ignore_ascii_case("script") {
            inline_script(tag, html, files, &mut edits, &mut deferred_scripts);
            continue;
        }
        if name.eq_ignore_ascii_case("style") {
            if let Some((s, e)) = tag.body {
                let rewritten = rewrite_css(&html[s..e], "", files, &mut HashSet::new());
                if rewritten != html[s..e] {
                    edits.push((s, e, escape_closing_tag(&rewritten, "style")));
                }
            }
            continue;
        }
        if name.eq_ignore_ascii_case("a") {
            if let Some((attr, _, _)) = tag.ref_attr(html, "href") {
                edits.push(attr.edit_value(artifact_url.to_owned()));
            }
        }
        if is_media_src_tag(name) {
            inline_attr(tag, html, "src", files, &mut edits);
        }
        if name.eq_ignore_ascii_case("image") || name.eq_ignore_ascii_case("use") {
            inline_attr(tag, html, "href", files, &mut edits);
            inline_attr(tag, html, "xlink:href", files, &mut edits);
        }
        inline_attr(tag, html, "poster", files, &mut edits);
        inline_srcset(tag, html, files, &mut edits);
        if let Some(attr) = tag.attr(html, "style") {
            if let Some(val) = attr.value(html) {
                let unescaped = unescape_html_attr(val);
                let rewritten = rewrite_css(&unescaped, "", files, &mut HashSet::new());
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

// --- File list parsing, selection, fetching, and verification

fn is_css_file(content_type: &str, path: &str) -> bool {
    content_type.to_ascii_lowercase().contains("css") || path.rsplit('.').next().is_some_and(|e| e.eq_ignore_ascii_case("css"))
}

fn is_css_or_js(file: &ListedFile) -> bool {
    let ct = file.content_type.to_ascii_lowercase();
    ct.contains("css")
        || ct.contains("javascript")
        || ct.contains("ecmascript")
        || file.norm.rsplit('.').next().is_some_and(|e| e.eq_ignore_ascii_case("css") || e.eq_ignore_ascii_case("js") || e.eq_ignore_ascii_case("mjs"))
}

fn parse_file_list(data: &Value) -> Option<Vec<ListedFile>> {
    let parsed: FileListWrap = serde_json::from_value(data.clone()).ok()?;
    Some(
        parsed
            .file_list
            .files
            .into_iter()
            .filter_map(|e| {
                let norm = normalize_ref(&e.path, "")?;
                (e.sha256.len() == 64 && e.sha256.bytes().all(|b| b.is_ascii_hexdigit())).then(|| ListedFile {
                    path: e.path,
                    norm,
                    content_type: e.content_type.filter(|s| !s.is_empty()).unwrap_or_else(|| "application/octet-stream".to_owned()),
                    size_bytes: e.size_bytes,
                    sha256: e.sha256.to_ascii_lowercase(),
                })
            })
            .collect(),
    )
}

fn select_files(refs: &[String], listed: &[ListedFile], already: &HashSet<String>, mut used_bytes: u64) -> Vec<ListedFile> {
    let wanted: HashSet<&str> = refs.iter().map(String::as_str).collect();
    let mut candidates: Vec<ListedFile> =
        listed.iter().filter(|f| wanted.contains(f.norm.as_str()) && !already.contains(&f.norm) && f.size_bytes <= MAX_BUNDLE_FILE_BYTES).cloned().collect();
    candidates.sort_by(|a, b| is_css_or_js(b).cmp(&is_css_or_js(a)).then_with(|| a.size_bytes.cmp(&b.size_bytes)).then_with(|| a.norm.cmp(&b.norm)));
    let (mut chosen, mut seen) = (Vec::new(), HashSet::new());
    for file in candidates {
        if seen.insert(file.norm.clone()) && used_bytes.saturating_add(file.size_bytes) <= MAX_BUNDLE_TOTAL_BYTES {
            used_bytes += file.size_bytes;
            chosen.push(file);
        }
    }
    chosen
}

fn find_ascii_ci(haystack: &str, needle: &str) -> Option<usize> {
    haystack.as_bytes().windows(needle.len()).position(|w| w.eq_ignore_ascii_case(needle.as_bytes()))
}

fn parse_saved_dir(text: &str, single_path: Option<&str>) -> Option<PathBuf> {
    if let Some(pos) = find_ascii_ci(text, "saved under \"") {
        let after = &text[pos + "saved under \"".len()..];
        let dir = &after[..after.find('"')?];
        if !dir.is_empty() {
            return Some(PathBuf::from(dir));
        }
    }
    let rel = single_path?;
    let pos = find_ascii_ci(text, "saved to \"")?;
    let after = &text[pos + "saved to \"".len()..];
    let stripped = after[..after.find('"')?].strip_suffix(rel)?.trim_end_matches('/');
    (!stripped.is_empty()).then(|| PathBuf::from(stripped))
}

fn read_verified_files(dir: &Path, expected: &[ListedFile]) -> HashMap<String, FetchedFile> {
    let Ok(canon_dir) = std::fs::canonicalize(dir) else { return HashMap::new() };
    if !canon_dir.is_dir() {
        return HashMap::new();
    }
    let mut out = HashMap::new();
    for file in expected {
        let Ok(canon_file) = std::fs::canonicalize(canon_dir.join(&file.path)) else { continue };
        if !canon_file.starts_with(&canon_dir) {
            continue;
        }
        let Ok(meta) = std::fs::metadata(&canon_file) else { continue };
        if !meta.is_file() || meta.len() > MAX_BUNDLE_FILE_BYTES {
            continue;
        }
        let Ok(bytes) = std::fs::read(&canon_file) else { continue };
        if bytes.len() as u64 <= MAX_BUNDLE_FILE_BYTES && sha256_hex(&bytes).eq_ignore_ascii_case(&file.sha256) {
            out.insert(file.norm.clone(), FetchedFile { content_type: file.content_type.clone(), bytes });
        }
    }
    out
}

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
            let (text, _) = ask_claude(paths, data, &json!({"action": "read", "url": url, "paths": req_paths})).await?;
            let dir = parse_saved_dir(&text, (chunk.len() == 1).then(|| chunk[0].path.as_str()))
                .ok_or_else(|| "Claude Code did not say where the artifact files were saved.".to_owned())?;
            let expected = chunk.to_vec();
            tokio::task::spawn_blocking(move || read_verified_files(&dir, &expected)).await.map_err(|e| e.to_string())
        }
    }))
    .await?;
    Ok(parts.into_iter().flatten().collect())
}

async fn bundle_claude_page(paths: &Paths, data: &Path, url: &str, html: &str, refs: &[String]) -> Result<String, String> {
    let (_, listed_data) = ask_claude(paths, data, &json!({"action": "list", "url": url, "scope": "files"})).await?;
    let listed = parse_file_list(&listed_data).ok_or_else(|| "Claude Code listed no artifact files.".to_owned())?;
    let (mut fetched, mut already, mut used_bytes) = (HashMap::new(), HashSet::new(), 0u64);

    let round1 = select_files(refs, &listed, &already, used_bytes);
    if !round1.is_empty() {
        for (k, v) in fetch_claude_files(paths, data, url, &round1).await? {
            used_bytes = used_bytes.saturating_add(v.bytes.len() as u64);
            already.insert(k.clone());
            fetched.insert(k, v);
        }
    }
    let (mut css_refs, mut css_seen) = (Vec::new(), HashSet::new());
    for (norm, file) in &fetched {
        if is_css_file(&file.content_type, norm) {
            for r in collect_css_refs(&String::from_utf8_lossy(&file.bytes), parent_dir(norm)) {
                push_unique(&mut css_refs, &mut css_seen, r);
            }
        }
    }
    let round2 = select_files(&css_refs, &listed, &already, used_bytes);
    if !round2.is_empty() {
        fetched.extend(fetch_claude_files(paths, data, url, &round2).await?);
    }
    Ok(rewrite_html(html, url, &fetched))
}

/// Where a version of a Claude artifact's page is kept, if its address is valid.
pub fn claude_page_path(data: &Path, url: &str, version: &str) -> Option<PathBuf> {
    let folder = root(data).join(CLAUDE).join(claude_address(url)?);
    let version = claude_version(version);
    let whole = folder.join(format!("{version}.whole.html"));
    if whole.is_file() {
        return Some(whole);
    }
    let plain = folder.join(format!("{version}.html"));
    if plain.is_file() && std::fs::read_to_string(&plain).is_ok_and(|html| !collect_html_refs(&html).is_empty()) {
        return Some(whole);
    }
    Some(plain)
}

pub fn claude_has_version(data: &Path, url: &str, version: &str) -> bool {
    claude_page_path(data, url, version).is_some_and(|file| file.is_file())
}

pub fn is_claude_unreachable(error: &str) -> bool {
    error.contains("cannot reach your Claude artifacts") || error.contains("not installed")
}

/// Reads a page of the person's Claude account, once for each version of it, and gives the file it is kept in.
pub async fn claude_read(paths: &Paths, data: &Path, url: &str, version: &str) -> Result<PathBuf, String> {
    let id = claude_address(url).ok_or("That is not an artifact on claude.ai.")?;
    let version = claude_version(version);
    let folder = root(data).join(CLAUDE).join(id);
    let (whole, plain) = (folder.join(format!("{version}.whole.html")), folder.join(format!("{version}.html")));
    let key = read_key(data, id, &version);

    if whole.is_file() {
        return Ok(whole);
    }
    let bundle_failed = |k: &ReadKey| CLAUDE_BUNDLE_FAILED.lock().unwrap_or_else(std::sync::PoisonError::into_inner).contains(k);
    if plain.is_file() && (bundle_failed(&key) || std::fs::read_to_string(&plain).is_ok_and(|h| collect_html_refs(&h).is_empty())) {
        return Ok(plain);
    }

    CLAUDE_READS
        .run(
            key.clone(),
            || Err("Claude Code read was stopped.".to_owned()),
            || async {
                if whole.is_file() {
                    return Ok(whole);
                }
                if plain.is_file() && bundle_failed(&key) {
                    return Ok(plain);
                }
                let html = if plain.is_file() {
                    std::fs::read_to_string(&plain).map_err(|e| format!("The page could not be read: {e}."))?
                } else {
                    let (text, _) = ask_claude(paths, data, &json!({"action": "read", "url": url})).await?;
                    let html = claude_page(&text).ok_or("This artifact has no page to show here. Open it on claude.ai.")?;
                    remove_own_folder(&root(data).join(CLAUDE), &folder);
                    std::fs::create_dir_all(&folder)
                        .and_then(|()| write_atomic(&plain, html.as_bytes()))
                        .map_err(|e| format!("The page could not be kept: {e}."))?;
                    html
                };
                let refs = collect_html_refs(&html);
                if refs.is_empty() {
                    return Ok(plain);
                }
                match bundle_claude_page(paths, data, url, &html, &refs).await {
                    Ok(bundled) => match write_atomic(&whole, bundled.as_bytes()) {
                        Ok(()) => {
                            crate::previews::clear(&folder);
                            Ok(whole)
                        }
                        Err(e) => {
                            crate::log_debug!("artifacts", "claude whole page could not be kept for {url}: {e}");
                            CLAUDE_BUNDLE_FAILED.lock().unwrap_or_else(std::sync::PoisonError::into_inner).insert(key);
                            Ok(plain)
                        }
                    },
                    Err(e) => {
                        crate::log_debug!("artifacts", "claude artifact bundle failed for {url}: {e}");
                        CLAUDE_BUNDLE_FAILED.lock().unwrap_or_else(std::sync::PoisonError::into_inner).insert(key);
                        Ok(plain)
                    }
                }
            },
        )
        .await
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
        let save = |title: &str, file: &Path, id: Option<&str>| save(&data, ("p1", "c1", Some(ProviderId::Codex)), (title, id), file, &within);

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

        let legacy: ClaudeArtifact =
            serde_json::from_str(r#"{"title":"Old","url":"https://claude.ai/artifact/Old1","updatedAt":"2026-01-01T00:00:00Z","page":true}"#).unwrap();
        assert_eq!(legacy.kind, "");

        assert_eq!(
            claude_page("[Artifact x; raw HTML follows]\ndata:\n<cowritten-artifact-html>\n<!doctype html><p>Hi</p>\n</cowritten-artifact-html>").as_deref(),
            Some("<!doctype html><p>Hi</p>")
        );
        let scratch = tempfile::tempdir().unwrap();
        let saved = scratch.path().join("artifact-1.html");
        std::fs::write(&saved, "<p>Big</p>").unwrap();
        assert_eq!(claude_page(&format!("49.4KB total — full HTML saved to {} — that file", saved.display())).as_deref(), Some("<p>Big</p>"));
        assert_eq!(claude_page("nothing"), None);
        assert!(claude_address("https://claude.ai/artifact/a\"}, {").is_none() && claude_address("https://claude.ai/chat/x").is_none());
    }

    #[test]
    fn normalizes_local_references_and_ignores_external() {
        for (raw, base, expected) in [
            ("./assets/site.css?v=100", "", Some("assets/site.css")),
            ("../img/01-main.webp#hero", "assets", Some("img/01-main.webp")),
            ("/brand/mark.svg", "assets/sub", Some("brand/mark.svg")),
            ("img/my%20pic.png?w=200", "", Some("img/my pic.png")),
            ("a/b/../c.js", "", Some("a/c.js")),
        ] {
            assert_eq!(normalize_ref(raw, base).as_deref(), expected);
        }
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
            vec!["assets/css/tokens.css", "assets/shared/reset.css", "assets/css/fonts/inter.woff2", "assets/img/hero.webp"]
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
            FetchedFile { content_type: "text/css".to_owned(), bytes: b"@import \"sub.css\";\n.a{background:url(../img/a.png);content:'</style>'}".to_vec() },
        );
        files.insert("assets/sub.css".to_owned(), FetchedFile { content_type: "text/css".to_owned(), bytes: b"h1{color:red}".to_vec() });
        files.insert("assets/first.js".to_owned(), FetchedFile { content_type: "text/javascript".to_owned(), bytes: b"console.log('1</script>');".to_vec() });
        files.insert("assets/mod.js".to_owned(), FetchedFile { content_type: "text/javascript".to_owned(), bytes: b"export const x = 1;".to_vec() });
        files.insert("assets/second.js".to_owned(), FetchedFile { content_type: "text/javascript".to_owned(), bytes: b"console.log('2');".to_vec() });
        files.insert("img/a.png".to_owned(), FetchedFile { content_type: "image/png".to_owned(), bytes: vec![1, 2, 3] });
        files.insert("brand/icons.svg".to_owned(), FetchedFile { content_type: "image/svg+xml".to_owned(), bytes: b"<svg id=\"arrow\"></svg>".to_vec() });

        let artifact_url = "https://claude.ai/artifact/AbCd1234";
        let out = rewrite_html(html, artifact_url, &files);
        let png_data = data_url("image/png", &[1, 2, 3]);
        let svg_data = data_url("image/svg+xml", b"<svg id=\"arrow\"></svg>");

        assert!(out.contains(&format!("<style media=\"screen\">h1{{color:red}}\n.a{{background:url({png_data});content:'<\\/style>'}}</style>")));
        assert!(out.contains("<script type=\"module\">export const x = 1;</script>"));
        assert!(out.contains("<!-- keep me verbatim --><p>Hello &amp; world</p>"));
        assert!(out.contains(&format!("<img src=\"{png_data}\" srcset=\"{png_data} 1x, img/missing.png 2x\">")));
        assert!(out.contains(&format!("<div style=\"background:url({png_data})\"></div>")));
        assert!(out.contains(&format!("<use href=\"{svg_data}#arrow\"/>")));
        assert!(out.contains(&format!("<a href=\"{artifact_url}\">About</a>")));
        assert!(out.contains("<a href=\"#top\">Top</a>"));
        assert!(out.contains("<a href=\"https://example.com\">Ext</a>"));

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
            mk("img/huge.png", "image/png", (6 << 20) + 1),
            mk("img/big.png", "image/png", 5 << 20),
            mk("img/med.png", "image/png", 4 << 20),
            mk("img/small.png", "image/png", 1 << 20),
            mk("assets/app.js", "text/javascript", 2 << 20),
            mk("assets/site.css", "text/css", 1 << 20),
        ];
        let refs: Vec<String> = listed.iter().map(|f| f.norm.clone()).collect();
        let names: Vec<String> = select_files(&refs, &listed, &HashSet::new(), 0).into_iter().map(|f| f.norm).collect();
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

        let mk = |path: &str, ct: &str, bytes: &[u8]| ListedFile {
            path: path.to_owned(),
            norm: path.to_owned(),
            content_type: ct.to_owned(),
            size_bytes: bytes.len() as u64,
            sha256: sha256_hex(bytes),
        };
        let expected =
            vec![mk("assets/ok.css", "text/css", ok_bytes), mk("assets/bad.css", "text/css", ok_bytes), mk("assets/escape.txt", "text/plain", b"secret")];
        let got = read_verified_files(&saved, &expected);
        assert_eq!(got.len(), 1);
        assert!(got.contains_key("assets/ok.css"));
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn claude_read_bundles_multi_file_page_end_to_end() {
        use std::os::unix::fs::PermissionsExt;

        let scratch = tempfile::tempdir().unwrap();
        let (data, bin, files_dir, call_log) =
            (scratch.path().join("data"), scratch.path().join("bin"), scratch.path().join("scratchpad"), scratch.path().join("calls.log"));
        std::fs::create_dir_all(&bin).unwrap();
        std::fs::create_dir_all(files_dir.join("assets")).unwrap();
        std::fs::create_dir_all(files_dir.join("img")).unwrap();

        let (css, js, img1, img2, bg) = (b"body { background: url('../img/bg.png'); }", b"window.__loaded = '</script>';", b"WEBP1", b"WEBP2", b"PNGDATA");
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

        let fixture_path = scratch.path().join("fixture.json");
        std::fs::write(
            &fixture_path,
            serde_json::to_vec(&json!({
                "multi_html": multi_html, "single_html": single_html, "file_list": file_list,
                "files_dir": files_dir.display().to_string(), "call_log": call_log.display().to_string(),
            }))
            .unwrap(),
        )
        .unwrap();

        let script = format!(
            r#"#!/usr/bin/python3
import json, sys
with open({fixture_path:?}) as f:
    fx = json.load(f)
prompt = next((sys.argv[i + 1] for i, a in enumerate(sys.argv) if a == "-p" and i + 1 < len(sys.argv)), "")
prefix = "Call the Artifact tool once with exactly "
inp = json.loads(prompt[prompt.index(prefix) + len(prefix):])
with open(fx["call_log"], "a") as log:
    log.write(json.dumps(inp, sort_keys=True) + "\n")
print(json.dumps({{"type": "system", "subtype": "init", "tools": ["Artifact"]}}), flush=True)
print(json.dumps({{"type": "assistant", "message": {{"content": [{{"type": "tool_use", "name": "Artifact", "input": inp}}]}}}}), flush=True)
action, url = inp.get("action"), inp.get("url", "")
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

        let (url, ver) = ("https://claude.ai/artifact/Multi1", "2026-12-31T00:00:00Z");
        assert!(!claude_has_version(&data, url, ver));
        let out_path = claude_read(&paths, &data, url, ver).await.unwrap();
        assert!(out_path.to_string_lossy().ends_with(".whole.html"), "{}", out_path.display());
        assert!(claude_has_version(&data, url, ver));
        assert_eq!(claude_page_path(&data, url, ver).as_deref(), Some(out_path.as_path()));

        let bundled = std::fs::read_to_string(&out_path).unwrap();
        let (bg_data, img1_data, img2_data) = (data_url("image/png", bg), data_url("image/webp", img1), data_url("image/webp", img2));
        assert!(bundled.contains(&format!("<style>body {{ background: url({bg_data}); }}</style>")));
        assert!(bundled.contains(&format!("<img src=\"{img1_data}\" srcset=\"{img1_data} 1x, {img2_data} 2x\">")));
        assert!(bundled.contains(&format!("<a href=\"{url}\">More</a><a href=\"#top\">Top</a>")));
        assert!(bundled.find("<script defer>window.__loaded = '<\\/script>';</script>").unwrap() < bundled.rfind("</body>").unwrap());

        let calls_before = std::fs::read_to_string(&call_log).unwrap().lines().count();
        assert_eq!(calls_before, 4);
        assert_eq!(claude_read(&paths, &data, url, ver).await.unwrap(), out_path);
        assert_eq!(std::fs::read_to_string(&call_log).unwrap().lines().count(), calls_before);

        let single_url = "https://claude.ai/artifact/Single1";
        let single_path = claude_read(&paths, &data, single_url, ver).await.unwrap();
        assert!(single_path.to_string_lossy().ends_with(".html") && !single_path.to_string_lossy().ends_with(".whole.html"));
        assert!(claude_has_version(&data, single_url, ver));
        assert_eq!(std::fs::read_to_string(&call_log).unwrap().lines().count(), calls_before + 1);

        let upgrade_url = "https://claude.ai/artifact/Upgrade1";
        let upgrade_dir = root(&data).join(CLAUDE).join("Upgrade1");
        std::fs::create_dir_all(&upgrade_dir).unwrap();
        std::fs::write(upgrade_dir.join(format!("{}.html", claude_version(ver))), multi_html).unwrap();
        let old_preview = upgrade_dir.join(".preview-light.png");
        std::fs::write(&old_preview, b"old-preview").unwrap();
        assert!(!claude_has_version(&data, upgrade_url, ver));

        let before_upgrade_calls = std::fs::read_to_string(&call_log).unwrap().lines().count();
        let upgraded = claude_read(&paths, &data, upgrade_url, ver).await.unwrap();
        assert!(upgraded.to_string_lossy().ends_with(".whole.html"));
        assert!(!old_preview.exists());
        assert!(claude_has_version(&data, upgrade_url, ver));
        assert_eq!(std::fs::read_to_string(&call_log).unwrap().lines().count(), before_upgrade_calls + 3);

        let fail_url = "https://claude.ai/artifact/FailList";
        let before_fail_calls = std::fs::read_to_string(&call_log).unwrap().lines().count();
        let fallback = claude_read(&paths, &data, fail_url, ver).await.unwrap();
        assert!(fallback.to_string_lossy().ends_with(".html") && !fallback.to_string_lossy().ends_with(".whole.html"));
        let after_first_fail = std::fs::read_to_string(&call_log).unwrap().lines().count();
        assert_eq!(after_first_fail, before_fail_calls + 2);
        assert_eq!(claude_read(&paths, &data, fail_url, ver).await.unwrap(), fallback);
        assert_eq!(std::fs::read_to_string(&call_log).unwrap().lines().count(), after_first_fail);
    }
}
