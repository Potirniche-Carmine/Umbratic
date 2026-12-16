//! Finds the files and folders of a channel's folder by a few typed letters, for `@` in the message box. A repository
//! is listed by `git ls-files`, so what it ignores stays out; any other folder by a walk that leaves out hidden and
//! heavy folders. A listing is kept a few seconds, so typing on does not list the folder again.

use std::collections::{BTreeSet, HashMap, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard, OnceLock};
use std::time::{Duration, Instant};

use crate::model::Found;
use crate::providers::Paths;

/// The most files a listing holds: in a bigger folder only these are found.
const MOST_LISTED: usize = 50_000;
/// The most folders a walk opens.
const MOST_OPENED: usize = 20_000;
/// How long a listing is used before the folder is listed again.
const FRESH: Duration = Duration::from_secs(5);
/// Folders a walk leaves out besides hidden ones: what tools build and download, never what the person writes.
const HEAVY: &[&str] = &["node_modules", "target", "build", "dist"];
/// What a match in the file's own name is worth over one in its path.
const NAME: i32 = 40;

type Listing = Arc<Vec<Found>>;

fn kept() -> MutexGuard<'static, HashMap<PathBuf, (Instant, Listing)>> {
    static KEPT: OnceLock<Mutex<HashMap<PathBuf, (Instant, Listing)>>> = OnceLock::new();
    KEPT.get_or_init(Default::default).lock().unwrap_or_else(|poisoned| poisoned.into_inner())
}

/// The files and folders in `folder` that `query` names best, at most `most`, best first.
pub async fn find(paths: &Paths, folder: &Path, query: &str, most: usize) -> Vec<Found> {
    let query = query.trim();
    if query.is_empty() || most == 0 {
        return Vec::new();
    }
    rank(&listing(paths, folder).await, query, most)
}

/// What is in `folder`: its files, then the folders they are in, each by its path from `folder` with `/` between.
async fn listing(paths: &Paths, folder: &Path) -> Listing {
    if let Some((at, listing)) = kept().get(folder) {
        if at.elapsed() < FRESH {
            return listing.clone();
        }
    }
    let listed = paths.git_with_timeout(folder, &["ls-files", "--cached", "--others", "--exclude-standard", "-z"], Duration::from_secs(10)).await;
    let files = match listed {
        Ok(out) if out.success => out.stdout.split('\0').filter(|path| !path.is_empty()).take(MOST_LISTED).map(str::to_owned).collect(),
        _ => {
            let root = folder.to_owned();
            tokio::task::spawn_blocking(move || walk(&root)).await.unwrap_or_default()
        }
    };
    let listing = Arc::new(with_folders(files));
    let mut kept = kept();
    kept.retain(|_, (at, _)| at.elapsed() < FRESH);
    kept.insert(folder.to_owned(), (Instant::now(), listing.clone()));
    listing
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

/// The files, then every folder one of them is in.
fn with_folders(files: Vec<String>) -> Vec<Found> {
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
    let mut out: Vec<Found> = files.into_iter().map(|path| Found { path, folder: false }).collect();
    out.extend(folders.into_iter().map(|path| Found { path, folder: true }));
    out
}

/// The entries `query` matches, best first: a match in the name beats one in the path, and of two as good the shorter
/// path comes first, then the one listed first. A query with a `/` in it is matched against the whole path.
pub fn rank(listing: &[Found], query: &str, most: usize) -> Vec<Found> {
    let query: Vec<char> = query.to_lowercase().chars().collect();
    let whole = query.contains(&'/');
    let mut scored: Vec<(i32, usize, usize)> = listing
        .iter()
        .enumerate()
        .filter_map(|(index, found)| {
            let path = found.path.as_str();
            let name = path.rsplit('/').next().unwrap_or(path);
            let named = if whole { None } else { score(&query, name).map(|score| score + NAME) };
            let best = named.into_iter().chain(score(&query, path)).max()?;
            Some((best, path.chars().count(), index))
        })
        .collect();
    scored.sort_by(|a, b| b.0.cmp(&a.0).then(a.1.cmp(&b.1)).then(a.2.cmp(&b.2)));
    scored.into_iter().take(most).map(|(_, _, index)| listing[index].clone()).collect()
}

/// How well `query` (lowercase) matches `text` as letters in order, or None when it does not: each letter counts, more
/// at the start of a word and after the one before it, less after a gap. The same as `score` in
/// `packages/app/src/lookup.ts`.
pub fn score(query: &[char], text: &str) -> Option<i32> {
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
        with_folders(paths.iter().map(|path| (*path).to_owned()).collect())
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
}
