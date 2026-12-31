//! Folder browsing and safe workspace-bounded file resolution and text reading for the in-app file viewer.

use std::collections::VecDeque;
use std::io::Read;
use std::path::{Path, PathBuf};

use super::Answer;
use crate::model::{Browse, BrowseEntry, FileView};
use crate::providers;

pub(super) const MAX_FILE_BYTES: usize = 512 * 1024;
const MAX_SEARCH_ENTRIES: usize = 5000;
const MAX_SEARCH_DEPTH: usize = 10;
const SKIP_DIRS: &[&str] = &[".git", "node_modules", "target", "dist", "build", ".next", ".venv", "__pycache__", "vendor"];

/// Lists a directory for the folder browser: folders first, by name, without hidden entries.
pub(super) fn browse(path: Option<&str>, files: bool) -> Answer<Browse> {
    let home = providers::home();
    let place = match path.map(str::trim).filter(|path| !path.is_empty()) {
        Some("~") => home,
        Some(path) => path.strip_prefix("~/").map(|rest| home.join(rest)).unwrap_or_else(|| PathBuf::from(path)),
        None => home,
    };
    if !place.is_absolute() {
        return Err("Write the whole path, from the top.".to_owned());
    }
    let listing = std::fs::read_dir(&place).map_err(|_| format!("{} cannot be opened.", place.display()))?;
    let mut entries: Vec<BrowseEntry> = listing
        .filter_map(|entry| {
            let entry = entry.ok()?;
            let name = entry.file_name().to_string_lossy().into_owned();
            // `metadata` follows a link, so a link to a folder is a folder.
            let folder = std::fs::metadata(entry.path()).ok()?.is_dir();
            (!name.starts_with('.') && (folder || files)).then(|| BrowseEntry { name, path: entry.path().display().to_string(), folder })
        })
        .collect();
    entries.sort_by_key(|entry| (!entry.folder, entry.name.to_lowercase()));
    Ok(Browse { path: place.display().to_string(), parent: place.parent().map(|p| p.display().to_string()), entries })
}

/// Strips trailing `:line`, `:line:col`, or `#L12-L20` references from a file mention while keeping Windows drive letters.
pub(super) fn strip_line_suffix(raw: &str) -> &str {
    let trimmed = raw.trim();
    let digits = |s: &str| !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit());
    if let Some((head, frag)) = trimmed.rsplit_once('#').filter(|(head, _)| !head.is_empty()) {
        if let Some(rest) = frag.strip_prefix(['L', 'l']) {
            let valid = rest.split_once('-').map_or_else(|| digits(rest), |(a, b)| digits(a) && digits(b.strip_prefix(['L', 'l']).unwrap_or(b)));
            if valid {
                return head;
            }
        }
    }
    let mut base = trimmed;
    for _ in 0..2 {
        match base.rsplit_once(':') {
            Some((head, tail)) if head.len() > 1 && digits(tail) => base = head,
            _ => break,
        }
    }
    base
}

fn join_normalized(root: &Path, rel: &str) -> PathBuf {
    rel.split(['/', '\\']).filter(|s| !s.is_empty() && *s != ".").fold(root.to_path_buf(), |mut out, seg| {
        out.push(seg);
        out
    })
}

/// Bounded breadth-first search inside `root` for a file matching a bare filename or relative path suffix.
fn find_in_workspace(root: &Path, normalized: &str) -> Option<PathBuf> {
    let target_name = normalized.rsplit('/').next().unwrap_or(normalized);
    let suffix = normalized.contains('/').then(|| format!("/{normalized}"));
    let suffix_lower = suffix.as_ref().map(|s| s.to_ascii_lowercase());
    let mut queue = VecDeque::from([(root.to_path_buf(), String::new(), 0usize)]);
    let mut visited = 0usize;
    let mut fallback = None;

    while let Some((dir, rel_dir, depth)) = queue.pop_front() {
        let Ok(listing) = std::fs::read_dir(&dir) else { continue };
        let mut entries: Vec<_> = listing.filter_map(Result::ok).map(|entry| (entry.file_name(), entry)).collect();
        entries.sort_by(|a, b| a.0.cmp(&b.0));
        for (raw_name, entry) in entries {
            visited += 1;
            if visited > MAX_SEARCH_ENTRIES {
                return fallback;
            }
            let Ok(file_type) = entry.file_type() else { continue };
            let name = raw_name.to_string_lossy();
            if file_type.is_dir() && depth < MAX_SEARCH_DEPTH && !SKIP_DIRS.contains(&name.as_ref()) {
                let rel = if rel_dir.is_empty() { name.into_owned() } else { format!("{rel_dir}/{name}") };
                queue.push_back((entry.path(), rel, depth + 1));
                continue;
            }
            if !file_type.is_file() || !name.eq_ignore_ascii_case(target_name) {
                continue;
            }
            let (exact, loose) = match (&suffix, &suffix_lower) {
                (None, _) => (name == target_name, true),
                (Some(suf), Some(suf_lower)) => {
                    let candidate = if rel_dir.is_empty() { format!("/{name}") } else { format!("/{rel_dir}/{name}") };
                    (candidate.ends_with(suf), candidate.to_ascii_lowercase().ends_with(suf_lower))
                }
                _ => (false, false),
            };
            if exact {
                return Some(entry.path());
            }
            if loose {
                fallback.get_or_insert_with(|| entry.path());
            }
        }
    }
    fallback
}

/// A file the file viewer may show: found inside a channel's folder.
pub(super) struct WorkspaceFile {
    pub(super) path: PathBuf,
    pub(super) given: String,
    pub(super) relative_path: String,
    pub(super) name: String,
    pub(super) size: u64,
}

impl WorkspaceFile {
    pub(super) fn empty(&self, binary: bool) -> FileView {
        FileView {
            path: self.path.display().to_string(),
            relative_path: self.relative_path.clone(),
            name: self.name.clone(),
            content: String::new(),
            lines: 0,
            truncated: false,
            binary,
            size: self.size,
            document: None,
        }
    }

    /// The file as text, capped, or marked binary.
    pub(super) fn text(&self) -> Answer<FileView> {
        let cleaned = &self.given;
        let mut handle = std::fs::File::open(&self.path).map_err(|_| format!("{cleaned} could not be opened."))?;
        let mut bytes = Vec::with_capacity((self.size as usize).min(MAX_FILE_BYTES + 1));
        handle.by_ref().take((MAX_FILE_BYTES + 1) as u64).read_to_end(&mut bytes).map_err(|_| format!("{cleaned} could not be read."))?;

        if bytes[..bytes.len().min(8192)].contains(&0) {
            return Ok(self.empty(true));
        }
        let truncated = bytes.len() > MAX_FILE_BYTES;
        if truncated {
            bytes.truncate(MAX_FILE_BYTES);
        }
        let mut content = String::from_utf8(bytes).unwrap_or_else(|err| String::from_utf8_lossy(err.as_bytes()).into_owned());
        if content.contains('\r') {
            content = content.replace("\r\n", "\n").replace('\r', "\n");
        }
        let lines = if content.is_empty() { 0 } else { content.bytes().filter(|&b| b == b'\n').count() + 1 };
        Ok(FileView { content, lines, truncated, ..self.empty(false) })
    }
}

/// Finds a workspace file for the in-app file viewer, rejecting paths outside `root`.
pub(super) fn find_file(root: &Path, reference: &str) -> Answer<WorkspaceFile> {
    let cleaned = strip_line_suffix(reference).trim();
    if cleaned.is_empty() || cleaned.contains('\0') {
        return Err("No file path was given.".to_owned());
    }
    let canonical_root = std::fs::canonicalize(root).map_err(|_| "That folder cannot be opened.".to_owned())?;
    let normalized = cleaned.replace('\\', "/");
    let stripped = normalized.trim_start_matches("./");

    let candidate = if Path::new(cleaned).is_absolute() {
        PathBuf::from(cleaned)
    } else {
        let direct = join_normalized(&canonical_root, stripped);
        if direct.exists() {
            direct
        } else {
            let root_name = canonical_root.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
            stripped
                .strip_prefix(&format!("{root_name}/"))
                .map(|rest| join_normalized(&canonical_root, rest))
                .filter(|path| path.exists())
                .or_else(|| (!stripped.split('/').any(|part| part == "..")).then(|| find_in_workspace(&canonical_root, stripped)).flatten())
                .unwrap_or(direct)
        }
    };

    let canonical_file = std::fs::canonicalize(&candidate).map_err(|_| format!("{cleaned} could not be found in this folder."))?;
    if !canonical_file.starts_with(&canonical_root) {
        return Err("That file is outside this folder.".to_owned());
    }
    let metadata = std::fs::metadata(&canonical_file).map_err(|_| format!("{cleaned} could not be read."))?;
    if metadata.is_dir() {
        return Err(format!("{cleaned} is a folder, not a file."));
    }

    let relative_path = canonical_file
        .strip_prefix(&canonical_root)
        .map(|rel| rel.components().map(|c| c.as_os_str().to_string_lossy()).collect::<Vec<_>>().join("/"))
        .unwrap_or_else(|_| cleaned.to_owned());
    let name = canonical_file.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_else(|| relative_path.clone());
    Ok(WorkspaceFile { path: canonical_file, given: cleaned.to_owned(), relative_path, name, size: metadata.len() })
}

#[cfg(test)]
pub(super) fn read_file(root: &Path, reference: &str) -> Answer<FileView> {
    find_file(root, reference)?.text()
}
