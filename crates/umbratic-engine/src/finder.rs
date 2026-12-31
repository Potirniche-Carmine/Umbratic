//! Finds the files and folders of a channel's folder (and any extra folders attached to it) by a few typed letters,
//! for `@` in the message box. A repository is listed by `git ls-files`, so what it ignores stays out; any other
//! folder by a walk that leaves out hidden and heavy folders. Listings are kept fresh in the background: a stale
//! listing is served at once and refreshed off the request path, at most one listing per folder runs at a time, and
//! per-keystroke ranking runs off the async runtime without allocating per path.

use std::collections::{BTreeSet, HashMap, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard, OnceLock};
use std::time::{Duration, Instant, UNIX_EPOCH};

use tokio::process::Command;
use tokio::sync::watch;

use crate::model::Found;
use crate::providers::Paths;

/// The most files a listing holds: in a bigger folder only these are found.
const MOST_LISTED: usize = 50_000;
/// The most folders a walk opens.
const MOST_OPENED: usize = 20_000;
/// The most files whose modification time is read when building a listing, so big repos stay fast.
const MOST_MTIMES: usize = 4_000;
/// How many empty-query entries are precomputed per listing for files and folders.
const MOST_DEFAULT: usize = 100;
/// How long a listing is used before a background refresh is kicked off.
const FRESH: Duration = Duration::from_secs(10);
/// How long a listing is held after it was made: folders no one searches any more are let go.
const KEPT: Duration = Duration::from_secs(15 * 60);
/// Folders a walk leaves out besides hidden ones: what tools build and download, never what the person writes.
const HEAVY: &[&str] = &["node_modules", "target", "build", "dist"];
/// What a match in the file's own name is worth over one in its path.
const NAME: i32 = 40;

/// Optional narrowing requested by the `@` picker.
#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum FindKind {
    File,
    Folder,
}

impl FindKind {
    fn matches(self, folder: bool) -> bool {
        match self {
            FindKind::File => !folder,
            FindKind::Folder => folder,
        }
    }
}

/// One indexed file or folder inside a single root listing.
struct Entry {
    /// Relative path inside the root folder (forward slashes).
    rel: String,
    /// Lowercased `rel` when `rel` is ASCII or lowercasing keeps byte length unchanged; empty otherwise.
    lower: String,
    /// Byte offset of the file/folder's own name within `rel`.
    name_start: usize,
    /// Whether `rel` is pure ASCII (enables the zero-allocation byte fast path).
    ascii: bool,
    /// Number of `/` separators in `rel` (depth from root).
    depth: u16,
    /// Whether this entry is a folder.
    folder: bool,
    /// Last-modified time in seconds since the Unix epoch (0 if unknown or skipped).
    modified: u64,
    /// Character count of `rel` for tie-breaking.
    chars_len: usize,
}

impl Entry {
    fn new(rel: String, folder: bool, modified: u64) -> Self {
        let ascii = rel.is_ascii();
        let lower = if ascii {
            rel.to_ascii_lowercase()
        } else {
            let l = rel.to_lowercase();
            if l.chars().count() == rel.chars().count() {
                l
            } else {
                String::new()
            }
        };
        let name_start = rel.rfind('/').map_or(0, |at| at + 1);
        let depth = rel.bytes().filter(|&b| b == b'/').count().min(u16::MAX as usize) as u16;
        let chars_len = if ascii { rel.len() } else { rel.chars().count() };
        Self { rel, lower, name_start, ascii, depth, folder, modified, chars_len }
    }

    fn to_found(&self, prefix: Option<(&str, &str)>) -> Found {
        match prefix {
            None => Found { path: self.rel.clone(), folder: self.folder, root: None },
            Some((abs_root, label)) => {
                let path =
                    if abs_root.ends_with('/') || abs_root.ends_with('\\') { format!("{abs_root}{}", self.rel) } else { format!("{abs_root}/{}", self.rel) };
                Found { path, folder: self.folder, root: Some(label.to_owned()) }
            }
        }
    }
}

struct Listing {
    entries: Vec<Entry>,
    /// Indices into `entries` of the most recently modified files.
    recent_files: Vec<usize>,
    /// Indices into `entries` of the folders nearest the root.
    top_folders: Vec<usize>,
}

struct Cached {
    at: Instant,
    listing: Arc<Listing>,
}

#[derive(Default)]
struct Cache {
    kept: HashMap<PathBuf, Cached>,
    /// The folders being listed now. Each one's sender goes away when its listing is kept, which wakes who waits for
    /// it, also when that began waiting just after.
    listing: HashMap<PathBuf, watch::Receiver<()>>,
}

fn lock_cache() -> MutexGuard<'static, Cache> {
    static CACHE: OnceLock<Mutex<Cache>> = OnceLock::new();
    CACHE.get_or_init(Default::default).lock().unwrap_or_else(|poisoned| poisoned.into_inner())
}

/// The files and folders in `folder` and `extra_folders` that `query` names best, at most `most`, best first.
/// When `query` is empty and `kind` is `None`, warms the listings in the background and returns nothing.
/// When `query` is empty and `kind` is `Some(_)`, returns the most recent files or the shallowest folders.
pub async fn find(paths: &Paths, folder: Option<&Path>, extra_folders: &[PathBuf], query: &str, kind: Option<FindKind>, most: usize) -> Vec<Found> {
    let query = query.trim();
    let mut roots: Vec<(PathBuf, Option<(String, String)>)> = Vec::with_capacity(1 + extra_folders.len());
    if let Some(primary) = folder {
        roots.push((primary.to_path_buf(), None));
    }
    for extra in extra_folders {
        if folder.is_some_and(|primary| primary == extra.as_path()) {
            continue;
        }
        let abs = extra.to_string_lossy().into_owned();
        let label = extra.file_name().map(|name| name.to_string_lossy().into_owned()).filter(|name| !name.is_empty()).unwrap_or_else(|| abs.clone());
        roots.push((extra.clone(), Some((abs, label))));
    }
    if roots.is_empty() || most == 0 {
        return Vec::new();
    }

    // Empty query with no kind: warm listings in the background without blocking or returning rows.
    if query.is_empty() && kind.is_none() {
        for (root, _) in roots {
            look(paths, &root);
        }
        return Vec::new();
    }

    let mut listings = Vec::with_capacity(roots.len());
    for (root, prefix) in roots {
        let listing = get_listing(paths, &root).await;
        listings.push((listing, prefix));
    }

    let total_entries: usize = listings.iter().map(|(listing, _)| listing.entries.len()).sum();
    if total_entries <= 5_000 {
        return if query.is_empty() {
            let Some(kind) = kind else { return Vec::new() };
            default_entries(&listings, kind, most)
        } else {
            rank_listings(&listings, query, kind, most)
        };
    }

    let query = query.to_owned();
    tokio::task::spawn_blocking(move || {
        if query.is_empty() {
            let Some(kind) = kind else { return Vec::new() };
            default_entries(&listings, kind, most)
        } else {
            rank_listings(&listings, &query, kind, most)
        }
    })
    .await
    .unwrap_or_default()
}

/// What is kept of `folder`, and the listing of it that runs now: one is started when what is kept is missing or no
/// longer fresh, unless one runs already.
fn look(paths: &Paths, folder: &Path) -> (Option<Arc<Listing>>, Option<watch::Receiver<()>>) {
    let mut cache = lock_cache();
    let kept = cache.kept.get(folder).map(|cached| (cached.at.elapsed() < FRESH, cached.listing.clone()));
    if let Some((true, listing)) = kept {
        return (Some(listing), None);
    }
    let kept = kept.map(|(_, listing)| listing);
    if let Some(running) = cache.listing.get(folder).filter(|running| running.has_changed().is_ok()) {
        return (kept, Some(running.clone()));
    }
    let (running, wait) = watch::channel(());
    cache.listing.insert(folder.to_owned(), wait.clone());
    drop(cache);
    let git = git_lister(paths, folder);
    let folder = folder.to_owned();
    tokio::spawn(async move {
        let listing = build_listing(git, &folder).await;
        let mut cache = lock_cache();
        cache.kept.retain(|_, cached| cached.at.elapsed() < KEPT);
        cache.listing.remove(&folder);
        cache.kept.insert(folder, Cached { at: Instant::now(), listing });
        drop(cache);
        drop(running);
    });
    (kept, Some(wait))
}

/// The listing of `folder`: what is kept of it at once, though it may be a little old, or the first one once it is made.
async fn get_listing(paths: &Paths, folder: &Path) -> Arc<Listing> {
    let (kept, running) = look(paths, folder);
    if let Some(listing) = kept {
        return listing;
    }
    if let Some(mut running) = running {
        // Ends when the sender goes away, whether that was before or after this began to wait.
        while running.changed().await.is_ok() {}
    }
    lock_cache().kept.get(folder).map(|cached| cached.listing.clone()).unwrap_or_else(|| Arc::new(empty_listing()))
}

/// The git command that lists `folder`, or None when git is not installed.
fn git_lister(paths: &Paths, folder: &Path) -> Option<Command> {
    let mut command = paths.command(&paths.find("git")?);
    command.args(["ls-files", "--cached", "--others", "--exclude-standard", "-z"]).current_dir(folder).env("GIT_TERMINAL_PROMPT", "0");
    Some(command)
}

fn empty_listing() -> Listing {
    Listing { entries: Vec::new(), recent_files: Vec::new(), top_folders: Vec::new() }
}

async fn build_listing(git: Option<Command>, folder: &Path) -> Arc<Listing> {
    let git_files = match git {
        Some(mut git) => match tokio::time::timeout(Duration::from_secs(10), git.output()).await {
            Ok(Ok(out)) if out.status.success() => {
                let stdout = String::from_utf8_lossy(&out.stdout);
                Some(stdout.split('\0').filter(|path| !path.is_empty()).take(MOST_LISTED).map(str::to_owned).collect::<Vec<_>>())
            }
            _ => None,
        },
        None => None,
    };
    let files: Vec<String> = match git_files {
        Some(files) => files,
        None => {
            let root = folder.to_owned();
            tokio::task::spawn_blocking(move || walk(&root)).await.unwrap_or_default()
        }
    };
    let root = folder.to_owned();
    tokio::task::spawn_blocking(move || Arc::new(index_files(&root, files))).await.unwrap_or_else(|_| Arc::new(empty_listing()))
}

/// The files under `root`, nearest first, leaving out hidden and heavy folders.
fn walk(root: &Path) -> Vec<String> {
    let mut files = Vec::new();
    let mut waiting = VecDeque::from([String::new()]);
    let mut opened = 0;
    while let Some(dir) = waiting.pop_front() {
        opened += 1;
        if opened > MOST_OPENED {
            break;
        }
        let Ok(entries) = std::fs::read_dir(root.join(&dir)) else { continue };
        let mut entries: Vec<_> = entries.flatten().collect();
        entries.sort_by_key(|entry| entry.file_name());
        for entry in entries {
            let Some(name) = entry.file_name().to_str().map(str::to_owned) else { continue };
            let Ok(kind) = entry.file_type() else { continue };
            let path = if dir.is_empty() { name.clone() } else { format!("{dir}/{name}") };
            if kind.is_dir() {
                if !name.starts_with('.') && !HEAVY.contains(&name.as_str()) {
                    waiting.push_back(path);
                }
            } else if kind.is_file() {
                files.push(path);
                if files.len() >= MOST_LISTED {
                    return files;
                }
            }
        }
    }
    files
}

/// Builds a searchable `Listing` from relative file paths, collecting bounded mtimes off the async runtime.
fn index_files(root: &Path, files: Vec<String>) -> Listing {
    let mut folders = BTreeSet::new();
    for file in &files {
        let mut at = file.as_str();
        while let Some(cut) = at.rfind('/') {
            at = &at[..cut];
            if !folders.insert(at.to_owned()) {
                break;
            }
        }
    }

    let collect_mtimes = files.len() <= MOST_MTIMES;
    let mut entries = Vec::with_capacity(files.len() + folders.len());
    for rel in files {
        let modified = if collect_mtimes {
            std::fs::metadata(root.join(&rel))
                .ok()
                .and_then(|meta| meta.modified().ok())
                .and_then(|time| time.duration_since(UNIX_EPOCH).ok())
                .map_or(0, |dur| dur.as_secs())
        } else {
            0
        };
        entries.push(Entry::new(rel, false, modified));
    }
    let file_count = entries.len();
    for rel in folders {
        entries.push(Entry::new(rel, true, 0));
    }

    let mut recent_files: Vec<usize> = (0..file_count).collect();
    recent_files.sort_by(|&a, &b| entries[b].modified.cmp(&entries[a].modified).then(entries[a].depth.cmp(&entries[b].depth)).then(a.cmp(&b)));
    recent_files.truncate(MOST_DEFAULT);

    let mut top_folders: Vec<usize> = (file_count..entries.len()).collect();
    top_folders.sort_by(|&a, &b| entries[a].depth.cmp(&entries[b].depth).then_with(|| entries[a].rel.cmp(&entries[b].rel)));
    top_folders.truncate(MOST_DEFAULT);

    Listing { entries, recent_files, top_folders }
}

/// Returns default entries for an empty query with a picked kind across all roots.
fn default_entries(listings: &[(Arc<Listing>, Option<(String, String)>)], kind: FindKind, most: usize) -> Vec<Found> {
    match kind {
        FindKind::File => {
            let mut items: Vec<(u64, u16, usize, usize)> = Vec::new();
            for (root_idx, (listing, _)) in listings.iter().enumerate() {
                for &idx in &listing.recent_files {
                    let entry = &listing.entries[idx];
                    items.push((entry.modified, entry.depth, root_idx, idx));
                }
            }
            items.sort_by(|a, b| b.0.cmp(&a.0).then(a.1.cmp(&b.1)).then(a.2.cmp(&b.2)).then(a.3.cmp(&b.3)));
            items
                .into_iter()
                .take(most)
                .map(|(_, _, root_idx, idx)| {
                    let (listing, prefix) = &listings[root_idx];
                    listing.entries[idx].to_found(prefix.as_ref().map(|(a, b)| (a.as_str(), b.as_str())))
                })
                .collect()
        }
        FindKind::Folder => {
            let mut items: Vec<(u16, &str, usize, usize)> = Vec::new();
            for (root_idx, (listing, _)) in listings.iter().enumerate() {
                for &idx in &listing.top_folders {
                    let entry = &listing.entries[idx];
                    items.push((entry.depth, entry.rel.as_str(), root_idx, idx));
                }
            }
            items.sort_by(|a, b| a.0.cmp(&b.0).then(a.1.cmp(b.1)).then(a.2.cmp(&b.2)).then(a.3.cmp(&b.3)));
            items
                .into_iter()
                .take(most)
                .map(|(_, _, root_idx, idx)| {
                    let (listing, prefix) = &listings[root_idx];
                    listing.entries[idx].to_found(prefix.as_ref().map(|(a, b)| (a.as_str(), b.as_str())))
                })
                .collect()
        }
    }
}

/// Ranks entries across one or more root listings with zero allocations per ASCII path.
fn rank_listings(listings: &[(Arc<Listing>, Option<(String, String)>)], query: &str, kind: Option<FindKind>, most: usize) -> Vec<Found> {
    let query_lower = query.to_lowercase();
    let query_ascii = query_lower.is_ascii();
    let query_bytes = query_lower.as_bytes();
    let query_chars: Vec<char> = if query_ascii { Vec::new() } else { query_lower.chars().collect() };
    let whole = query_lower.contains('/');

    let mut scored: Vec<(i32, usize, usize, usize)> = Vec::new();
    for (root_idx, (listing, _)) in listings.iter().enumerate() {
        for (idx, entry) in listing.entries.iter().enumerate() {
            if let Some(k) = kind {
                if !k.matches(entry.folder) {
                    continue;
                }
            }
            let best = if query_ascii && entry.ascii {
                let named = if whole {
                    None
                } else {
                    score_ascii(query_bytes, &entry.rel.as_bytes()[entry.name_start..], &entry.lower.as_bytes()[entry.name_start..]).map(|s| s + NAME)
                };
                let by_path = score_ascii(query_bytes, entry.rel.as_bytes(), entry.lower.as_bytes());
                named.into_iter().chain(by_path).max()
            } else {
                let q: Vec<char> = if query_ascii { query_lower.chars().collect() } else { query_chars.clone() };
                let name = &entry.rel[entry.name_start..];
                let named = if whole { None } else { score(&q, name).map(|s| s + NAME) };
                named.into_iter().chain(score(&q, &entry.rel)).max()
            };
            if let Some(score) = best {
                scored.push((score, entry.chars_len, root_idx, idx));
            }
        }
    }

    // Only the best few are put in order, however many match.
    let order = |a: &(i32, usize, usize, usize), b: &(i32, usize, usize, usize)| b.0.cmp(&a.0).then(a.1.cmp(&b.1)).then(a.2.cmp(&b.2)).then(a.3.cmp(&b.3));
    if most > 0 && scored.len() > most {
        scored.select_nth_unstable_by(most - 1, order);
        scored.truncate(most);
    }
    scored.sort_unstable_by(order);
    scored
        .into_iter()
        .take(most)
        .map(|(_, _, root_idx, idx)| {
            let (listing, prefix) = &listings[root_idx];
            listing.entries[idx].to_found(prefix.as_ref().map(|(a, b)| (a.as_str(), b.as_str())))
        })
        .collect()
}

/// Zero-allocation ASCII fast path for `score`. Produces the exact same scores as `score`.
fn score_ascii(query: &[u8], original: &[u8], lower: &[u8]) -> Option<i32> {
    if query.is_empty() || query.len() > lower.len() {
        return None;
    }
    let first = query[0];
    let mut best: Option<i32> = None;
    let limit = lower.len() - query.len();
    let mut start = 0;
    while start <= limit {
        // Fast scan to the next occurrence of the first byte.
        let Some(offset) = lower[start..=limit].iter().position(|&b| b == first) else {
            break;
        };
        start += offset;
        let mut total = -(start.min(5) as i32);
        let mut last: Option<usize> = None;
        let mut next = 0;
        let mut at = start;
        while at < lower.len() && next < query.len() {
            if lower[at] == query[next] {
                total += 2;
                if at == 0 {
                    total += 20;
                } else if starts_word_ascii(original[at - 1], original[at]) {
                    total += 12;
                }
                match last {
                    Some(before) if before + 1 == at => total += 20,
                    Some(before) => total -= 2 * (at - before - 1).min(3) as i32,
                    None => {}
                }
                last = Some(at);
                next += 1;
            }
            at += 1;
        }
        if next < query.len() {
            // A later start has fewer letters left to match in.
            break;
        }
        if query.len() == lower.len() {
            total += 30;
        }
        best = Some(best.map_or(total, |b| b.max(total)));
        start += 1;
    }
    best
}

#[inline]
fn starts_word_ascii(before: u8, curr: u8) -> bool {
    matches!(before, b' ' | b'/' | b'\\' | b'_' | b'-' | b'.' | b':' | b'@' | b'#') || (before.is_ascii_lowercase() && curr.is_ascii_uppercase())
}

/// The entries `query` matches, best first: a match in the name beats one in the path, and of two as good the shorter
/// path comes first, then the one listed first. A query with a `/` in it is matched against the whole path.
pub fn rank(listing: &[Found], query: &str, most: usize) -> Vec<Found> {
    let entries: Vec<Entry> = listing.iter().map(|found| Entry::new(found.path.clone(), found.folder, 0)).collect();
    let wrapped = Arc::new(Listing { entries, recent_files: Vec::new(), top_folders: Vec::new() });
    rank_listings(&[(wrapped, None)], query, None, most)
}

/// How well `query` (lowercase) matches `text` as letters in order, or None when it does not: each letter counts, more
/// at the start of a word and after the one before it, less after a gap. The same as `score` in
/// `packages/app/src/lookup.ts`.
pub fn score(query: &[char], text: &str) -> Option<i32> {
    if text.is_ascii() && query.iter().all(|c| c.is_ascii()) {
        let mut qbuf = [0u8; 128];
        if query.len() <= qbuf.len() {
            for (i, &c) in query.iter().enumerate() {
                qbuf[i] = c as u8;
            }
            let lower = text.to_ascii_lowercase();
            return score_ascii(&qbuf[..query.len()], text.as_bytes(), lower.as_bytes());
        }
    }
    let original: Vec<char> = text.chars().collect();
    let lower: Vec<char> = text.to_lowercase().chars().collect();
    // A letter that lowercases to more than one keeps the two apart: such a text is matched as written.
    let lower = if lower.len() == original.len() { lower } else { original.iter().map(|letter| letter.to_ascii_lowercase()).collect() };
    if query.is_empty() || query.len() > lower.len() {
        return None;
    }
    let mut best: Option<i32> = None;
    for start in 0..=lower.len() - query.len() {
        if lower[start] != query[0] {
            continue;
        }
        let mut total = -(start.min(5) as i32);
        let mut last: Option<usize> = None;
        let mut next = 0;
        for (at, letter) in lower.iter().enumerate().skip(start) {
            if next == query.len() {
                break;
            }
            if *letter != query[next] {
                continue;
            }
            total += 2;
            if at == 0 {
                total += 20;
            } else if starts_word(&original, at) {
                total += 12;
            }
            match last {
                Some(before) if before + 1 == at => total += 20,
                Some(before) => total -= 2 * (at - before - 1).min(3) as i32,
                None => {}
            }
            last = Some(at);
            next += 1;
        }
        if next < query.len() {
            // A later start has fewer letters left to match in.
            break;
        }
        if query.len() == lower.len() {
            total += 30;
        }
        best = Some(best.map_or(total, |best| best.max(total)));
    }
    best
}

/// Whether a word starts at `at`: after a separator, or an upper-case letter after a lower-case one.
fn starts_word(text: &[char], at: usize) -> bool {
    let before = text[at - 1];
    matches!(before, ' ' | '/' | '\\' | '_' | '-' | '.' | ':' | '@' | '#') || (before.is_lowercase() && text[at].is_uppercase())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn listed(paths: &[&str]) -> Vec<Found> {
        let mut folders = BTreeSet::new();
        for file in paths {
            let mut at = *file;
            while let Some(cut) = at.rfind('/') {
                at = &at[..cut];
                if !folders.insert(at.to_owned()) {
                    break;
                }
            }
        }
        let mut out: Vec<Found> = paths.iter().map(|path| Found { path: (*path).to_owned(), folder: false, root: None }).collect();
        out.extend(folders.into_iter().map(|path| Found { path, folder: true, root: None }));
        out
    }

    fn names(found: &[Found]) -> Vec<String> {
        found.iter().map(|found| if found.folder { format!("{}/", found.path) } else { found.path.clone() }).collect()
    }

    fn of(query: &str, text: &str) -> Option<i32> {
        score(&query.chars().collect::<Vec<_>>(), text)
    }

    #[test]
    fn a_prefix_beats_a_word_start_which_beats_scattered_letters() {
        let prefix = of("comp", "composer.tsx").unwrap();
        let word = of("comp", "src/composer").unwrap();
        let inside = of("comp", "xcomposer").unwrap();
        let scattered = of("comp", "CommandOutputMenuPanel").unwrap();
        assert!(prefix > word && word > inside && inside > scattered, "{prefix} {word} {inside} {scattered}");
        assert_eq!(of("zz", "composer"), None);
        assert!(of("comp", "comp").unwrap() > prefix);
    }

    #[test]
    fn files_are_found_by_name_first_and_folders_too() {
        let listing =
            listed(&["README.md", "docs/components.md", "packages/app/src/Composer.tsx", "packages/app/src/compose/index.ts", "packages/app/src/App.tsx"]);
        assert_eq!(names(&rank(&listing, "composer", 4)), vec!["packages/app/src/Composer.tsx"]);
        let found = names(&rank(&listing, "comp", 4));
        assert_eq!(found.len(), 4, "{found:?}");
        assert!(found.contains(&"packages/app/src/compose/".to_owned()), "{found:?}");
        assert!(!found.contains(&"README.md".to_owned()), "{found:?}");
        assert_eq!(names(&rank(&listing, "app/src", 1)), vec!["packages/app/src/"]);
        assert!(rank(&listing, "qqq", 5).is_empty());
    }

    #[test]
    fn ties_keep_the_shorter_path_then_the_listing_order() {
        let listing = listed(&["b/note.md", "a/note.md", "deep/down/note.md"]);
        assert_eq!(names(&rank(&listing, "note", 3)), vec!["b/note.md", "a/note.md", "deep/down/note.md"]);
    }

    #[test]
    fn a_walk_leaves_out_hidden_and_heavy_folders() {
        let root = tempfile::tempdir().unwrap();
        for path in ["src/main.rs", ".git/config", "node_modules/x/index.js", "target/debug/app", ".env", "notes.md"] {
            let file = root.path().join(path);
            std::fs::create_dir_all(file.parent().unwrap()).unwrap();
            std::fs::write(file, "").unwrap();
        }
        let mut files = walk(root.path());
        files.sort();
        assert_eq!(files, vec![".env", "notes.md", "src/main.rs"]);
    }

    #[test]
    fn empty_query_with_kind_returns_recent_files_or_shallow_folders() {
        let root = tempfile::tempdir().unwrap();
        for path in ["a/b/c/deep.rs", "src/lib.rs", "docs/guide.md", "README.md"] {
            let file = root.path().join(path);
            std::fs::create_dir_all(file.parent().unwrap()).unwrap();
            std::fs::write(file, "x").unwrap();
        }
        let listing = Arc::new(index_files(root.path(), vec!["a/b/c/deep.rs".into(), "src/lib.rs".into(), "docs/guide.md".into(), "README.md".into()]));
        let folders = default_entries(&[(listing.clone(), None)], FindKind::Folder, 3);
        assert_eq!(names(&folders), vec!["a/", "docs/", "src/"]);
        let files = default_entries(&[(listing, None)], FindKind::File, 4);
        assert_eq!(files.len(), 4);
        assert!(files.iter().all(|f| !f.folder));
    }

    #[test]
    fn narrowed_rank_returns_only_requested_kind() {
        let listing = Arc::new(index_files(Path::new("/tmp"), vec!["src/compose/index.ts".into(), "src/Composer.tsx".into()]));
        let files = rank_listings(&[(listing.clone(), None)], "comp", Some(FindKind::File), 8);
        assert_eq!(names(&files), vec!["src/Composer.tsx", "src/compose/index.ts"]);
        assert!(files.iter().all(|f| !f.folder));
        let folders = rank_listings(&[(listing, None)], "comp", Some(FindKind::Folder), 8);
        assert_eq!(names(&folders), vec!["src/compose/"]);
        assert!(folders.iter().all(|f| f.folder));
    }

    #[test]
    fn extra_folders_use_absolute_paths_and_label_root() {
        let primary = Arc::new(index_files(Path::new("/main"), vec!["src/app.rs".into()]));
        let extra = Arc::new(index_files(Path::new("/other/docs-repo"), vec!["guides/app.md".into()]));
        let found = rank_listings(&[(primary, None), (extra, Some(("/other/docs-repo".to_owned(), "docs-repo".to_owned())))], "app", Some(FindKind::File), 8);
        assert_eq!(found.len(), 2);
        let first = found.iter().find(|f| f.root.is_none()).unwrap();
        assert_eq!(first.path, "src/app.rs");
        let second = found.iter().find(|f| f.root.as_deref() == Some("docs-repo")).unwrap();
        assert_eq!(second.path, "/other/docs-repo/guides/app.md");
    }

    #[test]
    fn chat_with_only_extra_folders_works() {
        let extra = Arc::new(index_files(Path::new("/other/shared"), vec!["api/schema.json".into()]));
        let found = default_entries(&[(extra, Some(("/other/shared".to_owned(), "shared".to_owned())))], FindKind::Folder, 5);
        assert_eq!(found, vec![Found { path: "/other/shared/api".to_owned(), folder: true, root: Some("shared".to_owned()) }]);
    }

    #[tokio::test]
    async fn empty_query_without_kind_returns_nothing() {
        let root = tempfile::tempdir().unwrap();
        std::fs::write(root.path().join("README.md"), "hi").unwrap();
        let paths = Paths::within(Vec::new());
        let found = find(&paths, Some(root.path()), &[], "", None, 8).await;
        assert!(found.is_empty());
    }

    /// Whoever asks while a folder is first listed gets that listing, as does one who asks right as it ends.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_first_listing_is_shared_and_never_waited_for_in_vain() {
        let paths = Arc::new(Paths::within(Vec::new()));
        for _ in 0..200 {
            let root = tempfile::tempdir().unwrap();
            std::fs::write(root.path().join("README.md"), "hi").unwrap();
            find(&paths, Some(root.path()), &[], "", None, 8).await;
            let asking: Vec<_> = (0..4)
                .map(|_| {
                    let (paths, root) = (paths.clone(), root.path().to_owned());
                    tokio::spawn(async move { find(&paths, Some(&root), &[], "read", Some(FindKind::File), 8).await })
                })
                .collect();
            for one in asking {
                let found = tokio::time::timeout(Duration::from_secs(10), one).await.expect("it waited in vain").unwrap();
                assert_eq!(names(&found), vec!["README.md"]);
            }
        }
    }

    #[test]
    fn bench_rank_50k_paths() {
        let mut entries = Vec::with_capacity(50_000);
        for i in 0..50_000 {
            let rel = format!("packages/mod-{}/src/components/feature-{}/ComposerView{}.tsx", i % 50, i % 200, i);
            entries.push(Entry::new(rel, false, 0));
        }
        let listing = Arc::new(Listing { entries, recent_files: Vec::new(), top_folders: Vec::new() });
        let start = Instant::now();
        let out = rank_listings(&[(listing, None)], "comp", Some(FindKind::File), 8);
        let elapsed = start.elapsed();
        assert_eq!(out.len(), 8);
        eprintln!("rank 50,000 paths for \"comp\": {:.2} ms", elapsed.as_secs_f64() * 1000.0);
    }
}
