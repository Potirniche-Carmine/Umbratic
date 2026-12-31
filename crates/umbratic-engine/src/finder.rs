//! Finds the files and folders of a channel's folder (and any extra folders attached to it) by a few typed letters,
//! for `@` in the message box. A repository is listed by `git ls-files`; any other folder by a walk that leaves out
//! hidden and heavy folders. Listings are refreshed in the background and ranked without allocating per ASCII path.

use std::collections::{BTreeSet, HashMap, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard, OnceLock};
use std::time::{Duration, Instant, UNIX_EPOCH};

use tokio::process::Command;
use tokio::sync::watch;

use crate::model::Found;
use crate::providers::Paths;

const MOST_LISTED: usize = 50_000;
const MOST_OPENED: usize = 20_000;
const MOST_MTIMES: usize = 4_000;
const MOST_DEFAULT: usize = 100;
const FRESH: Duration = Duration::from_secs(10);
const KEPT: Duration = Duration::from_secs(15 * 60);
const HEAVY: &[&str] = &["node_modules", "target", "build", "dist"];
const NAME: i32 = 40;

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

struct Entry {
    rel: String,
    lower: String,
    name_start: usize,
    ascii: bool,
    depth: u16,
    folder: bool,
    modified: u64,
    chars_len: usize,
}

impl Entry {
    fn new(rel: String, folder: bool, modified: u64) -> Self {
        let ascii = rel.is_ascii();
        let lower = if ascii { rel.to_ascii_lowercase() } else { String::new() };
        let name_start = rel.rfind('/').map_or(0, |at| at + 1);
        let depth = rel.bytes().filter(|&b| b == b'/').count().min(u16::MAX as usize) as u16;
        let chars_len = if ascii { rel.len() } else { rel.chars().count() };
        Self { rel, lower, name_start, ascii, depth, folder, modified, chars_len }
    }

    fn to_found(&self, prefix: Option<(&str, &str)>) -> Found {
        match prefix {
            None => Found { path: self.rel.clone(), folder: self.folder, root: None },
            Some((abs, label)) => {
                let sep = if abs.ends_with(['/', '\\']) { "" } else { "/" };
                Found { path: format!("{abs}{sep}{}", self.rel), folder: self.folder, root: Some(label.to_owned()) }
            }
        }
    }
}

#[derive(Default)]
struct Listing {
    entries: Vec<Entry>,
    recent_files: Vec<usize>,
    top_folders: Vec<usize>,
}

#[derive(Default)]
struct Cache {
    kept: HashMap<PathBuf, (Instant, Arc<Listing>)>,
    listing: HashMap<PathBuf, watch::Receiver<()>>,
}

fn lock_cache() -> MutexGuard<'static, Cache> {
    static CACHE: OnceLock<Mutex<Cache>> = OnceLock::new();
    CACHE.get_or_init(Default::default).lock().unwrap_or_else(std::sync::PoisonError::into_inner)
}

pub async fn find(paths: &Paths, (folder, extra_folders): (Option<&Path>, &[PathBuf]), query: &str, kind: Option<FindKind>, most: usize) -> Vec<Found> {
    let query = query.trim();
    let mut roots: Vec<(PathBuf, Option<(String, String)>)> = Vec::with_capacity(1 + extra_folders.len());
    if let Some(primary) = folder {
        roots.push((primary.to_path_buf(), None));
    }
    for extra in extra_folders {
        if folder.is_some_and(|p| p == extra.as_path()) {
            continue;
        }
        let abs = extra.to_string_lossy().into_owned();
        let label = extra.file_name().map(|n| n.to_string_lossy().into_owned()).filter(|n| !n.is_empty()).unwrap_or_else(|| abs.clone());
        roots.push((extra.clone(), Some((abs, label))));
    }
    if roots.is_empty() || most == 0 {
        return Vec::new();
    }
    if query.is_empty() && kind.is_none() {
        for (root, _) in roots {
            look(paths, &root);
        }
        return Vec::new();
    }

    let mut listings = Vec::with_capacity(roots.len());
    for (root, prefix) in roots {
        listings.push((get_listing(paths, &root).await, prefix));
    }

    let total: usize = listings.iter().map(|(l, _)| l.entries.len()).sum();
    let run = move |query: &str| {
        if query.is_empty() {
            kind.map_or_else(Vec::new, |k| default_entries(&listings, k, most))
        } else {
            rank_listings(&listings, query, kind, most)
        }
    };
    if total <= 5_000 {
        return run(query);
    }
    let query = query.to_owned();
    tokio::task::spawn_blocking(move || run(&query)).await.unwrap_or_default()
}

fn look(paths: &Paths, folder: &Path) -> (Option<Arc<Listing>>, Option<watch::Receiver<()>>) {
    let mut cache = lock_cache();
    let kept = cache.kept.get(folder).map(|(at, l)| (at.elapsed() < FRESH, l.clone()));
    if let Some((true, listing)) = kept {
        return (Some(listing), None);
    }
    let kept = kept.map(|(_, l)| l);
    if let Some(running) = cache.listing.get(folder).filter(|r| r.has_changed().is_ok()) {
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
        cache.kept.retain(|_, (at, _)| at.elapsed() < KEPT);
        cache.listing.remove(&folder);
        cache.kept.insert(folder, (Instant::now(), listing));
        drop(cache);
        drop(running);
    });
    (kept, Some(wait))
}

async fn get_listing(paths: &Paths, folder: &Path) -> Arc<Listing> {
    let (kept, running) = look(paths, folder);
    if let Some(listing) = kept {
        return listing;
    }
    if let Some(mut running) = running {
        while running.changed().await.is_ok() {}
    }
    lock_cache().kept.get(folder).map(|(_, l)| l.clone()).unwrap_or_else(|| Arc::new(Listing::default()))
}

fn git_lister(paths: &Paths, folder: &Path) -> Option<Command> {
    let mut cmd = paths.command(&paths.find("git")?);
    cmd.args(["ls-files", "--cached", "--others", "--exclude-standard", "-z"]).current_dir(folder).env("GIT_TERMINAL_PROMPT", "0");
    Some(cmd)
}

async fn build_listing(git: Option<Command>, folder: &Path) -> Arc<Listing> {
    let git_files = match git {
        Some(mut cmd) => match tokio::time::timeout(Duration::from_secs(10), cmd.output()).await {
            Ok(Ok(out)) if out.status.success() => {
                Some(String::from_utf8_lossy(&out.stdout).split('\0').filter(|p| !p.is_empty()).take(MOST_LISTED).map(str::to_owned).collect::<Vec<_>>())
            }
            _ => None,
        },
        None => None,
    };
    let root = folder.to_owned();
    let files = match git_files {
        Some(files) => files,
        None => {
            let r = root.clone();
            tokio::task::spawn_blocking(move || walk(&r)).await.unwrap_or_default()
        }
    };
    tokio::task::spawn_blocking(move || Arc::new(index_files(&root, files))).await.unwrap_or_else(|_| Arc::new(Listing::default()))
}

fn walk(root: &Path) -> Vec<String> {
    let (mut files, mut waiting, mut opened) = (Vec::new(), VecDeque::from([String::new()]), 0usize);
    while let Some(dir) = waiting.pop_front() {
        opened += 1;
        if opened > MOST_OPENED {
            break;
        }
        let Ok(read) = std::fs::read_dir(root.join(&dir)) else { continue };
        let mut entries: Vec<_> = read.flatten().collect();
        entries.sort_by_key(std::fs::DirEntry::file_name);
        for entry in entries {
            let (Some(name), Ok(kind)) = (entry.file_name().to_str().map(str::to_owned), entry.file_type()) else { continue };
            let path = if dir.is_empty() { name.clone() } else { format!("{dir}/{name}") };
            if kind.is_dir() && !name.starts_with('.') && !HEAVY.contains(&name.as_str()) {
                waiting.push_back(path);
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
            std::fs::metadata(root.join(&rel)).ok().and_then(|m| m.modified().ok()).and_then(|t| t.duration_since(UNIX_EPOCH).ok()).map_or(0, |d| d.as_secs())
        } else {
            0
        };
        entries.push(Entry::new(rel, false, modified));
    }
    let file_count = entries.len();
    entries.extend(folders.into_iter().map(|rel| Entry::new(rel, true, 0)));

    let mut recent_files: Vec<usize> = (0..file_count).collect();
    recent_files.sort_by(|&a, &b| entries[b].modified.cmp(&entries[a].modified).then(entries[a].depth.cmp(&entries[b].depth)).then(a.cmp(&b)));
    recent_files.truncate(MOST_DEFAULT);

    let mut top_folders: Vec<usize> = (file_count..entries.len()).collect();
    top_folders.sort_by(|&a, &b| entries[a].depth.cmp(&entries[b].depth).then_with(|| entries[a].rel.cmp(&entries[b].rel)));
    top_folders.truncate(MOST_DEFAULT);
    Listing { entries, recent_files, top_folders }
}

type RootListing = (Arc<Listing>, Option<(String, String)>);

fn default_entries(listings: &[RootListing], kind: FindKind, most: usize) -> Vec<Found> {
    let to_found = |root_idx: usize, idx: usize| {
        let (listing, prefix) = &listings[root_idx];
        listing.entries[idx].to_found(prefix.as_ref().map(|(a, b)| (a.as_str(), b.as_str())))
    };
    match kind {
        FindKind::File => {
            let mut items: Vec<_> = listings
                .iter()
                .enumerate()
                .flat_map(|(r, (l, _))| l.recent_files.iter().map(move |&i| (l.entries[i].modified, l.entries[i].depth, r, i)))
                .collect();
            items.sort_by(|a, b| b.0.cmp(&a.0).then(a.1.cmp(&b.1)).then(a.2.cmp(&b.2)).then(a.3.cmp(&b.3)));
            items.into_iter().take(most).map(|(_, _, r, i)| to_found(r, i)).collect()
        }
        FindKind::Folder => {
            let mut items: Vec<_> = listings
                .iter()
                .enumerate()
                .flat_map(|(r, (l, _))| l.top_folders.iter().map(move |&i| (l.entries[i].depth, l.entries[i].rel.as_str(), r, i)))
                .collect();
            items.sort_by(|a, b| a.0.cmp(&b.0).then(a.1.cmp(b.1)).then(a.2.cmp(&b.2)).then(a.3.cmp(&b.3)));
            items.into_iter().take(most).map(|(_, _, r, i)| to_found(r, i)).collect()
        }
    }
}

fn rank_listings(listings: &[RootListing], query: &str, kind: Option<FindKind>, most: usize) -> Vec<Found> {
    let query_lower = query.to_lowercase();
    let query_ascii = query_lower.is_ascii();
    let query_bytes = query_lower.as_bytes();
    let query_chars: Vec<char> = if query_ascii { Vec::new() } else { query_lower.chars().collect() };
    let whole = query_lower.contains('/');

    let mut scored: Vec<(i32, usize, usize, usize)> = Vec::new();
    for (root_idx, (listing, _)) in listings.iter().enumerate() {
        for (idx, entry) in listing.entries.iter().enumerate() {
            if kind.is_some_and(|k| !k.matches(entry.folder)) {
                continue;
            }
            let best = if query_ascii && entry.ascii {
                let named = (!whole)
                    .then(|| {
                        score_seq(query_bytes, &entry.rel.as_bytes()[entry.name_start..], &entry.lower.as_bytes()[entry.name_start..], starts_word_ascii)
                            .map(|s| s + NAME)
                    })
                    .flatten();
                let by_path = score_seq(query_bytes, entry.rel.as_bytes(), entry.lower.as_bytes(), starts_word_ascii);
                named.into_iter().chain(by_path).max()
            } else {
                let q: Vec<char> = if query_ascii { query_lower.chars().collect() } else { query_chars.clone() };
                let named = (!whole).then(|| score(&q, &entry.rel[entry.name_start..]).map(|s| s + NAME)).flatten();
                named.into_iter().chain(score(&q, &entry.rel)).max()
            };
            if let Some(score) = best {
                scored.push((score, entry.chars_len, root_idx, idx));
            }
        }
    }

    let order = |a: &(i32, usize, usize, usize), b: &(i32, usize, usize, usize)| b.0.cmp(&a.0).then(a.1.cmp(&b.1)).then(a.2.cmp(&b.2)).then(a.3.cmp(&b.3));
    if most > 0 && scored.len() > most {
        scored.select_nth_unstable_by(most - 1, order);
        scored.truncate(most);
    }
    scored.sort_unstable_by(order);
    scored
        .into_iter()
        .take(most)
        .map(|(_, _, r, i)| {
            let (listing, prefix) = &listings[r];
            listing.entries[i].to_found(prefix.as_ref().map(|(a, b)| (a.as_str(), b.as_str())))
        })
        .collect()
}

/// Unified subsequence scorer used for both zero-allocation ASCII `&[u8]` and general Unicode `&[char]`.
fn score_seq<T: Copy + Eq>(query: &[T], original: &[T], lower: &[T], starts_word: impl Fn(T, T) -> bool) -> Option<i32> {
    if query.is_empty() || query.len() > lower.len() {
        return None;
    }
    let (first, limit, mut best, mut start) = (query[0], lower.len() - query.len(), None::<i32>, 0);
    while start <= limit {
        let Some(off) = lower[start..=limit].iter().position(|&c| c == first) else { break };
        start += off;
        let (mut total, mut last, mut next) = (-(start.min(5) as i32), None::<usize>, 0);
        for (at, &letter) in lower.iter().enumerate().skip(start) {
            if next == query.len() {
                break;
            }
            if letter != query[next] {
                continue;
            }
            total += 2;
            if at == 0 {
                total += 20;
            } else if starts_word(original[at - 1], original[at]) {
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

fn starts_word_ascii(before: u8, curr: u8) -> bool {
    matches!(before, b' ' | b'/' | b'\\' | b'_' | b'-' | b'.' | b':' | b'@' | b'#') || (before.is_ascii_lowercase() && curr.is_ascii_uppercase())
}

fn starts_word_char(before: char, curr: char) -> bool {
    matches!(before, ' ' | '/' | '\\' | '_' | '-' | '.' | ':' | '@' | '#') || (before.is_lowercase() && curr.is_uppercase())
}

pub fn rank(listing: &[Found], query: &str, most: usize) -> Vec<Found> {
    let entries: Vec<Entry> = listing.iter().map(|f| Entry::new(f.path.clone(), f.folder, 0)).collect();
    rank_listings(&[(Arc::new(Listing { entries, ..Listing::default() }), None)], query, None, most)
}

pub fn score(query: &[char], text: &str) -> Option<i32> {
    let original: Vec<char> = text.chars().collect();
    let lower: Vec<char> = text.to_lowercase().chars().collect();
    let lower = if lower.len() == original.len() { lower } else { original.iter().map(char::to_ascii_lowercase).collect() };
    score_seq(query, &original, &lower, starts_word_char)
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
        found.iter().map(|f| if f.folder { format!("{}/", f.path) } else { f.path.clone() }).collect()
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
        assert_eq!(names(&default_entries(&[(listing.clone(), None)], FindKind::Folder, 3)), vec!["a/", "docs/", "src/"]);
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
        assert_eq!(found.iter().find(|f| f.root.is_none()).unwrap().path, "src/app.rs");
        assert_eq!(found.iter().find(|f| f.root.as_deref() == Some("docs-repo")).unwrap().path, "/other/docs-repo/guides/app.md");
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
        assert!(find(&paths, (Some(root.path()), &[]), "", None, 8).await.is_empty());
    }

    fn spawn_find(paths: Arc<Paths>, root: PathBuf) -> tokio::task::JoinHandle<Vec<Found>> {
        tokio::spawn(async move { find(&paths, (Some(&root), &[]), "read", Some(FindKind::File), 8).await })
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn a_first_listing_is_shared_and_never_waited_for_in_vain() {
        let paths = Arc::new(Paths::within(Vec::new()));
        for _ in 0..200 {
            let root = tempfile::tempdir().unwrap();
            std::fs::write(root.path().join("README.md"), "hi").unwrap();
            find(&paths, (Some(root.path()), &[]), "", None, 8).await;
            let asking: Vec<_> = (0..4).map(|_| spawn_find(paths.clone(), root.path().to_owned())).collect();
            for one in asking {
                let found = tokio::time::timeout(Duration::from_secs(10), one).await.expect("it waited in vain").unwrap();
                assert_eq!(names(&found), vec!["README.md"]);
            }
        }
    }

    #[test]
    fn bench_rank_50k_paths() {
        let entries =
            (0..50_000).map(|i| Entry::new(format!("packages/mod-{}/src/components/feature-{}/ComposerView{}.tsx", i % 50, i % 200, i), false, 0)).collect();
        let listing = Arc::new(Listing { entries, ..Listing::default() });
        let out = rank_listings(&[(listing, None)], "comp", Some(FindKind::File), 8);
        assert_eq!(out.len(), 8);
    }
}
