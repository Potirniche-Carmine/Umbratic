//! Artifacts: pages, documents and pictures an agent made to be looked at, kept per project so that they are found again
//! without the chat they came from.
//!
//! ```text
//! <data>/artifacts/
//!   <project>/<id>/          `artifact.json` and the file itself, named after its title
//! ```

use std::collections::HashMap;
use std::future::Future;
use std::hash::Hash;
use std::path::{Component, Path, PathBuf};
use std::sync::{LazyLock, Mutex};
use std::time::UNIX_EPOCH;

use base64::Engine as _;
use serde::{Deserialize, Serialize};
use tokio::sync::watch;

use crate::model::{Artifact, ProviderId};
use crate::store::{now, random_id, remove_own_folder};
use crate::videos;

/// The largest file kept as an artifact: another computer takes 32 MB at most, and a picture goes as a `data:` URL.
const MOST_BYTES: u64 = 16 << 20;
const MOST_TITLE: usize = 120;
const KINDS: [&str; 17] = ["html", "htm", "md", "svg", "png", "jpg", "jpeg", "gif", "webp", "pdf", "csv", "docx", "pptx", "mp4", "m4v", "mov", "webm"];
const ABOUT: &str = "artifact.json";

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

/// Copies `file` to `to`. A page that does not name its encoding gets UTF-8's mark: a browser that opens it as a file
/// takes it for Latin-1 otherwise, and its picture shows `Â·` for `·`.
fn write_kept(file: &Path, to: &Path, extension: &str) -> std::io::Result<()> {
    const MARK: &[u8] = b"\xef\xbb\xbf";
    if !matches!(extension, "html" | "htm") {
        return std::fs::copy(file, to).map(|_| ());
    }
    let page = std::fs::read(file)?;
    let head = String::from_utf8_lossy(&page[..page.len().min(1024)]).to_ascii_lowercase();
    let named = page.starts_with(MARK) || head.contains("charset") || std::str::from_utf8(&page).is_err();
    std::fs::write(to, if named { page } else { [MARK, &page].concat() })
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
    let most = if videos::is_video(&file) { videos::MOST_VIDEO_BYTES } else { MOST_BYTES };
    if !metadata.is_file() || metadata.len() > most {
        return Err(format!("This artifact can be a file of at most {} MB.", most >> 20));
    }
    if videos::is_video(&file) && !videos::playable(&file) {
        return Err("That file is not a video that can be played.".to_owned());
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
    write_kept(&file, &coming, &extension).and_then(|()| std::fs::rename(&coming, folder.join(&kept.file))).map_err(cannot)?;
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

/// Whether `path` is an artifact's file.
pub fn holds(data: &Path, path: &Path) -> bool {
    let (Some(root), Ok(path)) = (canonical_root(data), std::fs::canonicalize(path)) else { return false };
    path.starts_with(root)
        && path.is_file()
        && path.file_name().is_some_and(|name| {
            let name = name.to_string_lossy();
            name != ABOUT && !name.starts_with(".preview-")
        })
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
        assert_eq!(std::fs::read_to_string(&two.path).unwrap(), "\u{feff}<h1>Two</h1>");
        std::fs::write(work.join("b.html"), "<meta charset=utf-8>Hi").unwrap();
        let named = save("Named", &work.join("b.html"), None).unwrap();
        assert_eq!(std::fs::read_to_string(&named.path).unwrap(), "<meta charset=utf-8>Hi");
        remove(&data, "p1", &named.id).unwrap();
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
        std::fs::write(work.join("film.mp4"), b"\0\0\0\x20ftypisom0000").unwrap();
        std::fs::write(work.join("list.mp4"), "#EXTM3U").unwrap();
        let film = save("Film", &work.join("film.mp4"), None).unwrap();
        assert!(film.path.ends_with("Film.mp4") && save("List", &work.join("list.mp4"), None).is_err());
        remove(&data, "p1", &film.id).unwrap();
        assert!(save("Two", &work.join("a.html"), Some("nope")).is_err() && save("Two", &work.join("a.html"), Some("../p1")).is_err());
        assert!(save("  ", &work.join("a.html"), None).is_err());

        remove(&data, "p1", &one.id).unwrap();
        assert!(list(&data, "p1").is_empty() && remove(&data, "p1", "..").is_err());
    }
}
