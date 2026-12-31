//! Engine-owned git worktree isolation per channel and per agent seat.
//!
//! All worktrees live strictly under `<data_dir>/worktrees/<channel_id>/` (`team/` for the lead and the
//! reviewer, and `worker-N/` for parallel workers).
//! Umbratic never writes its own files into the user's project folder, and executes every `git` command through
//! `Paths::git` in `providers.rs`.

use std::collections::hash_map::DefaultHasher;
use std::collections::VecDeque;
use std::hash::{Hash, Hasher};
use std::path::{Path, PathBuf};
use std::time::{Duration, UNIX_EPOCH};

use crate::model::{Access, GitState, Landing, LandingStatus};
use crate::providers::{GitOutput, Paths};
use crate::store::{SeatState, Store};

pub const TEAM_SEAT: &str = "team";
pub const MAX_COPY_IGNORED_BYTES: u64 = 256 * 1024;
const MAX_DIFF_CHARS: usize = 24_000;
const MAX_FS_ENTRIES: usize = 5_000;
const MAX_FS_DEPTH: usize = 10;

/// Dependency caches and build directories preserved across `git clean -fd` inside persistent worker seats.
const PRESERVED_CACHES: &[&str] = &[
    "node_modules",
    "target",
    ".venv",
    "venv",
    ".next",
    ".nuxt",
    "dist",
    "build",
    ".turbo",
    ".cache",
    "Pods",
    "vendor",
    "__pycache__",
    ".gradle",
];

const WALK_SKIP_DIRS: &[&str] = &[
    ".git",
    "node_modules",
    "target",
    "dist",
    "build",
    ".next",
    ".venv",
    "__pycache__",
    "vendor",
];

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RepoInfo {
    pub root: PathBuf,
    pub rel_prefix: PathBuf,
    pub base_branch: String,
    pub base_commit: String,
    pub detached: bool,
    pub remote_label: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ActiveWorktree {
    pub repo_root: PathBuf,
    pub rel_prefix: PathBuf,
    pub team_dir: PathBuf,
    pub branch: String,
    pub base_branch: String,
    pub base_commit: String,
    pub run_base_commit: String,
}

impl ActiveWorktree {
    pub fn team_cwd(&self) -> PathBuf {
        self.seat_cwd(&self.team_dir)
    }

    pub fn seat_cwd(&self, seat_dir: &Path) -> PathBuf {
        if self.rel_prefix.as_os_str().is_empty() {
            seat_dir.to_path_buf()
        } else {
            seat_dir.join(&self.rel_prefix)
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SeatSnapshot {
    pub head: String,
    pub committed: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum MergeOutcome {
    NoChanges,
    Merged { head: String },
    Conflict { files: Vec<String> },
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DiffReport {
    pub stat: String,
    pub diff: String,
    pub files_changed: usize,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum FolderBaseline {
    Git {
        head: Option<String>,
        fingerprint: u64,
    },
    Fs(Vec<(String, u64, u128)>),
}

pub fn channel_root(data_dir: &Path, channel_id: &str) -> PathBuf {
    data_dir.join("worktrees").join(channel_id)
}

pub fn seat_dir(data_dir: &Path, channel_id: &str, seat: &str) -> PathBuf {
    channel_root(data_dir, channel_id).join(seat)
}

pub fn team_dir(data_dir: &Path, channel_id: &str) -> PathBuf {
    seat_dir(data_dir, channel_id, TEAM_SEAT)
}

/// Removes a workspace folder of Umbratic's own, and nothing that is not one.
fn remove_workspace(data_dir: &Path, path: &Path) {
    crate::store::remove_own_folder(&data_dir.join("worktrees"), path);
}

/// Has git forget the workspaces of Umbratic's whose folders are gone, so the same place and branch can be used anew.
/// `git worktree prune` is not used for it: that forgets every worktree whose folder is away, also one of the person's
/// own on a drive that is not plugged in.
async fn forget_missing_workspaces(paths: &Paths, repo_root: &Path, data_dir: &Path) {
    let Ok(listed) = paths.git(repo_root, &["worktree", "list", "--porcelain"]).await else { return };
    // Git lists a worktree by the path its folder really has, which is not always the one it was made by: on Windows,
    // `C:\Users\runneradmin` for `C:\Users\RUNNER~1`, and never with the `\\?\` that `canonicalize` puts before it.
    let real = std::fs::canonicalize(data_dir).map(without_verbatim_prefix).unwrap_or_else(|_| data_dir.to_owned());
    let own = [data_dir.join("worktrees"), real.join("worktrees")];
    for path in listed.stdout.lines().filter_map(|line| line.strip_prefix("worktree ")).map(Path::new) {
        if own.iter().any(|root| crate::store::is_inside(root, path)) && !path.exists() {
            let _ = paths.git(repo_root, &["worktree", "remove", "--force", &path.to_string_lossy()]).await;
        }
    }
}

/// `C:\…` for the `\\?\C:\…` that `std::fs::canonicalize` gives on Windows; any other path as it is.
fn without_verbatim_prefix(path: PathBuf) -> PathBuf {
    match path.to_str().and_then(|text| text.strip_prefix(r"\\?\")) {
        Some(rest) if !rest.starts_with(r"UNC\") => PathBuf::from(rest),
        _ => path,
    }
}

pub fn seat_ref(channel_id: &str, handle: &str) -> String {
    format!("refs/umbratic/{channel_id}/{handle}")
}

/// Converts a channel name into a safe branch slug capped at 40 ASCII characters.
pub fn branch_slug(name: &str) -> String {
    let mut slug = String::new();
    let mut prev_dash = true;
    for ch in name.chars() {
        if ch.is_ascii_alphanumeric() {
            slug.push(ch.to_ascii_lowercase());
            prev_dash = false;
        } else if !prev_dash {
            slug.push('-');
            prev_dash = true;
        }
    }
    while slug.ends_with('-') {
        slug.pop();
    }
    if slug.len() > 40 {
        slug.truncate(40);
        while slug.ends_with('-') {
            slug.pop();
        }
    }
    if slug.is_empty() {
        "work".to_owned()
    } else {
        slug
    }
}

/// Maps a git remote URL to a plain-language host label (`GitHub`, `GitLab`, `Bitbucket`, `online`, or `None`).
pub fn parse_remote_label(url: &str) -> Option<String> {
    let trimmed = url.trim();
    if trimmed.is_empty() {
        return None;
    }
    let host = if let Some((_, after_scheme)) = trimmed.split_once("://") {
        let authority = after_scheme.split(['/', '?', '#']).next().unwrap_or("");
        let without_user = authority.rsplit_once('@').map_or(authority, |(_, right)| right);
        without_user.split(':').next().unwrap_or("")
    } else if !trimmed.starts_with(['/', '.', '\\']) && !looks_like_windows_drive(trimmed) {
        if let Some((left, _)) = trimmed.split_once(':') {
            left.rsplit_once('@').map_or(left, |(_, right)| right)
        } else {
            ""
        }
    } else {
        ""
    };
    let host_lower = host.to_ascii_lowercase();
    if host_lower == "github.com" || host_lower.ends_with(".github.com") {
        Some("GitHub".to_owned())
    } else if host_lower == "gitlab.com" || host_lower.ends_with(".gitlab.com") {
        Some("GitLab".to_owned())
    } else if host_lower == "bitbucket.org" || host_lower.ends_with(".bitbucket.org") {
        Some("Bitbucket".to_owned())
    } else {
        Some("online".to_owned())
    }
}

/// A remote's host, lowercased, and the path on it without `.git`: `("github.com", "owner/repo")`. The host is empty for
/// a remote that is a folder on this computer.
fn remote_parts(url: &str) -> Option<(String, String)> {
    let trimmed = url.trim();
    if trimmed.is_empty() {
        return None;
    }
    let (host, path) = if let Some((scheme, after_scheme)) = trimmed.split_once("://") {
        let (authority, path) = after_scheme.split_once('/').unwrap_or((after_scheme, ""));
        let without_user = authority.rsplit_once('@').map_or(authority, |(_, right)| right);
        let host = if scheme.eq_ignore_ascii_case("file") { "" } else { without_user.split(':').next().unwrap_or("") };
        (host, path)
    } else if !trimmed.starts_with(['/', '.', '\\']) && !looks_like_windows_drive(trimmed) && trimmed.contains(':') {
        let (left, path) = trimmed.split_once(':').unwrap_or((trimmed, ""));
        (left.rsplit_once('@').map_or(left, |(_, right)| right), path)
    } else {
        ("", trimmed)
    };
    let path = path.split(['?', '#']).next().unwrap_or("").trim_matches(['/', '\\']);
    let path = path.strip_suffix(".git").unwrap_or(path).trim_end_matches(['/', '\\']);
    if host.is_empty() && path.is_empty() {
        return None;
    }
    Some((host.to_ascii_lowercase(), path.to_owned()))
}

/// Where a remote is, as a person reads it: `github.com/owner/repo`, or the name of the folder a remote on this
/// computer is in.
pub fn remote_place(url: &str) -> Option<String> {
    let (host, path) = remote_parts(url)?;
    if host.is_empty() {
        return path.rsplit(['/', '\\']).next().filter(|name| !name.is_empty()).map(str::to_owned);
    }
    Some(if path.is_empty() { host } else { format!("{host}/{path}") })
}

/// GitHub's page for opening a pull request from `branch` into `base`, for a remote on GitHub; None for any other.
pub fn compare_url(url: &str, base: &str, branch: &str) -> Option<String> {
    if parse_remote_label(url).as_deref() != Some("GitHub") {
        return None;
    }
    let (_, path) = remote_parts(url)?;
    if path.split('/').filter(|part| !part.is_empty()).count() != 2 {
        return None;
    }
    Some(format!("https://github.com/{path}/compare/{base}...{branch}?expand=1"))
}

fn looks_like_windows_drive(text: &str) -> bool {
    let bytes = text.as_bytes();
    bytes.len() >= 2 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':'
}

fn git_err(context: &str, out: &GitOutput) -> String {
    let msg = out.stderr.trim();
    if msg.is_empty() {
        let stdout = out.stdout.trim();
        if stdout.is_empty() {
            format!("{context}.")
        } else {
            format!("{context}: {stdout}")
        }
    } else {
        format!("{context}: {msg}")
    }
}

fn relative_prefix(root: &Path, folder: &Path) -> PathBuf {
    let Ok(canon_root) = std::fs::canonicalize(root) else { return PathBuf::new() };
    let Ok(canon_folder) = std::fs::canonicalize(folder) else { return PathBuf::new() };
    canon_folder.strip_prefix(&canon_root).map(Path::to_path_buf).unwrap_or_default()
}

async fn rev_parse(paths: &Paths, dir: &Path, rev: &str) -> Result<String, String> {
    let out = paths.git(dir, &["rev-parse", "--verify", rev]).await?;
    if !out.success {
        return Err(git_err(&format!("Could not resolve git revision `{rev}`"), &out));
    }
    Ok(out.stdout.trim().to_owned())
}

async fn ref_exists(paths: &Paths, dir: &Path, full_ref: &str) -> Result<bool, String> {
    let out = paths.git(dir, &["show-ref", "--verify", "--quiet", full_ref]).await?;
    Ok(out.success)
}

async fn is_git_worktree(paths: &Paths, dir: &Path) -> bool {
    if !dir.is_dir() {
        return false;
    }
    paths
        .git(dir, &["rev-parse", "--is-inside-work-tree"])
        .await
        .is_ok_and(|out| out.success && out.stdout.trim() == "true")
}

async fn commit_prefix(paths: &Paths, dir: &Path) -> Vec<String> {
    let mut prefix = vec!["-c".to_owned(), "commit.gpgsign=false".to_owned()];
    let has_name = paths
        .git(dir, &["config", "--get", "user.name"])
        .await
        .is_ok_and(|out| out.success && !out.stdout.trim().is_empty());
    if !has_name {
        prefix.push("-c".to_owned());
        prefix.push("user.name=Umbratic".to_owned());
    }
    let has_email = paths
        .git(dir, &["config", "--get", "user.email"])
        .await
        .is_ok_and(|out| out.success && !out.stdout.trim().is_empty());
    if !has_email {
        prefix.push("-c".to_owned());
        prefix.push("user.email=umbratic@local".to_owned());
    }
    prefix
}

async fn git_prefixed(paths: &Paths, dir: &Path, prefix: &[String], rest: &[&str]) -> Result<GitOutput, String> {
    let mut args: Vec<&str> = Vec::with_capacity(prefix.len() + rest.len());
    args.extend(prefix.iter().map(String::as_str));
    args.extend_from_slice(rest);
    paths.git(dir, &args).await
}

/// Inspects `folder` as a git repository. Returns `Ok(None)` for non-git folders or empty 0-commit repos.
pub async fn inspect_repo(paths: &Paths, folder: &Path) -> Result<Option<RepoInfo>, String> {
    if !folder.is_dir() {
        return Ok(None);
    }
    let top = paths.git(folder, &["rev-parse", "--show-toplevel"]).await?;
    if !top.success {
        return Ok(None);
    }
    let root = PathBuf::from(top.stdout.trim());
    if !root.is_dir() {
        return Ok(None);
    }
    let head_out = paths.git(&root, &["rev-parse", "--verify", "HEAD"]).await?;
    if !head_out.success {
        return Ok(None);
    }
    let base_commit = head_out.stdout.trim().to_owned();
    let rel_prefix = relative_prefix(&root, folder);

    let sym = paths.git(&root, &["symbolic-ref", "--quiet", "--short", "HEAD"]).await?;
    let (base_branch, detached) = if sym.success && !sym.stdout.trim().is_empty() {
        (sym.stdout.trim().to_owned(), false)
    } else {
        (base_commit[..12.min(base_commit.len())].to_owned(), true)
    };

    let remote_name = detect_remote_name(paths, &root, (!detached).then_some(base_branch.as_str())).await?;
    let remote_label = match remote_name {
        Some(remote) => {
            let url_out = paths.git(&root, &["remote", "get-url", &remote]).await?;
            if url_out.success {
                parse_remote_label(&url_out.stdout)
            } else {
                None
            }
        }
        None => None,
    };

    Ok(Some(RepoInfo {
        root,
        rel_prefix,
        base_branch,
        base_commit,
        detached,
        remote_label,
    }))
}

/// What a chat's working folder `dir` says of its branch, for the buttons over the message box: a few quick local git
/// commands, never the network. `landing_base` is the branch a chat in a worktree of its own lands on; without it the
/// base is the repository's default branch. None outside a repository, on no branch, before a first commit, or on any
/// error.
pub async fn git_state(paths: &Paths, dir: &Path, landing_base: Option<String>) -> Option<GitState> {
    const QUICK: Duration = Duration::from_secs(5);
    async fn quick(paths: &Paths, dir: &Path, args: &[&str]) -> Option<String> {
        let out = paths.git_with_timeout(dir, args, QUICK).await.ok()?;
        out.success.then(|| out.stdout.trim().to_owned())
    }
    async fn count(paths: &Paths, dir: &Path, args: &[&str]) -> u32 {
        quick(paths, dir, args).await.and_then(|text| text.parse().ok()).unwrap_or(0)
    }
    if !dir.is_dir() {
        return None;
    }
    let branch = quick(paths, dir, &["symbolic-ref", "--quiet", "--short", "HEAD"]).await.filter(|branch| !branch.is_empty())?;
    quick(paths, dir, &["rev-parse", "--verify", "--quiet", "HEAD"]).await?;
    // Checkouts that Claude Code's agents keep inside the folder are theirs, not changes of the person's to commit.
    let dirty = !quick(paths, dir, &["status", "--porcelain", "--", ":/", ":(exclude,top).claude/worktrees"]).await?.is_empty();
    let remote_name = detect_remote_name(paths, dir, Some(&branch)).await.ok()?;
    let ahead = if remote_name.is_some() { count(paths, dir, &["rev-list", "--count", "HEAD", "--not", "--remotes"]).await } else { 0 };
    let base = match landing_base {
        Some(base) => Some(base),
        None => default_branch(paths, dir, remote_name.as_deref()).await,
    }
    .filter(|base| *base != branch);
    let unmerged = match &base {
        Some(base) => count(paths, dir, &["rev-list", "--count", &format!("refs/heads/{base}..HEAD")]).await,
        None => 0,
    };
    Some(GitState { branch, base, dirty, ahead, unmerged, remote: remote_name.is_some() })
}

/// The repository's default branch, from what is kept locally: the branch the remote's HEAD names, as the last clone
/// or fetch recorded it, else `main`, else `master`, when the repository has that branch.
async fn default_branch(paths: &Paths, dir: &Path, remote: Option<&str>) -> Option<String> {
    let mut named = Vec::with_capacity(3);
    if let Some(remote) = remote {
        let head = format!("refs/remotes/{remote}/HEAD");
        if let Ok(out) = paths.git_with_timeout(dir, &["symbolic-ref", "--quiet", "--short", &head], Duration::from_secs(5)).await {
            let prefix = format!("{remote}/");
            if let Some(branch) = out.stdout.trim().strip_prefix(&prefix).filter(|branch| out.success && !branch.is_empty()) {
                named.push(branch.to_owned());
            }
        }
    }
    named.extend(["main".to_owned(), "master".to_owned()]);
    for branch in named {
        if ref_exists(paths, dir, &format!("refs/heads/{branch}")).await.unwrap_or(false) {
            return Some(branch);
        }
    }
    None
}

/// The branch the person's folder is on, or none when it is on no branch.
pub async fn folder_branch(paths: &Paths, repo_root: &Path) -> Option<String> {
    let out = paths.git(repo_root, &["symbolic-ref", "--quiet", "--short", "HEAD"]).await.ok()?;
    let branch = out.stdout.trim();
    (out.success && !branch.is_empty()).then(|| branch.to_owned())
}

async fn detect_remote_name(paths: &Paths, root: &Path, branch: Option<&str>) -> Result<Option<String>, String> {
    if let Some(branch) = branch {
        let key = format!("branch.{branch}.remote");
        let tracked = paths.git(root, &["config", "--get", &key]).await?;
        if tracked.success && !tracked.stdout.trim().is_empty() {
            return Ok(Some(tracked.stdout.trim().to_owned()));
        }
    }
    let remotes = paths.git(root, &["remote"]).await?;
    if !remotes.success {
        return Ok(None);
    }
    let list: Vec<&str> = remotes.stdout.lines().map(str::trim).filter(|line| !line.is_empty()).collect();
    if list.contains(&"origin") {
        Ok(Some("origin".to_owned()))
    } else {
        Ok(list.first().map(|name| (*name).to_owned()))
    }
}

async fn allocate_branch(paths: &Paths, repo_root: &Path, name: &str, ws_id: &str) -> Result<String, String> {
    let slug = branch_slug(name);
    let mut candidates = Vec::with_capacity(100);
    candidates.push(format!("umbratic/{slug}"));
    for idx in 2..=99 {
        candidates.push(format!("umbratic/{slug}-{idx}"));
    }
    let short_id: String = ws_id.chars().filter(|ch| ch.is_ascii_alphanumeric()).take(8).collect();
    candidates.push(format!("umbratic/{slug}-{}", if short_id.is_empty() { "ws" } else { &short_id }));

    for candidate in candidates {
        let full_ref = format!("refs/heads/{candidate}");
        let valid = paths.git(repo_root, &["check-ref-format", &full_ref]).await?;
        if !valid.success {
            continue;
        }
        if !ref_exists(paths, repo_root, &full_ref).await? {
            return Ok(candidate);
        }
    }
    Err("Could not pick a free branch name for this channel.".to_owned())
}

fn is_safe_pattern(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.len() > 120 || trimmed.contains('\0') || trimmed.starts_with(['/', '\\']) {
        return None;
    }
    let normalized = trimmed.replace('\\', "/");
    let stripped = normalized.trim_start_matches("./");
    if stripped.is_empty() || stripped.split('/').any(|seg| seg.is_empty() || seg == "." || seg == "..") {
        return None;
    }
    Some(stripped.to_owned())
}

fn join_rel(root: &Path, rel: &str) -> PathBuf {
    let mut out = root.to_path_buf();
    for seg in rel.split('/') {
        if !seg.is_empty() && seg != "." {
            out.push(seg);
        }
    }
    out
}

fn wildcard_match(pattern: &str, text: &str) -> bool {
    let p: Vec<char> = pattern.chars().collect();
    let t: Vec<char> = text.chars().collect();
    let (mut pi, mut ti) = (0usize, 0usize);
    let (mut star, mut match_ti) = (None, 0usize);
    while ti < t.len() {
        if pi < p.len() && p[pi] == t[ti] {
            pi += 1;
            ti += 1;
        } else if pi < p.len() && p[pi] == '*' {
            star = Some(pi);
            match_ti = ti;
            pi += 1;
        } else if let Some(star_idx) = star {
            pi = star_idx + 1;
            match_ti += 1;
            ti = match_ti;
        } else {
            return false;
        }
    }
    while pi < p.len() && p[pi] == '*' {
        pi += 1;
    }
    pi == p.len()
}

fn copy_one_ignored_file(src: &Path, dst: &Path) {
    let Ok(meta) = std::fs::symlink_metadata(src) else { return };
    if !meta.file_type().is_file() || meta.len() > MAX_COPY_IGNORED_BYTES {
        return;
    }
    if std::fs::symlink_metadata(dst).is_ok() {
        return;
    }
    if let Some(parent) = dst.parent() {
        if std::fs::create_dir_all(parent).is_err() {
            return;
        }
    }
    let _ = std::fs::copy(src, dst);
}

/// Copies matching regular files (never symlinks, `<= 256 KB`) from `src_root` into `dst_root` without overwriting.
pub fn copy_ignored_files(src_root: &Path, dst_root: &Path, patterns: &[String]) {
    for raw in patterns {
        let Some(rel) = is_safe_pattern(raw) else { continue };
        if !rel.contains('*') {
            copy_one_ignored_file(&join_rel(src_root, &rel), &join_rel(dst_root, &rel));
            continue;
        }
        let (dir_rel, file_pat) = match rel.rsplit_once('/') {
            Some((dir, pat)) if !dir.contains('*') => (Some(dir), pat),
            Some(_) => continue,
            None => (None, rel.as_str()),
        };
        let src_dir = dir_rel.map_or_else(|| src_root.to_path_buf(), |d| join_rel(src_root, d));
        let dst_dir = dir_rel.map_or_else(|| dst_root.to_path_buf(), |d| join_rel(dst_root, d));
        let Ok(entries) = std::fs::read_dir(&src_dir) else { continue };
        for entry in entries.flatten() {
            let name = entry.file_name().to_string_lossy().into_owned();
            if wildcard_match(file_pat, &name) {
                copy_one_ignored_file(&src_dir.join(&name), &dst_dir.join(&name));
            }
        }
    }
}

fn copy_ignored_for_worktree(repo_root: &Path, rel_prefix: &Path, dst_worktree: &Path, patterns: &[String]) {
    copy_ignored_files(repo_root, dst_worktree, patterns);
    if !rel_prefix.as_os_str().is_empty() {
        copy_ignored_files(&repo_root.join(rel_prefix), &dst_worktree.join(rel_prefix), patterns);
    }
}

/// Lazily provisions (or reuses) the channel's persistent `team/` worktree on branch `umbratic/<slug>`.
/// Returns `Ok(None)` for non-git folders, 0-commit repos, or read-only runs before any worktree exists.
#[allow(clippy::too_many_arguments)]
pub async fn ensure_team_worktree(
    paths: &Paths,
    store: &Store,
    data_dir: &Path,
    folder_path: &Path,
    ws_id: &str,
    ws_name: &str,
    stored_branch: Option<&str>,
    stored_base_branch: Option<&str>,
    stored_base_commit: Option<&str>,
    access: Access,
    copy_ignored: &[String],
) -> Result<Option<ActiveWorktree>, String> {
    if stored_branch.is_none() && access == Access::Read {
        return Ok(None);
    }
    let Some(info) = inspect_repo(paths, folder_path).await? else {
        return Ok(None);
    };
    let t_dir = team_dir(data_dir, ws_id);
    // The team's changes are for the branch the folder is on now, whichever it was on when the channel began. A
    // folder on no branch keeps the one remembered.
    let base_branch = match stored_base_branch {
        Some(stored) if info.detached => stored.to_owned(),
        _ => info.base_branch.clone(),
    };

    if t_dir.exists() && is_git_worktree(paths, &t_dir).await {
        if let Some(branch) = stored_branch {
            if ref_exists(paths, &info.root, &format!("refs/heads/{branch}")).await? {
                let sym = paths.git(&t_dir, &["symbolic-ref", "--quiet", "--short", "HEAD"]).await?;
                if !sym.success || sym.stdout.trim() != branch {
                    let checkout = paths.git(&t_dir, &["checkout", branch]).await?;
                    if !checkout.success {
                        return Err(git_err("Could not switch the channel workspace to its branch", &checkout));
                    }
                }
                let base_commit = stored_base_commit.unwrap_or(&info.base_commit).to_owned();
                if stored_base_branch != Some(base_branch.as_str()) {
                    store.set_channel_git(ws_id, branch, &base_branch, &base_commit)?;
                }
                let run_base_commit = rev_parse(paths, &t_dir, "HEAD").await?;
                return Ok(Some(ActiveWorktree {
                    repo_root: info.root,
                    rel_prefix: info.rel_prefix,
                    team_dir: t_dir,
                    branch: branch.to_owned(),
                    base_branch,
                    base_commit,
                    run_base_commit,
                }));
            }
        }
    }

    remove_workspace(data_dir, &t_dir);
    forget_missing_workspaces(paths, &info.root, data_dir).await;
    let ws_root = channel_root(data_dir, ws_id);
    std::fs::create_dir_all(&ws_root).map_err(|error| format!("Could not create workspace folder {}: {error}.", ws_root.display()))?;

    let existing_branch = match stored_branch {
        Some(branch) if ref_exists(paths, &info.root, &format!("refs/heads/{branch}")).await? => Some(branch.to_owned()),
        _ => None,
    };

    let t_dir_str = t_dir.to_string_lossy().into_owned();
    let (branch, base_branch, base_commit) = if let Some(branch) = existing_branch {
        let added = paths.git(&info.root, &["worktree", "add", &t_dir_str, &branch]).await?;
        if !added.success {
            return Err(git_err("Could not prepare the channel workspace", &added));
        }
        (branch, base_branch, stored_base_commit.unwrap_or(&info.base_commit).to_owned())
    } else {
        let branch = allocate_branch(paths, &info.root, ws_name, ws_id).await?;
        let added = paths
            .git(&info.root, &["worktree", "add", "-b", &branch, &t_dir_str, &info.base_commit])
            .await?;
        if !added.success {
            return Err(git_err("Could not create the channel workspace", &added));
        }
        (branch, info.base_branch, info.base_commit)
    };

    copy_ignored_for_worktree(&info.root, &info.rel_prefix, &t_dir, copy_ignored);
    store.set_channel_git(ws_id, &branch, &base_branch, &base_commit)?;
    let run_base_commit = rev_parse(paths, &t_dir, "HEAD").await?;

    Ok(Some(ActiveWorktree {
        repo_root: info.root,
        rel_prefix: info.rel_prefix,
        team_dir: t_dir,
        branch,
        base_branch,
        base_commit,
        run_base_commit,
    }))
}

async fn clean_worktree_preserving(paths: &Paths, dir: &Path, copy_ignored: &[String]) -> Result<(), String> {
    let mut excludes: Vec<String> = Vec::with_capacity(PRESERVED_CACHES.len() + copy_ignored.len());
    for item in PRESERVED_CACHES {
        excludes.push((*item).to_owned());
    }
    for raw in copy_ignored {
        if let Some(safe) = is_safe_pattern(raw) {
            excludes.push(safe);
        }
    }
    let mut args: Vec<&str> = Vec::with_capacity(2 + excludes.len() * 2);
    args.push("clean");
    args.push("-fd");
    for pat in &excludes {
        args.push("-e");
        args.push(pat.as_str());
    }
    let out = paths.git(dir, &args).await?;
    if !out.success {
        return Err(git_err("Could not clean the agent workspace", &out));
    }
    Ok(())
}

/// Provisions or resets a persistent worker seat worktree (`worker-N/`).
/// Preserves uncommitted work when `worktree_seats.state == Dirty`.
#[allow(clippy::too_many_arguments)]
pub async fn prepare_worker_worktree(
    paths: &Paths,
    store: &Store,
    data_dir: &Path,
    repo_root: &Path,
    rel_prefix: &Path,
    ws_id: &str,
    handle: &str,
    ws_branch: &str,
    copy_ignored: &[String],
) -> Result<PathBuf, String> {
    let dir = seat_dir(data_dir, ws_id, handle);
    let ws_tip = rev_parse(paths, repo_root, &format!("refs/heads/{ws_branch}")).await?;
    let seat_state = store.seat_state(ws_id, handle)?;

    if !dir.exists() || !is_git_worktree(paths, &dir).await {
        remove_workspace(data_dir, &dir);
        forget_missing_workspaces(paths, repo_root, data_dir).await;
        std::fs::create_dir_all(channel_root(data_dir, ws_id))
            .map_err(|error| format!("Could not prepare worker workspace: {error}."))?;
        let dir_str = dir.to_string_lossy().into_owned();
        let added = paths.git(repo_root, &["worktree", "add", "--detach", &dir_str, &ws_tip]).await?;
        if !added.success {
            return Err(git_err("Could not create the worker workspace", &added));
        }
        copy_ignored_for_worktree(repo_root, rel_prefix, &dir, copy_ignored);
        store.set_seat_state(ws_id, handle, SeatState::Clean, Some(&ws_tip))?;
    } else if matches!(seat_state, Some((SeatState::Dirty, _))) {
        // Keep in-progress edits (`QUESTION:`, `BLOCKED:`, rework rounds, conflict markers).
    } else {
        let _ = paths.git(&dir, &["merge", "--abort"]).await;
        let reset = paths.git(&dir, &["reset", "--hard", &ws_tip]).await?;
        if !reset.success {
            return Err(git_err("Could not update the worker workspace", &reset));
        }
        clean_worktree_preserving(paths, &dir, copy_ignored).await?;
        copy_ignored_for_worktree(repo_root, rel_prefix, &dir, copy_ignored);
        store.set_seat_state(ws_id, handle, SeatState::Clean, Some(&ws_tip))?;
    }

    Ok(dir)
}

fn matches_copy_ignored(rel_path: &str, copy_ignored: &[String]) -> bool {
    let norm = rel_path.replace('\\', "/");
    for raw in copy_ignored {
        let Some(pat) = is_safe_pattern(raw) else { continue };
        if pat == norm {
            return true;
        }
        if pat.contains('*') {
            if let Some((pat_dir, file_pat)) = pat.rsplit_once('/') {
                if !pat_dir.contains('*') {
                    if let Some((dir, name)) = norm.rsplit_once('/') {
                        if dir == pat_dir && wildcard_match(file_pat, name) {
                            return true;
                        }
                    }
                }
            } else if !norm.contains('/') && wildcard_match(&pat, &norm) {
                return true;
            }
        }
        // Also match nested files matching bare `.env` style names if they were copied at rel_prefix.
        if !pat.contains('/') {
            if let Some((_, name)) = norm.rsplit_once('/') {
                if (!pat.contains('*') && name == pat) || (pat.contains('*') && wildcard_match(&pat, name)) {
                    return true;
                }
            }
        }
    }
    false
}

/// Whether `rel_path` in `worktree_dir` is a link to somewhere outside it: an absolute one, or a relative one that
/// climbs out. An agent makes these to borrow the project's own `node_modules`, which an ignore rule for the folder
/// `node_modules/` does not cover, and in the person's folder such a link would stand where the folder itself is.
fn links_outside(worktree_dir: &Path, rel_path: &str) -> bool {
    let Ok(target) = std::fs::read_link(join_rel(worktree_dir, rel_path)) else { return false };
    if target.is_absolute() {
        return true;
    }
    let mut depth = rel_path.split('/').count() - 1;
    for part in target.components() {
        match part {
            std::path::Component::ParentDir if depth == 0 => return true,
            std::path::Component::ParentDir => depth -= 1,
            std::path::Component::Normal(_) => depth += 1,
            _ => {}
        }
    }
    false
}

/// Stages and commits working tree changes inside `worktree_dir` (never staging newly added `copy_ignored` files or
/// links to somewhere outside it), completes any resolved `MERGE_HEAD`, and optionally updates hidden `ref_name`.
pub async fn snapshot_seat(
    paths: &Paths,
    worktree_dir: &Path,
    ref_name: Option<&str>,
    message: &str,
    copy_ignored: &[String],
) -> Result<SeatSnapshot, String> {
    let add = paths.git(worktree_dir, &["add", "-A"]).await?;
    if !add.success {
        return Err(git_err("Could not stage workspace changes", &add));
    }

    let newly_added = paths.git(worktree_dir, &["diff", "--cached", "--name-only", "-z", "--diff-filter=A"]).await?;
    if newly_added.success {
        let skip: Vec<&str> = newly_added
            .stdout
            .split('\0')
            .filter(|path| !path.is_empty() && (matches_copy_ignored(path, copy_ignored) || links_outside(worktree_dir, path)))
            .collect();
        if !skip.is_empty() {
            let mut reset_args = vec!["reset", "-q", "HEAD", "--"];
            reset_args.extend(skip);
            let _ = paths.git(worktree_dir, &reset_args).await;
        }
    }

    let in_merge = paths
        .git(worktree_dir, &["rev-parse", "-q", "--verify", "MERGE_HEAD"])
        .await
        .is_ok_and(|out| out.success);
    let has_staged = paths
        .git(worktree_dir, &["diff", "--cached", "--quiet"])
        .await
        .is_ok_and(|out| !out.success);

    let committed = if in_merge || has_staged {
        let prefix = commit_prefix(paths, worktree_dir).await;
        let commit = git_prefixed(paths, worktree_dir, &prefix, &["commit", "--no-verify", "-m", message]).await?;
        if !commit.success {
            return Err(git_err("Could not commit workspace snapshot", &commit));
        }
        true
    } else {
        false
    };

    let head = rev_parse(paths, worktree_dir, "HEAD").await?;
    if let Some(ref_name) = ref_name {
        let updated = paths.git(worktree_dir, &["update-ref", ref_name, &head]).await?;
        if !updated.success {
            return Err(git_err("Could not record worker snapshot ref", &updated));
        }
    }

    Ok(SeatSnapshot { head, committed })
}

/// Merges `worker_ref` into `team_dir` (`umbratic/<slug>`). Caller must hold the channel's merge lock and
/// lead turn lock so `team/` files are never mutated beneath an active lead turn.
#[allow(clippy::too_many_arguments)]
pub async fn merge_worker_into_team(
    paths: &Paths,
    team_dir: &Path,
    worker_dir: &Path,
    ws_branch: &str,
    handle: &str,
    worker_ref: &str,
    copy_ignored: &[String],
) -> Result<MergeOutcome, String> {
    snapshot_seat(paths, team_dir, None, "umbratic: lead edits", copy_ignored).await?;

    let range = format!("HEAD..{worker_ref}");
    let ahead = paths.git(team_dir, &["rev-list", "--count", &range]).await?;
    if !ahead.success {
        return Err(git_err("Could not inspect worker commits", &ahead));
    }
    if ahead.stdout.trim() == "0" {
        return Ok(MergeOutcome::NoChanges);
    }

    let prefix = commit_prefix(paths, team_dir).await;
    let merge_msg = format!("umbratic: integrate {handle}");
    let merged = git_prefixed(paths, team_dir, &prefix, &["merge", "--no-edit", "--no-verify", "-m", &merge_msg, worker_ref]).await?;
    if merged.success {
        let head = rev_parse(paths, team_dir, "HEAD").await?;
        return Ok(MergeOutcome::Merged { head });
    }

    let team_conflicts = conflicted_files(paths, team_dir).await;
    let _ = paths.git(team_dir, &["merge", "--abort"]).await;
    if team_conflicts.is_empty() {
        return Err(git_err("Could not integrate worker changes", &merged));
    }

    let _ = paths.git(worker_dir, &["merge", "--abort"]).await;
    let w_prefix = commit_prefix(paths, worker_dir).await;
    let worker_merge = git_prefixed(paths, worker_dir, &w_prefix, &["merge", "--no-edit", "--no-verify", ws_branch]).await?;
    if worker_merge.success {
        let new_worker_head = rev_parse(paths, worker_dir, "HEAD").await?;
        let _ = paths.git(worker_dir, &["update-ref", worker_ref, &new_worker_head]).await;
        let retry = git_prefixed(paths, team_dir, &prefix, &["merge", "--no-edit", "--no-verify", "-m", &merge_msg, worker_ref]).await?;
        if retry.success {
            let head = rev_parse(paths, team_dir, "HEAD").await?;
            return Ok(MergeOutcome::Merged { head });
        }
        let _ = paths.git(team_dir, &["merge", "--abort"]).await;
        return Err(git_err("Could not integrate worker changes", &retry));
    }

    let mut files = conflicted_files(paths, worker_dir).await;
    if files.is_empty() {
        files = team_conflicts;
    }
    Ok(MergeOutcome::Conflict { files })
}

async fn conflicted_files(paths: &Paths, dir: &Path) -> Vec<String> {
    let Ok(out) = paths.git(dir, &["diff", "--name-only", "--diff-filter=U"]).await else {
        return Vec::new();
    };
    if !out.success {
        return Vec::new();
    }
    out.stdout.lines().map(str::trim).filter(|line| !line.is_empty()).map(str::to_owned).collect()
}

fn truncate_diff(diff: String) -> String {
    if diff.chars().count() <= MAX_DIFF_CHARS {
        return diff;
    }
    let Some((end, _)) = diff.char_indices().nth(MAX_DIFF_CHARS) else {
        return diff;
    };
    format!(
        "{}\n... [diff truncated; inspect remaining files directly in this folder]",
        &diff[..end]
    )
}

/// Returns `Ok(None)` when zero files changed between `from_commit` and `HEAD` in `team_dir`.
pub async fn diff_since(paths: &Paths, team_dir: &Path, from_commit: &str) -> Result<Option<DiffReport>, String> {
    let range = format!("{from_commit}..HEAD");
    let names = paths.git(team_dir, &["diff", "--name-only", &range]).await?;
    if !names.success {
        return Err(git_err("Could not compute run diff", &names));
    }
    let files_changed = names.stdout.lines().filter(|line| !line.trim().is_empty()).count();
    if files_changed == 0 {
        return Ok(None);
    }
    let stat = paths.git(team_dir, &["diff", "--stat", &range]).await?.stdout.trim().to_owned();
    let diff = truncate_diff(paths.git(team_dir, &["diff", &range]).await?.stdout);
    Ok(Some(DiffReport { stat, diff, files_changed }))
}

fn hash_git_state(head: Option<&str>, status: &str, diff: &str) -> u64 {
    let mut hasher = DefaultHasher::new();
    head.hash(&mut hasher);
    status.hash(&mut hasher);
    diff.hash(&mut hasher);
    hasher.finish()
}

fn walk_folder_snapshot(root: &Path) -> Vec<(String, u64, u128)> {
    let mut out = Vec::new();
    let mut queue = VecDeque::from([(root.to_path_buf(), String::new(), 0usize)]);
    let mut visited = 0usize;
    while let Some((dir, rel_dir, depth)) = queue.pop_front() {
        let Ok(listing) = std::fs::read_dir(&dir) else { continue };
        let mut entries: Vec<_> = listing.filter_map(Result::ok).collect();
        entries.sort_by_key(|e| e.file_name());
        for entry in entries {
            visited += 1;
            if visited > MAX_FS_ENTRIES {
                out.sort();
                return out;
            }
            let Ok(ft) = entry.file_type() else { continue };
            let name = entry.file_name().to_string_lossy().into_owned();
            let rel = if rel_dir.is_empty() { name.clone() } else { format!("{rel_dir}/{name}") };
            if ft.is_dir() {
                if depth < MAX_FS_DEPTH && !WALK_SKIP_DIRS.contains(&name.as_str()) {
                    queue.push_back((entry.path(), rel, depth + 1));
                }
            } else if ft.is_file() {
                let meta = entry.metadata().ok();
                let size = meta.as_ref().map_or(0, |m| m.len());
                let mtime = meta
                    .and_then(|m| m.modified().ok())
                    .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
                    .map_or(0, |d| d.as_nanos());
                out.push((rel, size, mtime));
            }
        }
    }
    out.sort();
    out
}

/// Captures a lightweight baseline for non-isolated runs (a DM in its folder, or a folder that is not a git repo).
pub async fn capture_direct_baseline(paths: &Paths, folder: &Path) -> FolderBaseline {
    if is_git_worktree(paths, folder).await {
        let head = paths
            .git(folder, &["rev-parse", "--verify", "HEAD"])
            .await
            .ok()
            .filter(|out| out.success)
            .map(|out| out.stdout.trim().to_owned());
        let status = paths
            .git(folder, &["status", "--porcelain"])
            .await
            .map(|out| out.stdout)
            .unwrap_or_default();
        let diff = if head.is_some() {
            paths.git(folder, &["diff", "HEAD"]).await.map(|out| out.stdout).unwrap_or_default()
        } else {
            paths.git(folder, &["diff"]).await.map(|out| out.stdout).unwrap_or_default()
        };
        let fingerprint = hash_git_state(head.as_deref(), &status, &diff);
        return FolderBaseline::Git { head, fingerprint };
    }
    let folder = folder.to_path_buf();
    let entries = tokio::task::spawn_blocking(move || walk_folder_snapshot(&folder)).await.unwrap_or_default();
    FolderBaseline::Fs(entries)
}

/// Compares `folder` against `baseline` for non-isolated runs; returns `None` if nothing changed.
pub async fn direct_changes_since(paths: &Paths, folder: &Path, baseline: &FolderBaseline) -> Result<Option<DiffReport>, String> {
    match baseline {
        FolderBaseline::Git { head: base_head, fingerprint: base_fp } => {
            if !is_git_worktree(paths, folder).await {
                return Ok(None);
            }
            let cur_head = paths
                .git(folder, &["rev-parse", "--verify", "HEAD"])
                .await
                .ok()
                .filter(|out| out.success)
                .map(|out| out.stdout.trim().to_owned());
            let status = paths
                .git(folder, &["status", "--porcelain"])
                .await
                .map(|out| out.stdout)
                .unwrap_or_default();
            let cur_diff = if cur_head.is_some() {
                paths.git(folder, &["diff", "HEAD"]).await.map(|out| out.stdout).unwrap_or_default()
            } else {
                paths.git(folder, &["diff"]).await.map(|out| out.stdout).unwrap_or_default()
            };
            if cur_head.as_deref() == base_head.as_deref() && hash_git_state(cur_head.as_deref(), &status, &cur_diff) == *base_fp {
                return Ok(None);
            }
            let (stat, diff, files_changed) = if let (Some(base), Some(cur)) = (base_head.as_deref(), cur_head.as_deref()) {
                if base != cur {
                    let range = format!("{base}..{cur}");
                    let stat = paths.git(folder, &["diff", "--stat", &range]).await?.stdout.trim().to_owned();
                    let committed = paths.git(folder, &["diff", &range]).await?.stdout;
                    let names = paths.git(folder, &["diff", "--name-only", &range]).await?.stdout;
                    let mut combined = committed;
                    if !cur_diff.trim().is_empty() {
                        if !combined.is_empty() {
                            combined.push('\n');
                        }
                        combined.push_str(&cur_diff);
                    }
                    let status_short = paths.git(folder, &["status", "--short"]).await?.stdout.trim().to_owned();
                    let full_stat = [stat, status_short].into_iter().filter(|s| !s.is_empty()).collect::<Vec<_>>().join("\n");
                    let count = names.lines().filter(|l| !l.trim().is_empty()).count() + status.lines().filter(|l| !l.trim().is_empty()).count();
                    (full_stat, truncate_diff(combined), count.max(1))
                } else {
                    let stat = paths.git(folder, &["status", "--short"]).await?.stdout.trim().to_owned();
                    let count = status.lines().filter(|l| !l.trim().is_empty()).count().max(1);
                    (stat, truncate_diff(cur_diff), count)
                }
            } else {
                let stat = paths.git(folder, &["status", "--short"]).await?.stdout.trim().to_owned();
                let count = status.lines().filter(|l| !l.trim().is_empty()).count().max(1);
                (stat, truncate_diff(cur_diff), count)
            };
            Ok(Some(DiffReport { stat, diff, files_changed }))
        }
        FolderBaseline::Fs(before) => {
            let folder = folder.to_path_buf();
            let after = tokio::task::spawn_blocking(move || walk_folder_snapshot(&folder)).await.unwrap_or_default();
            if before == &after {
                return Ok(None);
            }
            let mut changed = Vec::new();
            let (mut i, mut j) = (0usize, 0usize);
            while i < before.len() && j < after.len() {
                match before[i].0.cmp(&after[j].0) {
                    std::cmp::Ordering::Equal => {
                        if before[i].1 != after[j].1 || before[i].2 != after[j].2 {
                            changed.push(format!("M {}", after[j].0));
                        }
                        i += 1;
                        j += 1;
                    }
                    std::cmp::Ordering::Less => {
                        changed.push(format!("D {}", before[i].0));
                        i += 1;
                    }
                    std::cmp::Ordering::Greater => {
                        changed.push(format!("A {}", after[j].0));
                        j += 1;
                    }
                }
            }
            while i < before.len() {
                changed.push(format!("D {}", before[i].0));
                i += 1;
            }
            while j < after.len() {
                changed.push(format!("A {}", after[j].0));
                j += 1;
            }
            let files_changed = changed.len();
            if files_changed == 0 {
                return Ok(None);
            }
            let summary = changed.join("\n");
            Ok(Some(DiffReport {
                stat: summary.clone(),
                diff: truncate_diff(summary),
                files_changed,
            }))
        }
    }
}

/// Resolves the `team/` workspace `cwd` for an existing channel if its isolated worktree exists,
/// or returns `None` to fall back to `folder_path`.
pub async fn existing_team_cwd(paths: &Paths, data_dir: &Path, folder_path: &Path, ws_id: &str) -> Option<PathBuf> {
    let t_dir = team_dir(data_dir, ws_id);
    if !t_dir.is_dir() || !t_dir.join(".git").exists() || !is_git_worktree(paths, &t_dir).await {
        return None;
    }
    // Avoid `inspect_repo`'s 4-6 sequential `git` calls when only `rel_prefix` is needed.
    if folder_path.join(".git").exists() {
        return Some(t_dir);
    }
    let rel_prefix = paths
        .git(folder_path, &["rev-parse", "--show-prefix"])
        .await
        .ok()
        .filter(|out| out.success)
        .map(|out| out.stdout.trim().to_owned())
        .filter(|prefix| !prefix.is_empty())
        .map(PathBuf::from)
        .unwrap_or_default();
    if rel_prefix.as_os_str().is_empty() {
        Some(t_dir)
    } else {
        let sub = t_dir.join(rel_prefix);
        if sub.is_dir() {
            Some(sub)
        } else {
            Some(t_dir)
        }
    }
}

/// Removes all worktrees and hidden `refs/umbratic/<ws_id>/*` refs for a deleted channel.
/// Deletes `branch` ONLY if it is already fully merged into `base_branch` — never drops unmerged work.
pub async fn cleanup_channel(
    paths: &Paths,
    data_dir: &Path,
    folder_path: &Path,
    ws_id: &str,
    branch: Option<&str>,
    base_branch: Option<&str>,
) {
    let repo_root = if folder_path.is_dir() {
        paths
            .git(folder_path, &["rev-parse", "--show-toplevel"])
            .await
            .ok()
            .filter(|out| out.success)
            .map(|out| PathBuf::from(out.stdout.trim()))
            .filter(|path| path.is_dir())
    } else {
        None
    };

    let ws_root = channel_root(data_dir, ws_id);
    // An id that leads anywhere but to a channel's own folder has no workspaces to remove.
    if !crate::store::is_inside(&data_dir.join("worktrees"), &ws_root) {
        return;
    }
    if ws_root.is_dir() {
        if let Ok(entries) = std::fs::read_dir(&ws_root) {
            for entry in entries.flatten() {
                let path = entry.path();
                if let Some(root) = &repo_root {
                    let path_str = path.to_string_lossy().into_owned();
                    let _ = paths.git(root, &["worktree", "remove", "--force", &path_str]).await;
                }
                remove_workspace(data_dir, &path);
            }
        }
        remove_workspace(data_dir, &ws_root);
    }

    let Some(root) = repo_root else { return };
    forget_missing_workspaces(paths, &root, data_dir).await;

    let ref_prefix = format!("refs/umbratic/{ws_id}/");
    if let Ok(refs_out) = paths.git(&root, &["for-each-ref", "--format=%(refname)", &ref_prefix]).await {
        if refs_out.success {
            for full_ref in refs_out.stdout.lines().map(str::trim).filter(|l| !l.is_empty()) {
                let _ = paths.git(&root, &["update-ref", "-d", full_ref]).await;
            }
        }
    }

    if let (Some(branch), Some(base_branch)) = (branch, base_branch) {
        let branch_ref = format!("refs/heads/{branch}");
        if ref_exists(paths, &root, &branch_ref).await.unwrap_or(false) {
            let merged = paths
                .git(&root, &["merge-base", "--is-ancestor", &branch_ref, base_branch])
                .await
                .is_ok_and(|out| out.success);
            if merged {
                let _ = paths.git(&root, &["branch", "-d", branch]).await;
            }
        }
    }
}

/// Returns `true` when deleting `ws_id` could drop work that exists nowhere else (uncommitted changes in any of
/// its worktrees, commits on its branch or worktrees not in `base_branch`), or when that cannot be determined.
pub async fn has_unlanded_work(
    paths: &Paths,
    data_dir: &Path,
    folder_path: &Path,
    ws_id: &str,
    branch: Option<&str>,
    base_branch: Option<&str>,
) -> bool {
    let ws_root = channel_root(data_dir, ws_id);
    let has_ws_root = crate::store::is_inside(&data_dir.join("worktrees"), &ws_root) && ws_root.is_dir();
    let entries: Vec<PathBuf> = if has_ws_root {
        match std::fs::read_dir(&ws_root) {
            Ok(read) => read.filter_map(|e| e.ok().map(|e| e.path())).filter(|p| p.is_dir()).collect(),
            Err(_) => return true,
        }
    } else {
        Vec::new()
    };

    // No worktrees and no recorded branch means no git work tied to this chat exists.
    if entries.is_empty() && branch.is_none() {
        return false;
    }

    if !folder_path.is_dir() {
        return true;
    }

    let Ok(top) = paths.git(folder_path, &["rev-parse", "--show-toplevel"]).await else {
        return true;
    };
    if !top.success {
        return true;
    }
    let root = PathBuf::from(top.stdout.trim());
    if !root.is_dir() {
        return true;
    }

    // Where landed work can be: the branch the chat lands on, and what the person's folder is on now.
    let mut kept_in: Vec<String> = base_branch.map(|base| format!("refs/heads/{base}")).into_iter().collect();
    match paths.git(&root, &["rev-parse", "--verify", "--quiet", "HEAD"]).await {
        Ok(out) if out.success => kept_in.push(out.stdout.trim().to_owned()),
        _ => return true,
    }

    // Every worktree of this chat: its files, then its commits.
    for entry in &entries {
        match paths.git(entry, &["status", "--porcelain"]).await {
            Ok(status) if status.success && status.stdout.trim().is_empty() => {}
            _ => return true,
        }
        if !is_in_any(paths, entry, "HEAD", &kept_in).await {
            return true;
        }
    }

    if let Some(branch) = branch {
        let branch_ref = format!("refs/heads/{branch}");
        match ref_exists(paths, &root, &branch_ref).await {
            Ok(true) => return !is_in_any(paths, &root, &branch_ref, &kept_in).await,
            Ok(false) => {}
            Err(_) => return true,
        }
    }

    false
}

/// Whether what `commit` changed is in one of `kept_in`: as its history, or, as work lands in one commit of its own, when
/// merging it there would change nothing. False when git cannot tell.
async fn is_in_any(paths: &Paths, dir: &Path, commit: &str, kept_in: &[String]) -> bool {
    for kept in kept_in {
        if paths.git(dir, &["merge-base", "--is-ancestor", commit, kept]).await.is_ok_and(|out| out.success) {
            return true;
        }
        let Ok(tree) = paths.git(dir, &["rev-parse", "--verify", "--quiet", &format!("{kept}^{{tree}}")]).await else { continue };
        let Ok(merged) = paths.git(dir, &["merge-tree", "--write-tree", kept, commit]).await else { continue };
        if tree.success && merged.success && !tree.stdout.trim().is_empty() && merged.stdout.trim() == tree.stdout.trim() {
            return true;
        }
    }
    false
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ConflictPrep {
    Clean,
    NeedsTeam { files: Vec<String> },
}

/// The address of the remote `branch_hint` goes to, or of the folder's usual one.
async fn remote_url(paths: &Paths, repo_root: &Path, branch_hint: Option<&str>) -> Option<String> {
    let remote = detect_remote_name(paths, repo_root, branch_hint).await.ok().flatten()?;
    let url_out = paths.git(repo_root, &["remote", "get-url", &remote]).await.ok()?;
    let url = url_out.stdout.trim();
    (url_out.success && !url.is_empty()).then(|| url.to_owned())
}

pub async fn live_remote_label(paths: &Paths, repo_root: &Path, branch_hint: Option<&str>) -> Option<String> {
    parse_remote_label(&remote_url(paths, repo_root, branch_hint).await?)
}

/// Where the remote `branch_hint` goes to is, as `remote_place` says it.
pub async fn live_remote_place(paths: &Paths, repo_root: &Path, branch_hint: Option<&str>) -> Option<String> {
    remote_place(&remote_url(paths, repo_root, branch_hint).await?)
}

fn sanitize_git_error(prefix: &str, stderr: &str) -> String {
    let cleaned_lines: Vec<String> = stderr
        .lines()
        .map(str::trim)
        .filter(|line| !line.is_empty())
        .take(3)
        .map(|line| {
            let mut out = String::with_capacity(line.len());
            let mut rest = line;
            while !rest.is_empty() {
                if rest.len() >= 8 && rest[..8].eq_ignore_ascii_case("worktree") {
                    out.push_str("workspace");
                    rest = &rest[8..];
                } else if rest.len() >= 6 && rest[..6].eq_ignore_ascii_case("origin") {
                    out.push_str("remote");
                    rest = &rest[6..];
                } else {
                    let ch = rest.chars().next().expect("non-empty");
                    out.push(ch);
                    rest = &rest[ch.len_utf8()..];
                }
            }
            out
        })
        .collect();
    if cleaned_lines.is_empty() {
        prefix.to_owned()
    } else {
        format!("{prefix} {}", cleaned_lines.join(" "))
    }
}

fn plain_push_error(stderr: &str, branch: &str, remote_label: &str) -> String {
    let lower = stderr.to_ascii_lowercase();
    if lower.contains("protected branch")
        || lower.contains("pre-receive")
        || lower.contains("hook declined")
        || lower.contains("403")
        || lower.contains("permission denied")
        || lower.contains("not allowed to push")
    {
        return format!("{remote_label} did not allow uploading directly to {branch}. You can upload these changes on a separate branch instead.");
    }
    if lower.contains("authentication failed")
        || lower.contains("could not read username")
        || lower.contains("publickey")
        || lower.contains("401")
        || lower.contains("invalid credentials")
    {
        return format!("Could not sign in to upload to {remote_label}. Check your account credentials in a terminal, then try again.");
    }
    if lower.contains("non-fast-forward") || lower.contains("fetch first") || lower.contains("tip of your current branch is behind") {
        return format!("{remote_label} already has newer commits on {branch}. Update your folder or upload on a separate branch instead.");
    }
    if lower.contains("could not resolve host")
        || lower.contains("unable to access")
        || lower.contains("connection refused")
        || lower.contains("timed out")
        || lower.contains("network")
    {
        return format!("Could not reach {remote_label}. Check your internet connection and try again.");
    }
    sanitize_git_error(&format!("Could not upload {branch} to {remote_label}."), stderr)
}

/// Computes diff statistics between `base_branch` (or fallback `base_commit`) and `branch`.
/// Returns `Ok(None)` if the channel branch has zero net file changes or zero ahead commits.
pub async fn landing_summary(
    paths: &Paths,
    repo_root: &Path,
    branch: &str,
    base_branch: &str,
    base_commit: &str,
    run_id: &str,
) -> Result<Option<Landing>, String> {
    let branch_ref = format!("refs/heads/{branch}");
    if !ref_exists(paths, repo_root, &branch_ref).await? {
        return Ok(None);
    }
    let base_head_ref = format!("refs/heads/{base_branch}");
    let base_ref = if ref_exists(paths, repo_root, &base_head_ref).await? {
        base_head_ref
    } else {
        base_commit.to_owned()
    };

    let count_range = format!("{base_ref}..{branch_ref}");
    let count_out = paths.git(repo_root, &["rev-list", "--count", &count_range]).await?;
    if !count_out.success || count_out.stdout.trim() == "0" {
        return Ok(None);
    }

    let diff_range = format!("{base_ref}...{branch_ref}");
    let numstat = paths.git(repo_root, &["diff", "--numstat", &diff_range]).await?;
    if !numstat.success {
        return Err(git_err("Could not compute summary of changes", &numstat));
    }

    let mut files_changed: u32 = 0;
    let mut insertions: u32 = 0;
    let mut deletions: u32 = 0;
    for line in numstat.stdout.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        let mut cols = trimmed.split('\t');
        let add = cols.next().and_then(|s| s.parse::<u32>().ok()).unwrap_or(0);
        let del = cols.next().and_then(|s| s.parse::<u32>().ok()).unwrap_or(0);
        files_changed = files_changed.saturating_add(1);
        insertions = insertions.saturating_add(add);
        deletions = deletions.saturating_add(del);
    }
    if files_changed == 0 {
        return Ok(None);
    }

    let remote_label = live_remote_label(paths, repo_root, Some(base_branch)).await;
    Ok(Some(Landing {
        status: LandingStatus::Ready,
        run_id: run_id.to_owned(),
        branch: branch.to_owned(),
        base_branch: base_branch.to_owned(),
        remote_label,
        files_changed,
        insertions,
        deletions,
        error: None,
    }))
}

/// What stands in `repo_root`, tracked by nothing, where merging `branch_ref` into `base_ref` adds a file. Git stops
/// for the ones it lists as untracked, and replaces the ignored ones (a whole `node_modules`, a `.env`) without a word.
async fn local_files_in_the_way(paths: &Paths, repo_root: &Path, base_ref: &str, branch_ref: &str) -> Result<Vec<String>, String> {
    let range = format!("{base_ref}...{branch_ref}");
    let added = paths.git(repo_root, &["diff", "--name-only", "-z", "--no-renames", "--diff-filter=A", &range]).await?;
    if !added.success {
        return Err(git_err("Could not list the files these changes add", &added));
    }
    let mut standing: Vec<String> = Vec::new();
    for path in added.stdout.split('\0').filter(|path| !path.is_empty()) {
        // Down the path, the first thing that is not a plain folder is what the merge would write over.
        let mut at = String::new();
        for part in path.split('/') {
            if !at.is_empty() {
                at.push('/');
            }
            at.push_str(part);
            let Ok(meta) = std::fs::symlink_metadata(join_rel(repo_root, &at)) else { break };
            if meta.is_dir() && at.len() < path.len() {
                continue;
            }
            if !standing.contains(&at) {
                standing.push(at);
            }
            break;
        }
    }
    // What the folder tracks there is git's own to merge.
    let mut tracked: Vec<String> = Vec::new();
    for chunk in standing.chunks(200) {
        let mut args = vec!["--literal-pathspecs", "ls-files", "-z", "--"];
        args.extend(chunk.iter().map(String::as_str));
        let listed = paths.git(repo_root, &args).await?;
        if !listed.success {
            return Err(git_err("Could not list the files in your folder", &listed));
        }
        tracked.extend(listed.stdout.split('\0').filter(|path| !path.is_empty()).map(str::to_owned));
    }
    standing.retain(|path| {
        !tracked.iter().any(|kept| kept.strip_prefix(path.as_str()).is_some_and(|rest| rest.is_empty() || rest.starts_with('/')))
    });
    Ok(standing)
}

/// The card to show in place of acting on `current`, when the person's folder is on another branch than the one the
/// card names: it asks again, naming the branch the folder is on.
pub async fn moved(paths: &Paths, repo_root: &Path, current: &Landing) -> Option<Landing> {
    let now = folder_branch(paths, repo_root).await?;
    (now != current.base_branch).then(|| asked_again(current, now))
}

pub fn asked_again(current: &Landing, now: String) -> Landing {
    Landing {
        status: LandingStatus::Ready,
        error: Some(format!("Your folder is on {now} now, not on {}.", current.base_branch)),
        base_branch: now,
        ..current.clone()
    }
}

/// How `apply_to_base` brings changes onto the branch the person's folder is on.
#[derive(Clone, Copy, Debug)]
pub enum Apply<'a> {
    /// A DM's branch, merged as it is with `message`.
    Merge { branch: &'a str, message: &'a str },
    /// A channel task's work as one commit named `title`: what changed in the channel's worktree from `from` to `to`.
    Squash { from: &'a str, to: &'a str, title: &'a str },
}

/// How `apply_to_base` went.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Applied {
    /// On `branch`, which is at `commit` now.
    Done { branch: String, commit: String },
    /// The changes were on the branch already.
    Nothing,
    /// The folder is on `now`, not on the branch asked for. Nothing was applied.
    Moved { now: String },
    /// Git would not, and nothing changed: why, and what to do. `branch` is the folder's, when it is on one.
    Stopped { branch: Option<String>, reason: String },
}

/// What came of putting a task's changes on top of a branch, in the channel's worktree.
enum Squashed {
    Commit(String),
    Empty,
    Conflict(Vec<String>),
}

/// "a.txt, b.txt and 3 more".
fn some_names(names: &[String]) -> String {
    let more = names.len().saturating_sub(5);
    let mut out = names[..names.len() - more].join(", ");
    if more > 0 {
        out.push_str(&format!(" and {more} more"));
    }
    out
}

/// Makes one commit named `title` on top of `base_ref` that changes what changed in `team_dir` from `from` to `to`,
/// without moving the worktree's branch: the worktree is back where it was after, whatever happened. Work that the
/// base has merged already, as when the lead brought it in by hand, brings nothing.
async fn squash_onto(paths: &Paths, team_dir: &Path, base_ref: &str, from: &str, to: &str, title: &str) -> Result<Squashed, String> {
    if paths.git(team_dir, &["merge-base", "--is-ancestor", to, base_ref]).await?.success {
        return Ok(Squashed::Empty);
    }
    let prefix = commit_prefix(paths, team_dir).await;
    let tree = format!("{to}^{{tree}}");
    let made = git_prefixed(paths, team_dir, &prefix, &["commit-tree", &tree, "-p", from, "-m", title]).await?;
    if !made.success {
        return Err(git_err("Could not gather the task's changes", &made));
    }
    let squashed = made.stdout.trim().to_owned();
    let branch = paths.git(team_dir, &["symbolic-ref", "--quiet", "--short", "HEAD"]).await?;
    let back = if branch.success { branch.stdout.trim().to_owned() } else { rev_parse(paths, team_dir, "HEAD").await? };
    let detached = paths.git(team_dir, &["checkout", "--detach", base_ref]).await?;
    if !detached.success {
        return Err(git_err("Could not prepare the task's changes", &detached));
    }
    let picked = git_prefixed(paths, team_dir, &prefix, &["cherry-pick", "--no-commit", &squashed]).await;
    let outcome = match picked {
        Ok(out) if out.success => {
            let unchanged = paths.git(team_dir, &["diff", "--cached", "--quiet"]).await.is_ok_and(|out| out.success);
            if unchanged {
                Ok(Squashed::Empty)
            } else {
                match git_prefixed(paths, team_dir, &prefix, &["commit", "--no-verify", "-C", &squashed]).await {
                    Ok(out) if out.success => rev_parse(paths, team_dir, "HEAD").await.map(Squashed::Commit),
                    Ok(out) => Err(git_err("Could not make the commit", &out)),
                    Err(error) => Err(error),
                }
            }
        }
        Ok(out) => {
            let files = conflicted_files(paths, team_dir).await;
            if files.is_empty() {
                Err(git_err("Could not put the task's changes together", &out))
            } else {
                Ok(Squashed::Conflict(files))
            }
        }
        Err(error) => Err(error),
    };
    let _ = paths.git(team_dir, &["reset", "--hard"]).await;
    let _ = paths.git(team_dir, &["cherry-pick", "--quit"]).await;
    let returned = paths.git(team_dir, &["checkout", &back]).await?;
    if !returned.success {
        return Err(git_err("Could not put the channel's worktree back", &returned));
    }
    outcome
}

/// What the person changed in `repo_root` and has not committed, among the files that going from `base_ref` to
/// `target` changes: git does not replace those.
async fn local_changes_in(paths: &Paths, repo_root: &Path, base_ref: &str, target: &str) -> Result<Vec<String>, String> {
    let changed = paths.git(repo_root, &["diff", "--name-only", "-z", "--no-renames", base_ref, target]).await?;
    if !changed.success {
        return Err(git_err("Could not list the files these changes touch", &changed));
    }
    let changed: Vec<&str> = changed.stdout.split('\0').filter(|path| !path.is_empty()).collect();
    let status = paths.git(repo_root, &["status", "--porcelain", "-z", "--untracked-files=no"]).await?;
    if !status.success {
        return Err(git_err("Could not read what changed in your folder", &status));
    }
    let mut local: Vec<String> = Vec::new();
    let mut entries = status.stdout.split('\0');
    while let Some(entry) = entries.next() {
        if entry.len() < 4 {
            continue;
        }
        let (codes, path) = entry.split_at(3);
        let mut paths_here = vec![path.to_owned()];
        if codes.contains(['R', 'C']) {
            paths_here.extend(entries.next().map(str::to_owned));
        }
        for path in paths_here {
            if changed.contains(&path.as_str()) && !local.contains(&path) {
                local.push(path);
            }
        }
    }
    Ok(local)
}

/// Applies changes to the branch the person's folder is on inside `repo_root`: a DM's branch (`Apply::Merge`), or a
/// channel task's work as one commit (`Apply::Squash`). With `base_branch`, only while the folder is on that branch.
/// It never switches the folder to another branch and never leaves conflict markers or a half-done merge in it: what
/// git refuses leaves the folder as it was.
pub async fn apply_to_base(
    paths: &Paths,
    repo_root: &Path,
    team_dir: &Path,
    base_branch: Option<&str>,
    copy_ignored: &[String],
    how: Apply<'_>,
) -> Result<Applied, String> {
    // A DM's person reads what to do about it; a task's lead is told by `team::not_applied`.
    let then = |what: &str| match how {
        Apply::Merge { .. } => format!(" {what}, then try Apply again."),
        Apply::Squash { .. } => String::new(),
    };
    let Some(now) = folder_branch(paths, repo_root).await else {
        return Ok(Applied::Stopped { branch: None, reason: format!("Your folder is not on a branch right now.{}", then("Switch it to a branch")) });
    };
    if base_branch.is_some_and(|base| base != now) {
        return Ok(Applied::Moved { now });
    }
    let stop = |reason: String| Ok(Applied::Stopped { branch: Some(now.clone()), reason });
    if is_git_worktree(paths, team_dir).await {
        snapshot_seat(paths, team_dir, None, "umbratic: final edits", copy_ignored).await?;
    }

    let base_ref = format!("refs/heads/{now}");
    if !ref_exists(paths, repo_root, &base_ref).await? {
        return stop(format!("The starting branch {now} was not found in your folder."));
    }

    let target = match how {
        Apply::Merge { branch, .. } => {
            let status_out = paths.git(repo_root, &["status", "--porcelain", "--untracked-files=no"]).await?;
            if status_out.success && !status_out.stdout.trim().is_empty() {
                return stop(format!("Your folder has unsaved changes.{}", then("Save or undo them first")));
            }
            let branch_ref = format!("refs/heads/{branch}");
            if !ref_exists(paths, repo_root, &branch_ref).await? {
                return stop(format!("Branch {branch} was not found in your folder."));
            }
            branch_ref
        }
        Apply::Squash { from, to, title } => match squash_onto(paths, team_dir, &base_ref, from, to, title).await? {
            Squashed::Commit(commit) => commit,
            Squashed::Empty => return Ok(Applied::Nothing),
            Squashed::Conflict(files) => {
                return stop(format!(
                    "{now} has changed in {} since this task started, in the same places.",
                    some_names(&files)
                ))
            }
        },
    };

    let standing = local_files_in_the_way(paths, repo_root, &base_ref, &target).await?;
    if !standing.is_empty() {
        return stop(format!(
            "Your folder has local files that would be overwritten by these changes: {}.{}",
            some_names(&standing),
            then("Move or save them first")
        ));
    }
    if let Apply::Squash { .. } = how {
        let local = local_changes_in(paths, repo_root, &base_ref, &target).await?;
        if !local.is_empty() {
            return stop(format!(
                "Your folder has unsaved changes in {}, which these changes also change.",
                some_names(&local)
            ));
        }
    }

    let prefix = commit_prefix(paths, repo_root).await;
    let merged = match how {
        Apply::Merge { message, .. } => git_prefixed(paths, repo_root, &prefix, &["merge", "--no-edit", "--no-verify", "-m", message, &target]).await?,
        Apply::Squash { .. } => paths.git(repo_root, &["merge", "--ff-only", &target]).await?,
    };
    if merged.success {
        if is_git_worktree(paths, team_dir).await {
            match how {
                Apply::Merge { .. } => {
                    let _ = paths.git(team_dir, &["merge", "--ff-only", &base_ref]).await;
                }
                Apply::Squash { .. } => catch_up(paths, team_dir, &base_ref).await,
            }
        }
        return Ok(Applied::Done { commit: rev_parse(paths, repo_root, "HEAD").await?, branch: now });
    }

    let conflicts = conflicted_files(paths, repo_root).await;
    let _ = paths.git(repo_root, &["merge", "--abort"]).await;
    if !conflicts.is_empty() {
        return stop(format!(
            "Could not apply cleanly because {now} also changed: {}.{}",
            conflicts.join(", "),
            then(&format!("Have the team update its changes to match {now}"))
        ));
    }
    let lower = merged.stderr.to_ascii_lowercase();
    if lower.contains("untracked working tree files") || lower.contains("would be overwritten") {
        return stop(format!("Your folder has local files that would be overwritten by these changes.{}", then("Move or save them first")));
    }
    stop(sanitize_git_error(&format!("Could not apply cleanly to {now}."), &merged.stderr))
}

/// Brings what the folder's branch holds now into the channel's worktree, so the next task starts from it and nothing
/// lands twice. One that would not merge cleanly is left as it was.
pub async fn catch_up(paths: &Paths, team_dir: &Path, base_ref: &str) {
    let prefix = commit_prefix(paths, team_dir).await;
    let message = format!("umbratic: bring in {}", base_ref.trim_start_matches("refs/heads/"));
    let merged = git_prefixed(paths, team_dir, &prefix, &["merge", "--no-edit", "--no-verify", "-m", &message, base_ref]).await;
    if !merged.is_ok_and(|out| out.success) {
        let _ = paths.git(team_dir, &["merge", "--abort"]).await;
    }
}

/// How `push_branch_to_remote` went.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Pushed {
    Done,
    /// The folder has no remote to push to.
    NoRemote,
    /// The remote refused it, or could not be reached: why, in plain words.
    Refused(String),
}

/// Pushes `push_refspec` to the remote `remote_branch_hint` goes to, within a minute, saying what went wrong in plain
/// words about `target_label_branch`.
pub async fn push_branch_to_remote(
    paths: &Paths,
    repo_root: &Path,
    remote_branch_hint: &str,
    push_refspec: &str,
    target_label_branch: &str,
) -> Result<Pushed, String> {
    let Some(remote) = detect_remote_name(paths, repo_root, Some(remote_branch_hint)).await? else {
        return Ok(Pushed::NoRemote);
    };
    let label = live_remote_label(paths, repo_root, Some(remote_branch_hint)).await.unwrap_or_else(|| "the remote".to_owned());
    let args = ["push", "-u", &remote, push_refspec];
    Ok(match paths.git_with_timeout(repo_root, &args, Duration::from_secs(60)).await {
        Ok(out) if out.success => Pushed::Done,
        Ok(out) => Pushed::Refused(plain_push_error(&out.stderr, target_label_branch, &label)),
        Err(_) => Pushed::Refused(format!("Uploading to {label} took too long. Check your connection and try again.")),
    })
}

/// What a commit changed: its paths (at most `TaskLanding::MOST_FILES`), how many, and the lines added and taken out.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Changed {
    pub files: Vec<String>,
    pub files_changed: u32,
    pub insertions: u32,
    pub deletions: u32,
}

/// What changed in `dir` from `from` to `to`.
pub async fn changed_between(paths: &Paths, dir: &Path, from: &str, to: &str) -> Result<Changed, String> {
    let numstat = paths.git(dir, &["diff", "--numstat", "-z", "--no-renames", from, to]).await?;
    if !numstat.success {
        return Err(git_err("Could not count the changes", &numstat));
    }
    let mut changed = Changed::default();
    for entry in numstat.stdout.split('\0').filter(|entry| !entry.trim().is_empty()) {
        let mut cols = entry.trim_start_matches('\n').splitn(3, '\t');
        let add = cols.next().and_then(|n| n.parse::<u32>().ok()).unwrap_or(0);
        let del = cols.next().and_then(|n| n.parse::<u32>().ok()).unwrap_or(0);
        let Some(path) = cols.next() else { continue };
        changed.files_changed = changed.files_changed.saturating_add(1);
        changed.insertions = changed.insertions.saturating_add(add);
        changed.deletions = changed.deletions.saturating_add(del);
        if changed.files.len() < crate::model::TaskLanding::MOST_FILES {
            changed.files.push(path.to_owned());
        }
    }
    Ok(changed)
}

/// What `commit` changed, as a unified diff, cut short as a run's diff is.
pub async fn commit_diff(paths: &Paths, repo_root: &Path, commit: &str) -> Result<String, String> {
    let shown = paths.git(repo_root, &["show", "--format=", "--no-color", "--no-ext-diff", "--no-renames", commit]).await?;
    if !shown.success {
        return Err(git_err("Could not show these changes", &shown));
    }
    Ok(truncate_diff(shown.stdout.trim_start().to_owned()))
}

/// Takes the commit `commit` off `branch` again: off the end of the branch while it is still its newest and on no
/// remote, else with a commit that reverts it. The channel's worktree in `team_dir` follows. What git refuses leaves
/// the folder as it was, and the answer says why.
pub async fn undo_landing(paths: &Paths, repo_root: &Path, team_dir: &Path, branch: &str, commit: &str) -> Result<Result<(), String>, String> {
    match folder_branch(paths, repo_root).await {
        Some(now) if now == branch => {}
        Some(now) => return Ok(Err(format!("Your folder is on {now} now. Switch it back to {branch}, then press Undo again."))),
        None => return Ok(Err(format!("Your folder is not on a branch right now. Switch it back to {branch}, then press Undo again."))),
    }
    let head = rev_parse(paths, repo_root, "HEAD").await?;
    let parent = format!("{commit}^");
    let touched = paths.git(repo_root, &["diff", "--name-only", "--no-renames", &parent, commit]).await?;
    let touched: Vec<String> = touched.stdout.lines().filter(|line| !line.is_empty()).map(str::to_owned).collect();
    let remote = paths.git(repo_root, &["branch", "-r", "--contains", commit]).await?;
    let on_remote = remote.success && !remote.stdout.trim().is_empty();
    let local = local_changes_in(paths, repo_root, &parent, commit).await?;
    if !local.is_empty() {
        return Ok(Err(format!("Your folder has unsaved changes in {}. Save or undo them there, then press Undo again.", some_names(&local))));
    }

    let prefix = commit_prefix(paths, repo_root).await;
    if head == commit && !on_remote {
        let reset = paths.git(repo_root, &["reset", "--keep", &parent]).await?;
        if !reset.success {
            return Ok(Err(sanitize_git_error("Could not undo these changes.", &reset.stderr)));
        }
        if is_git_worktree(paths, team_dir).await {
            let reverted = git_prefixed(paths, team_dir, &prefix, &["revert", "--no-edit", commit]).await;
            if !reverted.is_ok_and(|out| out.success) {
                let _ = paths.git(team_dir, &["revert", "--abort"]).await;
            }
        }
        return Ok(Ok(()));
    }

    let reverted = git_prefixed(paths, repo_root, &prefix, &["revert", "--no-edit", commit]).await?;
    if reverted.success {
        if is_git_worktree(paths, team_dir).await {
            catch_up(paths, team_dir, &format!("refs/heads/{branch}")).await;
        }
        return Ok(Ok(()));
    }
    let _ = paths.git(repo_root, &["revert", "--abort"]).await;
    if reverted.stderr.contains("local changes would be overwritten") {
        return Ok(Err("Your folder has changes staged for a commit. Commit or unstage them, then press Undo again.".to_owned()));
    }
    let mut since: Vec<String> = Vec::new();
    if !touched.is_empty() {
        let mut args = vec!["diff", "--name-only", "--no-renames", commit, "HEAD", "--"];
        args.extend(touched.iter().map(String::as_str));
        if let Ok(out) = paths.git(repo_root, &args).await {
            since = out.stdout.lines().filter(|line| !line.is_empty()).map(str::to_owned).collect();
        }
    }
    Ok(Err(if since.is_empty() {
        sanitize_git_error("Could not undo these changes.", &reverted.stderr)
    } else {
        format!("{} changed since, in the same places, so these changes cannot be taken out on their own.", some_names(&since))
    }))
}

/// Pushes `commit` to the folder's remote as the branch `head`, and opens a pull request for it into `base`: with `gh`
/// when it is installed and signed in to the remote's host, else on the page GitHub has for it. The answer is the
/// pull request's address, or the page's; None for a remote that is not on GitHub and no `gh`.
pub async fn open_pull_request(
    paths: &Paths,
    repo_root: &Path,
    base: &str,
    head: &str,
    commit: &str,
    title: &str,
    body: &str,
) -> Result<Result<Option<String>, String>, String> {
    match push_branch_to_remote(paths, repo_root, base, &format!("{commit}:refs/heads/{head}"), head).await? {
        Pushed::Done => {}
        Pushed::NoRemote => return Ok(Err("This folder is not connected to an online repository yet.".to_owned())),
        Pushed::Refused(error) => return Ok(Err(error)),
    }
    let Some(url) = remote_url(paths, repo_root, Some(base)).await else { return Ok(Ok(None)) };
    if let Some((host, path)) = remote_parts(&url).filter(|(host, _)| !host.is_empty()) {
        let signed_in = paths.gh(repo_root, &["auth", "status", "--hostname", &host], Duration::from_secs(15)).await.is_some_and(|out| out.success);
        if signed_in {
            let repo = format!("{host}/{path}");
            let args = ["pr", "create", "--repo", &repo, "--base", base, "--head", head, "--title", title, "--body", body];
            if let Some(out) = paths.gh(repo_root, &args, Duration::from_secs(60)).await {
                let said = format!("{}\n{}", out.stdout, out.stderr);
                if let Some(link) = said.split_whitespace().find(|word| word.starts_with("https://")) {
                    return Ok(Ok(Some(link.trim_end_matches(['.', ',']).to_owned())));
                }
            }
        }
    }
    Ok(Ok(compare_url(&url, base, head)))
}

/// Starts merging `base_branch` into the team's isolated workspace (`team_dir`) so the team can resolve
/// conflicts safely without touching the user's live folder.
pub async fn prepare_conflict_resolution(
    paths: &Paths,
    team_dir: &Path,
    repo_root: &Path,
    base_branch: &str,
    copy_ignored: &[String],
) -> Result<ConflictPrep, String> {
    if !is_git_worktree(paths, team_dir).await {
        return Err("This channel does not have an active workspace yet.".to_owned());
    }
    let base_ref = format!("refs/heads/{base_branch}");
    if !ref_exists(paths, repo_root, &base_ref).await? {
        return Err(format!("The starting branch {base_branch} was not found."));
    }
    snapshot_seat(paths, team_dir, None, "umbratic: save workspace changes", copy_ignored).await?;
    let _ = paths.git(team_dir, &["merge", "--abort"]).await;
    let prefix = commit_prefix(paths, team_dir).await;
    let merged = git_prefixed(paths, team_dir, &prefix, &["merge", "--no-edit", "--no-verify", &base_ref]).await?;
    if merged.success {
        return Ok(ConflictPrep::Clean);
    }
    let files = conflicted_files(paths, team_dir).await;
    if files.is_empty() {
        let _ = paths.git(team_dir, &["merge", "--abort"]).await;
        return Err(sanitize_git_error(
            &format!("Could not prepare {base_branch} changes for conflict resolution."),
            &merged.stderr,
        ));
    }
    Ok(ConflictPrep::NeedsTeam { files })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::ChannelKind;

    async fn setup_repo(dir: &Path, branch: &str) -> Paths {
        let paths = Paths::resolve(false).await;
        std::fs::create_dir_all(dir).unwrap();
        assert!(paths.git(dir, &["init", "-b", branch]).await.unwrap().success);
        assert!(paths.git(dir, &["config", "user.name", "Tester"]).await.unwrap().success);
        assert!(paths.git(dir, &["config", "user.email", "tester@example.com"]).await.unwrap().success);
        // Git for Windows turns line endings into CRLF on checkout unless told otherwise; the tests compare bytes.
        assert!(paths.git(dir, &["config", "core.autocrlf", "false"]).await.unwrap().success);
        std::fs::write(dir.join("README.md"), "hello\n").unwrap();
        std::fs::write(dir.join(".gitignore"), ".env\nnode_modules/\n").unwrap();
        assert!(paths.git(dir, &["add", "."]).await.unwrap().success);
        assert!(paths.git(dir, &["commit", "--no-verify", "-m", "initial"]).await.unwrap().success);
        paths
    }

    /// A channel in `repo` kept in `store`: its id.
    fn channel(store: &Store, repo: &Path, name: &str) -> String {
        let project = store.add_project(name, Some(repo.to_str().unwrap()), &[], "seed", None).unwrap();
        store.add_channel(&project.id, ChannelKind::Channel, name, Some(repo.to_str().unwrap()), None, false).unwrap().id
    }

    #[test]
    fn remote_label_parsing() {
        assert_eq!(parse_remote_label("https://github.com/org/repo.git").as_deref(), Some("GitHub"));
        assert_eq!(parse_remote_label("git@github.com:org/repo.git").as_deref(), Some("GitHub"));
        assert_eq!(parse_remote_label("ssh://git@ssh.github.com:443/org/repo.git").as_deref(), Some("GitHub"));
        assert_eq!(parse_remote_label("https://gitlab.com/org/repo.git").as_deref(), Some("GitLab"));
        assert_eq!(parse_remote_label("git@gitlab.com:org/sub/repo.git").as_deref(), Some("GitLab"));
        assert_eq!(parse_remote_label("https://bitbucket.org/org/repo.git").as_deref(), Some("Bitbucket"));
        assert_eq!(parse_remote_label("https://git.sr.ht/~user/repo").as_deref(), Some("online"));
        assert_eq!(parse_remote_label("/tmp/local-bare.git").as_deref(), Some("online"));
        assert_eq!(parse_remote_label("   "), None);
    }

    #[test]
    fn branch_slug_normalizes_and_bounds() {
        assert_eq!(branch_slug("Login Fix!"), "login-fix");
        assert_eq!(branch_slug("   ---   "), "work");
        assert_eq!(branch_slug("🚀"), "work");
        let long = "a".repeat(60);
        assert_eq!(branch_slug(&long).len(), 40);
    }

    #[tokio::test]
    async fn non_git_and_unborn_repo_fall_back_gracefully() {
        let scratch = tempfile::tempdir().unwrap();
        let plain = scratch.path().join("plain");
        let unborn = scratch.path().join("unborn");
        std::fs::create_dir_all(&plain).unwrap();
        std::fs::create_dir_all(&unborn).unwrap();

        let paths = Paths::resolve(false).await;
        assert!(paths.git(&unborn, &["init"]).await.unwrap().success);

        assert_eq!(inspect_repo(&paths, &plain).await.unwrap(), None);
        assert_eq!(inspect_repo(&paths, &unborn).await.unwrap(), None);
    }

    #[tokio::test]
    async fn lazy_init_copy_ignored_and_branch_collisions() {
        let scratch = tempfile::tempdir().unwrap();
        let data = scratch.path().join("data");
        let repo = scratch.path().join("repo");
        let paths = setup_repo(&repo, "release/1.2").await;
        paths.git(&repo, &["remote", "add", "origin", "https://github.com/acme/demo.git"]).await.unwrap();

        std::fs::write(repo.join(".env"), "SECRET=123\n").unwrap();
        std::fs::write(repo.join(".env.unignored"), "TOKEN=456\n").unwrap();
        std::fs::write(repo.join("huge.env"), vec![b'x'; MAX_COPY_IGNORED_BYTES as usize + 1]).unwrap();
        #[cfg(unix)]
        std::os::unix::fs::symlink(repo.join(".env"), repo.join(".env.link")).unwrap();

        std::fs::create_dir_all(&data).unwrap();
        let store = Store::open(&data.join("umbratic.sqlite")).unwrap();
        let ws1 = channel(&store, &repo, "Login Fix");
        let ws2 = channel(&store, &repo, "Login Fix");

        let info = inspect_repo(&paths, &repo).await.unwrap().unwrap();
        assert_eq!(info.base_branch, "release/1.2");
        assert_eq!(info.remote_label.as_deref(), Some("GitHub"));

        // Read-only run stays lazy without creating a worktree.
        let read_only = ensure_team_worktree(
            &paths,
            &store,
            &data,
            &repo,
            &ws2,
            "Login Fix",
            None,
            None,
            None,
            Access::Read,
            &[".env".into()],
        )
        .await
        .unwrap();
        assert!(read_only.is_none());
        assert!(!team_dir(&data, &ws2).exists());

        // Write-capable run creates `team/`, copies safe ignored files, and skips oversized/symlinks.
        let copy_patterns = vec![".env".into(), ".env.unignored".into(), "huge.env".into(), ".env.link".into()];
        let wt1 = ensure_team_worktree(
            &paths,
            &store,
            &data,
            &repo,
            &ws1,
            "Login Fix",
            None,
            None,
            None,
            Access::Auto,
            &copy_patterns,
        )
        .await
        .unwrap()
        .unwrap();
        assert_eq!(wt1.branch, "umbratic/login-fix");
        assert_eq!(wt1.base_branch, "release/1.2");
        assert_eq!(std::fs::read_to_string(wt1.team_dir.join(".env")).unwrap(), "SECRET=123\n");
        assert_eq!(std::fs::read_to_string(wt1.team_dir.join(".env.unignored")).unwrap(), "TOKEN=456\n");
        assert!(!wt1.team_dir.join("huge.env").exists());
        assert!(!wt1.team_dir.join(".env.link").exists());

        // Second channel with same name allocates suffixed branch.
        let wt2 = ensure_team_worktree(
            &paths,
            &store,
            &data,
            &repo,
            &ws2,
            "Login Fix",
            None,
            None,
            None,
            Access::Auto,
            &copy_patterns,
        )
        .await
        .unwrap()
        .unwrap();
        assert_eq!(wt2.branch, "umbratic/login-fix-2");

        // Snapshotting does not stage/commit untracked copy_ignored files even when not in .gitignore.
        std::fs::write(wt1.team_dir.join("app.txt"), "hi\n").unwrap();
        let snap = snapshot_seat(&paths, &wt1.team_dir, None, "change", &copy_patterns).await.unwrap();
        assert!(snap.committed);
        let show = paths.git(&wt1.team_dir, &["show", "--name-only", "--format=", "HEAD"]).await.unwrap().stdout;
        assert!(show.contains("app.txt"));
        assert!(!show.contains(".env.unignored"));
    }

    #[tokio::test]
    async fn parallel_workers_merge_conflicts_dirty_preserve_and_cleanup() {
        let scratch = tempfile::tempdir().unwrap();
        let data = scratch.path().join("data");
        let repo = scratch.path().join("repo");
        let paths = setup_repo(&repo, "main").await;

        std::fs::create_dir_all(&data).unwrap();
        let store = Store::open(&data.join("umbratic.sqlite")).unwrap();
        let ws = channel(&store, &repo, "Feature");

        let wt = ensure_team_worktree(&paths, &store, &data, &repo, &ws, "Feature", None, None, None, Access::Auto, &[".env".into()])
            .await
            .unwrap()
            .unwrap();

        // Provision worker-1 and worker-2; place a dependency cache in worker-1.
        let w1 = prepare_worker_worktree(&paths, &store, &data, &wt.repo_root, &wt.rel_prefix, &ws, "worker-1", &wt.branch, &[".env".into()])
            .await
            .unwrap();
        let w2 = prepare_worker_worktree(&paths, &store, &data, &wt.repo_root, &wt.rel_prefix, &ws, "worker-2", &wt.branch, &[".env".into()])
            .await
            .unwrap();
        std::fs::create_dir_all(w1.join("node_modules/pkg")).unwrap();
        std::fs::write(w1.join("node_modules/pkg/index.js"), "ok").unwrap();

        // Worker 1 edits README.md and clean-snapshots; worker 2 edits README.md differently to force a conflict.
        std::fs::write(w1.join("README.md"), "from worker 1\n").unwrap();
        std::fs::write(w1.join("extra.txt"), "w1\n").unwrap();
        let r1 = seat_ref(&ws, "worker-1");
        let s1 = snapshot_seat(&paths, &w1, Some(&r1), "w1", &[".env".into()]).await.unwrap();
        assert!(s1.committed);

        std::fs::write(w2.join("README.md"), "from worker 2\n").unwrap();
        let r2 = seat_ref(&ws, "worker-2");
        snapshot_seat(&paths, &w2, Some(&r2), "w2", &[".env".into()]).await.unwrap();

        // User's live folder remains untouched throughout.
        assert_eq!(std::fs::read_to_string(repo.join("README.md")).unwrap(), "hello\n");

        // Merging worker-1 succeeds.
        match merge_worker_into_team(&paths, &wt.team_dir, &w1, &wt.branch, "worker-1", &r1, &[".env".into()])
            .await
            .unwrap()
        {
            MergeOutcome::Merged { .. } => {}
            other => panic!("expected Merged for worker-1, got {other:?}"),
        }
        store.set_seat_state(&ws, "worker-1", SeatState::Clean, None).unwrap();

        // Merging worker-2 hits conflict on README.md; team/ stays clean and conflict markers land in worker-2/.
        match merge_worker_into_team(&paths, &wt.team_dir, &w2, &wt.branch, "worker-2", &r2, &[".env".into()])
            .await
            .unwrap()
        {
            MergeOutcome::Conflict { files } => assert_eq!(files, vec!["README.md".to_owned()]),
            other => panic!("expected Conflict for worker-2, got {other:?}"),
        }
        assert_eq!(std::fs::read_to_string(wt.team_dir.join("README.md")).unwrap(), "from worker 1\n");
        let w2_content = std::fs::read_to_string(w2.join("README.md")).unwrap();
        assert!(w2_content.contains("<<<<<<<"), "expected conflict markers in worker-2:\n{w2_content}");

        // Worker-2 resolves conflict, snapshots (completing merge commit), and retries merge cleanly.
        std::fs::write(w2.join("README.md"), "from worker 1 and 2\n").unwrap();
        snapshot_seat(&paths, &w2, Some(&r2), "resolve conflict", &[".env".into()]).await.unwrap();
        match merge_worker_into_team(&paths, &wt.team_dir, &w2, &wt.branch, "worker-2", &r2, &[".env".into()])
            .await
            .unwrap()
        {
            MergeOutcome::Merged { .. } => {}
            other => panic!("expected Merged after conflict resolution, got {other:?}"),
        }
        assert_eq!(std::fs::read_to_string(wt.team_dir.join("README.md")).unwrap(), "from worker 1 and 2\n");
        assert_eq!(std::fs::read_to_string(repo.join("README.md")).unwrap(), "hello\n");

        // diff_since reports changes, and returns None when there are no diffs against HEAD.
        let diff = diff_since(&paths, &wt.team_dir, &wt.run_base_commit).await.unwrap().unwrap();
        assert_eq!(diff.files_changed, 2);
        let head = rev_parse(&paths, &wt.team_dir, "HEAD").await.unwrap();
        assert_eq!(diff_since(&paths, &wt.team_dir, &head).await.unwrap(), None);

        // Clean worker-1 preserves node_modules while resetting tracked changes and untracked stray files.
        std::fs::write(w1.join("stray.tmp"), "remove me").unwrap();
        prepare_worker_worktree(&paths, &store, &data, &wt.repo_root, &wt.rel_prefix, &ws, "worker-1", &wt.branch, &[".env".into()])
            .await
            .unwrap();
        assert!(w1.join("node_modules/pkg/index.js").is_file());
        assert!(!w1.join("stray.tmp").exists());
        assert_eq!(std::fs::read_to_string(w1.join("README.md")).unwrap(), "from worker 1 and 2\n");

        // Dirty worker-1 preserves edits (QUESTION:/BLOCKED: preservation).
        std::fs::write(w1.join("wip.txt"), "keep wip").unwrap();
        store.set_seat_state(&ws, "worker-1", SeatState::Dirty, None).unwrap();
        prepare_worker_worktree(&paths, &store, &data, &wt.repo_root, &wt.rel_prefix, &ws, "worker-1", &wt.branch, &[".env".into()])
            .await
            .unwrap();
        assert_eq!(std::fs::read_to_string(w1.join("wip.txt")).unwrap(), "keep wip");

        // Cleanup removes worktrees and hidden refs, while keeping unmerged branch.
        cleanup_channel(&paths, &data, &repo, &ws, Some(&wt.branch), Some(&wt.base_branch)).await;
        assert!(!channel_root(&data, &ws).exists());
        assert!(ref_exists(&paths, &repo, &format!("refs/heads/{}", wt.branch)).await.unwrap());
        assert!(!ref_exists(&paths, &repo, &r1).await.unwrap());

        // Once merged into base_branch, cleanup deletes the branch cleanly.
        assert!(paths.git(&repo, &["merge", "--no-verify", &wt.branch]).await.unwrap().success);
        cleanup_channel(&paths, &data, &repo, &ws, Some(&wt.branch), Some(&wt.base_branch)).await;
        assert!(!ref_exists(&paths, &repo, &format!("refs/heads/{}", wt.branch)).await.unwrap());
    }

    #[tokio::test]
    async fn landing_summary_and_apply_to_base_edges() {
        let scratch = tempfile::tempdir().unwrap();
        let data = scratch.path().join("data");
        let repo = scratch.path().join("repo");
        let paths = setup_repo(&repo, "main").await;
        std::fs::create_dir_all(&data).unwrap();
        let store = Store::open(&data.join("umbratic.sqlite")).unwrap();
        let ws = channel(&store, &repo, "Feature");

        let wt = ensure_team_worktree(&paths, &store, &data, &repo, &ws, "Feature", None, None, None, Access::Auto, &[".env".into()])
            .await
            .unwrap()
            .unwrap();

        // Zero ahead commits -> None.
        assert_eq!(landing_summary(&paths, &wt.repo_root, &wt.branch, &wt.base_branch, &wt.base_commit, "run1").await.unwrap(), None);

        // Edit file in team/ and commit.
        std::fs::write(wt.team_dir.join("README.md"), "hello\nworld\n").unwrap();
        std::fs::write(wt.team_dir.join("added.txt"), "one\ntwo\n").unwrap();
        snapshot_seat(&paths, &wt.team_dir, None, "work", &[".env".into()]).await.unwrap();

        let summary = landing_summary(&paths, &wt.repo_root, &wt.branch, &wt.base_branch, &wt.base_commit, "run1")
            .await
            .unwrap()
            .unwrap();
        assert_eq!(summary.status, LandingStatus::Ready);
        assert_eq!(summary.files_changed, 2);
        assert_eq!(summary.insertions, 3);
        assert_eq!(summary.deletions, 0);
        assert_eq!(summary.remote_label, None);

        // Dirty tracked file in repo_root refuses apply cleanly without modifying repo_root.
        std::fs::write(repo.join("README.md"), "dirty host\n").unwrap();
        let merge = Apply::Merge { branch: &wt.branch, message: "umbratic: Feature" };
        let dirty = apply_to_base(&paths, &repo, &wt.team_dir, Some(&wt.base_branch), &[".env".into()], merge).await.unwrap();
        assert!(matches!(&dirty, Applied::Stopped { reason, .. } if reason.contains("unsaved changes")), "{dirty:?}");
        assert!(!repo.join("added.txt").exists());

        // Restore clean tracked state and check detached HEAD refusal.
        assert!(paths.git(&repo, &["checkout", "--", "README.md"]).await.unwrap().success);
        assert!(paths.git(&repo, &["checkout", "--detach", "HEAD"]).await.unwrap().success);
        let detached = apply_to_base(&paths, &repo, &wt.team_dir, Some(&wt.base_branch), &[".env".into()], merge).await.unwrap();
        assert!(matches!(&detached, Applied::Stopped { branch: None, reason } if reason.contains("not on a branch")), "{detached:?}");

        // A folder on another branch than the card names is asked about again, with that branch named: nothing is
        // applied, and the folder stays on the branch it is on.
        assert!(paths.git(&repo, &["checkout", "-b", "feature/next", "main"]).await.unwrap().success);
        let asked = apply_to_base(&paths, &repo, &wt.team_dir, Some(&wt.base_branch), &[".env".into()], merge).await.unwrap();
        assert_eq!(asked, Applied::Moved { now: "feature/next".to_owned() });
        assert!(!repo.join("added.txt").exists());
        assert_eq!(folder_branch(&paths, &repo).await.as_deref(), Some("feature/next"));

        // Applied to the branch the folder is on, which it stays on: main is left as it was.
        let applied = apply_to_base(&paths, &repo, &wt.team_dir, Some("feature/next"), &[".env".into()], merge).await.unwrap();
        assert!(matches!(&applied, Applied::Done { branch, .. } if branch == "feature/next"), "{applied:?}");
        assert_eq!(std::fs::read_to_string(repo.join("added.txt")).unwrap(), "one\ntwo\n");
        assert_eq!(folder_branch(&paths, &repo).await.as_deref(), Some("feature/next"));
        assert!(!paths.git(&repo, &["cat-file", "-e", "main:added.txt"]).await.unwrap().success);

        // Switch back to main and apply cleanly (fast-forward).
        assert!(paths.git(&repo, &["checkout", "main"]).await.unwrap().success);
        let applied = apply_to_base(&paths, &repo, &wt.team_dir, Some(&wt.base_branch), &[".env".into()], merge).await.unwrap();
        assert!(matches!(&applied, Applied::Done { branch, .. } if branch == "main"), "{applied:?}");
        assert_eq!(std::fs::read_to_string(repo.join("added.txt")).unwrap(), "one\ntwo\n");

        // The next run is for the branch the folder is on then, and the channel remembers it.
        let again = |stored: crate::store::StoredChannel| {
            let (paths, store, data, repo, ws) = (&paths, &store, &data, &repo, &ws);
            async move {
                let (branch, base_branch, base_commit) = (stored.branch.as_deref(), stored.base_branch.as_deref(), stored.base_commit.as_deref());
                ensure_team_worktree(paths, store, data, repo, ws, "Feature", branch, base_branch, base_commit, Access::Auto, &[".env".into()])
                    .await
                    .unwrap()
                    .unwrap()
            }
        };
        assert_eq!(store.channel(&ws).unwrap().base_branch.as_deref(), Some("main"));
        assert!(paths.git(&repo, &["checkout", "feature/next"]).await.unwrap().success);
        assert_eq!(again(store.channel(&ws).unwrap()).await.base_branch, "feature/next");
        assert_eq!(store.channel(&ws).unwrap().base_branch.as_deref(), Some("feature/next"));
        // A folder on no branch keeps the one remembered.
        assert!(paths.git(&repo, &["checkout", "--detach", "HEAD"]).await.unwrap().success);
        assert_eq!(again(store.channel(&ws).unwrap()).await.base_branch, "feature/next");
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn snapshot_leaves_out_links_to_outside_the_workspace() {
        use std::os::unix::fs::symlink;
        let scratch = tempfile::tempdir().unwrap();
        let data = scratch.path().join("data");
        let repo = scratch.path().join("repo");
        let paths = setup_repo(&repo, "main").await;
        std::fs::create_dir_all(repo.join("node_modules/pkg")).unwrap();
        std::fs::create_dir_all(&data).unwrap();
        let store = Store::open(&data.join("umbratic.sqlite")).unwrap();
        let ws = channel(&store, &repo, "Links");
        let wt = ensure_team_worktree(&paths, &store, &data, &repo, &ws, "Links", None, None, None, Access::Auto, &[]).await.unwrap().unwrap();

        // The agent borrows the project's dependencies: `node_modules/` in .gitignore does not cover a link.
        symlink(repo.join("node_modules"), wt.team_dir.join("node_modules")).unwrap();
        std::fs::create_dir_all(wt.team_dir.join("sub")).unwrap();
        symlink("../../elsewhere", wt.team_dir.join("sub/up")).unwrap();
        let only_links = snapshot_seat(&paths, &wt.team_dir, None, "links", &[]).await.unwrap();
        assert!(!only_links.committed);

        // Links that stay inside the workspace are the project's own and are kept.
        symlink("README.md", wt.team_dir.join("readme-link")).unwrap();
        symlink("../README.md", wt.team_dir.join("sub/readme-link")).unwrap();
        assert!(snapshot_seat(&paths, &wt.team_dir, None, "links", &[]).await.unwrap().committed);
        let listed = paths.git(&wt.team_dir, &["ls-files"]).await.unwrap().stdout;
        let tracked: Vec<&str> = listed.lines().collect();
        assert_eq!(tracked, vec![".gitignore", "README.md", "readme-link", "sub/readme-link"]);
        assert!(wt.team_dir.join("node_modules").is_symlink());
    }

    #[tokio::test]
    async fn the_persons_own_worktrees_are_left_alone() {
        let scratch = tempfile::tempdir().unwrap();
        let data = scratch.path().join("data");
        let repo = scratch.path().join("repo");
        let paths = setup_repo(&repo, "main").await;
        std::fs::create_dir_all(&data).unwrap();
        let store = Store::open(&data.join("umbratic.sqlite")).unwrap();
        let ws = channel(&store, &repo, "Mine");

        // The person has two worktrees of their own. One is away, as on a drive that is not plugged in; the other
        // holds work that is not saved yet.
        let away = scratch.path().join("away");
        let here = scratch.path().join("here");
        assert!(paths.git(&repo, &["worktree", "add", "-b", "away", away.to_str().unwrap()]).await.unwrap().success);
        assert!(paths.git(&repo, &["worktree", "add", "-b", "here", here.to_str().unwrap()]).await.unwrap().success);
        std::fs::remove_dir_all(&away).unwrap();
        std::fs::write(here.join("unsaved.txt"), "mine\n").unwrap();
        async fn listed(paths: &Paths, repo: &Path) -> String {
            paths.git(repo, &["worktree", "list", "--porcelain"]).await.unwrap().stdout
        }
        let theirs = |list: &str| list.lines().filter(|line| line.starts_with("worktree ") && (line.ends_with("/away") || line.ends_with("/here"))).count();

        // A workspace of Umbratic's whose folder was lost is made anew, and one is removed with its channel.
        let wt = ensure_team_worktree(&paths, &store, &data, &repo, &ws, "Mine", None, None, None, Access::Auto, &[]).await.unwrap().unwrap();
        std::fs::remove_dir_all(&wt.team_dir).unwrap();
        let again =
            ensure_team_worktree(&paths, &store, &data, &repo, &ws, "Mine", Some(&wt.branch), Some(&wt.base_branch), Some(&wt.base_commit), Access::Auto, &[])
                .await
                .unwrap()
                .unwrap();
        assert!(is_git_worktree(&paths, &again.team_dir).await);
        assert_eq!(again.branch, wt.branch);
        prepare_worker_worktree(&paths, &store, &data, &repo, Path::new(""), &ws, "worker-1", &wt.branch, &[]).await.unwrap();
        assert_eq!(theirs(&listed(&paths, &repo).await), 2);

        cleanup_channel(&paths, &data, &repo, &ws, Some(&wt.branch), Some(&wt.base_branch)).await;
        let after = listed(&paths, &repo).await;
        assert!(!after.contains("/worktrees/"), "{after}");
        assert_eq!(theirs(&after), 2, "{after}");
        assert_eq!(std::fs::read_to_string(here.join("unsaved.txt")).unwrap(), "mine\n");

        // An id that leads out of Umbratic's own folder, here to where the person's worktree is, removes nothing.
        cleanup_channel(&paths, &data, &repo, scratch.path().to_str().unwrap(), None, None).await;
        cleanup_channel(&paths, &data, &repo, "..", None, None).await;
        cleanup_channel(&paths, &data, &repo, "", None, None).await;
        assert_eq!(theirs(&listed(&paths, &repo).await), 2);
        assert_eq!(std::fs::read_to_string(here.join("unsaved.txt")).unwrap(), "mine\n");
        assert!(data.join("umbratic.sqlite").is_file());
    }

    #[tokio::test]
    async fn apply_keeps_ignored_local_files() {
        let scratch = tempfile::tempdir().unwrap();
        let data = scratch.path().join("data");
        let repo = scratch.path().join("repo");
        let paths = setup_repo(&repo, "main").await;
        std::fs::create_dir_all(&data).unwrap();
        let store = Store::open(&data.join("umbratic.sqlite")).unwrap();
        let ws = channel(&store, &repo, "Local");
        let wt = ensure_team_worktree(&paths, &store, &data, &repo, &ws, "Local", None, None, None, Access::Auto, &[]).await.unwrap().unwrap();

        // The person's folder holds what .gitignore keeps out of git: installed dependencies and a local secret.
        std::fs::create_dir_all(repo.join("node_modules/pkg")).unwrap();
        std::fs::write(repo.join("node_modules/pkg/index.js"), "installed").unwrap();
        std::fs::write(repo.join(".env"), "SECRET=mine\n").unwrap();

        // The channel's branch carries a file at each of those places.
        std::fs::write(wt.team_dir.join("node_modules"), "a file where the folder is\n").unwrap();
        std::fs::write(wt.team_dir.join(".env"), "SECRET=theirs\n").unwrap();
        std::fs::write(wt.team_dir.join("added.txt"), "one\n").unwrap();
        assert!(paths.git(&wt.team_dir, &["add", "-f", ".env"]).await.unwrap().success);
        snapshot_seat(&paths, &wt.team_dir, None, "work", &[]).await.unwrap();
        let merge = Apply::Merge { branch: &wt.branch, message: "umbratic: Local" };
        let head = rev_parse(&paths, &repo, "HEAD").await.unwrap();

        let kept = |repo: &Path| {
            assert_eq!(std::fs::read_to_string(repo.join("node_modules/pkg/index.js")).unwrap(), "installed");
            assert_eq!(std::fs::read_to_string(repo.join(".env")).unwrap(), "SECRET=mine\n");
            assert!(!repo.join("added.txt").exists());
        };

        // A fast-forward would replace both without a word: Apply stops and names them.
        let stopped = apply_to_base(&paths, &repo, &wt.team_dir, Some(&wt.base_branch), &[], merge).await.unwrap();
        let Applied::Stopped { reason: error, .. } = &stopped else { panic!("{stopped:?}") };
        assert!(error.contains("local files") && error.contains("node_modules") && error.contains(".env"), "{error}");
        assert_eq!(rev_parse(&paths, &repo, "HEAD").await.unwrap(), head);
        kept(&repo);

        // So would a real merge, once the starting branch has moved on.
        std::fs::write(repo.join("README.md"), "hello\nagain\n").unwrap();
        assert!(paths.git(&repo, &["commit", "--no-verify", "-am", "host commit"]).await.unwrap().success);
        let stopped = apply_to_base(&paths, &repo, &wt.team_dir, Some(&wt.base_branch), &[], merge).await.unwrap();
        assert!(matches!(stopped, Applied::Stopped { .. }), "{stopped:?}");
        kept(&repo);

        // With them moved out of the way, the same Apply goes through.
        std::fs::remove_dir_all(repo.join("node_modules")).unwrap();
        std::fs::remove_file(repo.join(".env")).unwrap();
        let applied = apply_to_base(&paths, &repo, &wt.team_dir, Some(&wt.base_branch), &[], merge).await.unwrap();
        assert!(matches!(applied, Applied::Done { .. }), "{applied:?}");
        assert_eq!(std::fs::read_to_string(repo.join("added.txt")).unwrap(), "one\n");
        assert_eq!(std::fs::read_to_string(repo.join(".env")).unwrap(), "SECRET=theirs\n");
    }

    #[tokio::test]
    async fn push_branch_and_prepare_conflict_resolution_with_bare_remote() {
        let scratch = tempfile::tempdir().unwrap();
        let data = scratch.path().join("data");
        let repo = scratch.path().join("repo");
        let bare = scratch.path().join("remote.git");
        let paths = setup_repo(&repo, "release/1.2").await;
        assert!(paths.git(scratch.path(), &["init", "--bare", bare.to_str().unwrap()]).await.unwrap().success);
        assert!(paths.git(&repo, &["remote", "add", "origin", bare.to_str().unwrap()]).await.unwrap().success);
        assert!(paths.git(&repo, &["push", "-u", "origin", "release/1.2"]).await.unwrap().success);

        std::fs::create_dir_all(&data).unwrap();
        let store = Store::open(&data.join("umbratic.sqlite")).unwrap();
        let ws = channel(&store, &repo, "ConflictFeature");

        let wt = ensure_team_worktree(&paths, &store, &data, &repo, &ws, "ConflictFeature", None, None, None, Access::Auto, &[".env".into()])
            .await
            .unwrap()
            .unwrap();

        // Advance both repo (release/1.2) and team/ on README.md to force a divergent conflict.
        std::fs::write(repo.join("README.md"), "host upstream change\n").unwrap();
        assert!(paths.git(&repo, &["add", "README.md"]).await.unwrap().success);
        assert!(paths.git(&repo, &["commit", "--no-verify", "-m", "host commit"]).await.unwrap().success);

        std::fs::write(wt.team_dir.join("README.md"), "team conflicting change\n").unwrap();
        snapshot_seat(&paths, &wt.team_dir, None, "team edit", &[".env".into()]).await.unwrap();

        let summary = landing_summary(&paths, &repo, &wt.branch, &wt.base_branch, &wt.base_commit, "run2")
            .await
            .unwrap()
            .unwrap();
        assert_eq!(summary.remote_label.as_deref(), Some("online"));

        // Apply hits conflict and aborts cleanly so repo keeps host content without markers.
        let merge = Apply::Merge { branch: &wt.branch, message: "umbratic: ConflictFeature" };
        let conflicted = apply_to_base(&paths, &repo, &wt.team_dir, Some(&wt.base_branch), &[".env".into()], merge).await.unwrap();
        let Applied::Stopped { reason, .. } = &conflicted else { panic!("{conflicted:?}") };
        assert!(reason.contains("README.md"));
        assert!(!reason.to_ascii_lowercase().contains("origin"));
        assert!(!reason.to_ascii_lowercase().contains("worktree"));
        assert_eq!(std::fs::read_to_string(repo.join("README.md")).unwrap(), "host upstream change\n");

        // prepare_conflict_resolution puts markers in team_dir while leaving repo untouched.
        match prepare_conflict_resolution(&paths, &wt.team_dir, &repo, &wt.base_branch, &[".env".into()]).await.unwrap() {
            ConflictPrep::NeedsTeam { files } => assert_eq!(files, vec!["README.md".to_owned()]),
            other => panic!("expected NeedsTeam, got {other:?}"),
        }
        assert!(std::fs::read_to_string(wt.team_dir.join("README.md")).unwrap().contains("<<<<<<<"));
        assert_eq!(std::fs::read_to_string(repo.join("README.md")).unwrap(), "host upstream change\n");

        // Resolve conflict in team_dir, snapshot to complete merge, and apply_to_base succeeds!
        std::fs::write(wt.team_dir.join("README.md"), "combined clean change\n").unwrap();
        snapshot_seat(&paths, &wt.team_dir, None, "resolve conflict", &[".env".into()]).await.unwrap();
        let applied = apply_to_base(&paths, &repo, &wt.team_dir, Some(&wt.base_branch), &[".env".into()], merge).await.unwrap();
        assert!(matches!(applied, Applied::Done { .. }), "{applied:?}");
        assert_eq!(std::fs::read_to_string(repo.join("README.md")).unwrap(), "combined clean change\n");

        // Clean push to bare remote -> AppliedPushed.
        let pushed = push_branch_to_remote(&paths, &repo, &wt.base_branch, "refs/heads/release/1.2", &wt.base_branch).await.unwrap();
        assert_eq!(pushed, Pushed::Done);

        // Protected-branch pre-receive hook blocks release/1.2 while allowing umbratic/*.
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let hook = bare.join("hooks/pre-receive");
            std::fs::write(
                &hook,
                "#!/bin/sh\nwhile read old new ref; do\n  case \"$ref\" in refs/heads/release/1.2) echo 'protected branch' >&2; exit 1 ;; esac\ndone\n",
            )
            .unwrap();
            std::fs::set_permissions(&hook, std::fs::Permissions::from_mode(0o755)).unwrap();

            std::fs::write(repo.join("README.md"), "another local commit\n").unwrap();
            assert!(paths.git(&repo, &["add", "README.md"]).await.unwrap().success);
            assert!(paths.git(&repo, &["commit", "--no-verify", "-m", "second commit"]).await.unwrap().success);

            let blocked = push_branch_to_remote(&paths, &repo, &wt.base_branch, "refs/heads/release/1.2", &wt.base_branch).await.unwrap();
            let Pushed::Refused(msg) = &blocked else { panic!("{blocked:?}") };
            assert!(!msg.to_ascii_lowercase().contains("origin"), "{msg}");
            assert!(!msg.to_ascii_lowercase().contains("worktree"), "{msg}");

            // Pushing the separate channel branch succeeds!
            let spec = format!("refs/heads/{0}:refs/heads/{0}", wt.branch);
            let branch_pushed = push_branch_to_remote(&paths, &repo, &wt.base_branch, &spec, &wt.branch).await.unwrap();
            assert_eq!(branch_pushed, Pushed::Done);
        }
    }

    async fn git_ok(paths: &Paths, dir: &Path, args: &[&str]) -> String {
        let out = paths.git(dir, args).await.unwrap();
        assert!(out.success, "git {args:?}: {}", out.stderr);
        out.stdout.trim().to_owned()
    }

    /// A channel's worktree in `repo`, with `change` made in it as one task's work: the range it landed in.
    async fn task_work(paths: &Paths, team_dir: &Path, change: impl FnOnce(&Path)) -> (String, String) {
        let from = rev_parse(paths, team_dir, "HEAD").await.unwrap();
        change(team_dir);
        snapshot_seat(paths, team_dir, None, "umbratic: worker-1 work", &[]).await.unwrap();
        (from, rev_parse(paths, team_dir, "HEAD").await.unwrap())
    }

    async fn squash(paths: &Paths, repo: &Path, team_dir: &Path, range: &(String, String), title: &str) -> Applied {
        apply_to_base(paths, repo, team_dir, None, &[], Apply::Squash { from: &range.0, to: &range.1, title }).await.unwrap()
    }

    /// A task's work lands on the folder's branch as one commit named for it, past the person's own edits in other
    /// files; the next task's lands on top without bringing the first again. What git would refuse changes nothing.
    #[tokio::test]
    async fn a_task_lands_as_one_commit_and_the_next_builds_on_it() {
        let scratch = tempfile::tempdir().unwrap();
        let data = scratch.path().join("data");
        let repo = scratch.path().join("repo");
        let paths = setup_repo(&repo, "main").await;
        std::fs::write(repo.join("notes.txt"), "one\ntwo\nthree\n").unwrap();
        git_ok(&paths, &repo, &["add", "."]).await;
        git_ok(&paths, &repo, &["commit", "--no-verify", "-m", "notes"]).await;
        std::fs::create_dir_all(&data).unwrap();
        let store = Store::open(&data.join("umbratic.sqlite")).unwrap();
        let ws = channel(&store, &repo, "Land");
        let wt = ensure_team_worktree(&paths, &store, &data, &repo, &ws, "Land", None, None, None, Access::Auto, &[]).await.unwrap().unwrap();
        let start = rev_parse(&paths, &repo, "HEAD").await.unwrap();

        // Two commits of work, and the person's own unsaved edit and new file elsewhere.
        let first = {
            let from = rev_parse(&paths, &wt.team_dir, "HEAD").await.unwrap();
            std::fs::write(wt.team_dir.join("added.txt"), "a\n").unwrap();
            snapshot_seat(&paths, &wt.team_dir, None, "umbratic: worker-1 work", &[]).await.unwrap();
            std::fs::write(wt.team_dir.join("added.txt"), "a\nb\n").unwrap();
            snapshot_seat(&paths, &wt.team_dir, None, "umbratic: worker-2 work", &[]).await.unwrap();
            (from, rev_parse(&paths, &wt.team_dir, "HEAD").await.unwrap())
        };
        std::fs::write(repo.join("README.md"), "hello\nmine\n").unwrap();
        std::fs::write(repo.join("scratch.txt"), "draft\n").unwrap();

        let Applied::Done { branch, commit } = squash(&paths, &repo, &wt.team_dir, &first, "Add the list").await else { panic!() };
        assert_eq!(branch, "main");
        assert_eq!(git_ok(&paths, &repo, &["rev-parse", "main~1"]).await, start);
        assert_eq!(git_ok(&paths, &repo, &["log", "-1", "--format=%s", &commit]).await, "Add the list");
        assert_eq!(git_ok(&paths, &repo, &["symbolic-ref", "--short", "HEAD"]).await, "main");
        assert_eq!(std::fs::read_to_string(repo.join("added.txt")).unwrap(), "a\nb\n");
        assert_eq!(std::fs::read_to_string(repo.join("README.md")).unwrap(), "hello\nmine\n");
        assert_eq!(std::fs::read_to_string(repo.join("scratch.txt")).unwrap(), "draft\n");
        let changed = changed_between(&paths, &repo, &format!("{commit}^"), &commit).await.unwrap();
        assert_eq!(changed, Changed { files: vec!["added.txt".to_owned()], files_changed: 1, insertions: 2, deletions: 0 });
        assert!(commit_diff(&paths, &repo, &commit).await.unwrap().contains("+++ b/added.txt"));
        // The channel's worktree is back on its branch, with the folder's branch in it.
        assert_eq!(git_ok(&paths, &wt.team_dir, &["symbolic-ref", "--short", "HEAD"]).await, wt.branch);
        assert!(paths.git(&wt.team_dir, &["merge-base", "--is-ancestor", &commit, "HEAD"]).await.unwrap().success);

        // The next task lands on top of it, with only its own change.
        let second = task_work(&paths, &wt.team_dir, |dir| std::fs::write(dir.join("notes.txt"), "one\ntwo\nthree\nfour\n").unwrap()).await;
        let Applied::Done { commit: next, .. } = squash(&paths, &repo, &wt.team_dir, &second, "Add four").await else { panic!() };
        assert_eq!(git_ok(&paths, &repo, &["rev-parse", "main~1"]).await, commit);
        let changed = changed_between(&paths, &repo, &format!("{next}^"), &next).await.unwrap();
        assert_eq!(changed.files, ["notes.txt"]);
        // A range already landed brings nothing.
        assert_eq!(squash(&paths, &repo, &wt.team_dir, &second, "Add four").await, Applied::Nothing);

        // The person's unsaved edit in a file the task changes too: nothing changes, and the file is named.
        let third = task_work(&paths, &wt.team_dir, |dir| std::fs::write(dir.join("README.md"), "hello\nteam\n").unwrap()).await;
        let head = rev_parse(&paths, &repo, "HEAD").await.unwrap();
        let Applied::Stopped { branch, reason } = squash(&paths, &repo, &wt.team_dir, &third, "Greet").await else { panic!() };
        assert_eq!(branch.as_deref(), Some("main"));
        assert_eq!(reason, "Your folder has unsaved changes in README.md, which these changes also change.");
        assert_eq!(rev_parse(&paths, &repo, "HEAD").await.unwrap(), head);
        assert_eq!(std::fs::read_to_string(repo.join("README.md")).unwrap(), "hello\nmine\n");

        // A new file of the person's where the task adds one.
        std::fs::write(repo.join("README.md"), "hello\n").unwrap();
        let fourth = task_work(&paths, &wt.team_dir, |dir| std::fs::write(dir.join("scratch.txt"), "theirs\n").unwrap()).await;
        let range = (third.0.clone(), fourth.1.clone());
        let Applied::Stopped { reason, .. } = squash(&paths, &repo, &wt.team_dir, &range, "Greet").await else { panic!() };
        assert!(reason.contains("local files") && reason.contains("scratch.txt"), "{reason}");
        assert_eq!(std::fs::read_to_string(repo.join("scratch.txt")).unwrap(), "draft\n");

        // The branch changed the same lines since: no conflict markers anywhere, and the worktree is as it was.
        std::fs::remove_file(repo.join("scratch.txt")).unwrap();
        std::fs::write(repo.join("README.md"), "hello\nhost\n").unwrap();
        git_ok(&paths, &repo, &["commit", "--no-verify", "-am", "host"]).await;
        let team_head = rev_parse(&paths, &wt.team_dir, "HEAD").await.unwrap();
        let Applied::Stopped { reason, .. } = squash(&paths, &repo, &wt.team_dir, &range, "Greet").await else { panic!() };
        assert!(reason.starts_with("main has changed in README.md since this task started"), "{reason}");
        assert_eq!(std::fs::read_to_string(repo.join("README.md")).unwrap(), "hello\nhost\n");
        assert_eq!(rev_parse(&paths, &wt.team_dir, "HEAD").await.unwrap(), team_head);
        assert_eq!(git_ok(&paths, &wt.team_dir, &["status", "--porcelain"]).await, "");

        // Once the lead merged that work by hand, the task has nothing left to land.
        git_ok(&paths, &repo, &["merge", "--no-verify", "--no-edit", "-X", "ours", &range.1]).await;
        assert_eq!(squash(&paths, &repo, &wt.team_dir, &range, "Greet").await, Applied::Nothing);

        // A folder on no branch.
        git_ok(&paths, &repo, &["checkout", "--detach", "HEAD"]).await;
        let Applied::Stopped { branch: None, reason } = squash(&paths, &repo, &wt.team_dir, &range, "Greet").await else { panic!() };
        assert!(reason.contains("not on a branch"), "{reason}");
    }

    /// Undo takes a landed commit off the end of the branch while it is the newest and on no remote, else reverts it;
    /// it refuses, changing nothing, once the same lines changed since.
    #[tokio::test]
    async fn undo_resets_reverts_or_says_why_not() {
        let scratch = tempfile::tempdir().unwrap();
        let data = scratch.path().join("data");
        let repo = scratch.path().join("repo");
        let bare = scratch.path().join("remote.git");
        let paths = setup_repo(&repo, "main").await;
        git_ok(&paths, scratch.path(), &["init", "--bare", bare.to_str().unwrap()]).await;
        git_ok(&paths, &repo, &["remote", "add", "origin", bare.to_str().unwrap()]).await;
        git_ok(&paths, &repo, &["push", "-u", "origin", "main"]).await;
        std::fs::create_dir_all(&data).unwrap();
        let store = Store::open(&data.join("umbratic.sqlite")).unwrap();
        let ws = channel(&store, &repo, "Undo");
        let wt = ensure_team_worktree(&paths, &store, &data, &repo, &ws, "Undo", None, None, None, Access::Auto, &[]).await.unwrap().unwrap();
        let start = rev_parse(&paths, &repo, "HEAD").await.unwrap();

        // Newest and on no remote: off the end of the branch, the person's other edits kept.
        let range = task_work(&paths, &wt.team_dir, |dir| std::fs::write(dir.join("a.txt"), "a\n").unwrap()).await;
        let Applied::Done { commit, .. } = squash(&paths, &repo, &wt.team_dir, &range, "Add a").await else { panic!() };
        std::fs::write(repo.join("README.md"), "hello\nmine\n").unwrap();
        // An unsaved edit of the same file stops it.
        std::fs::write(repo.join("a.txt"), "a\nmine\n").unwrap();
        let refused = undo_landing(&paths, &repo, &wt.team_dir, "main", &commit).await.unwrap().unwrap_err();
        assert_eq!(refused, "Your folder has unsaved changes in a.txt. Save or undo them there, then press Undo again.");
        std::fs::write(repo.join("a.txt"), "a\n").unwrap();
        assert_eq!(undo_landing(&paths, &repo, &wt.team_dir, "main", &commit).await.unwrap(), Ok(()));
        assert_eq!(rev_parse(&paths, &repo, "HEAD").await.unwrap(), start);
        assert!(!repo.join("a.txt").exists());
        assert_eq!(std::fs::read_to_string(repo.join("README.md")).unwrap(), "hello\nmine\n");
        assert!(!wt.team_dir.join("a.txt").exists());

        // On the remote already: reverted with a commit of its own.
        let range = task_work(&paths, &wt.team_dir, |dir| std::fs::write(dir.join("b.txt"), "b\n").unwrap()).await;
        let Applied::Done { commit, .. } = squash(&paths, &repo, &wt.team_dir, &range, "Add b").await else { panic!() };
        assert_eq!(push_branch_to_remote(&paths, &repo, "main", "refs/heads/main", "main").await.unwrap(), Pushed::Done);
        assert_eq!(git_ok(&paths, &bare, &["rev-parse", "main"]).await, commit);
        assert_eq!(undo_landing(&paths, &repo, &wt.team_dir, "main", &commit).await.unwrap(), Ok(()));
        assert_eq!(git_ok(&paths, &repo, &["rev-parse", "HEAD~1"]).await, commit);
        assert!(!repo.join("b.txt").exists());
        assert_eq!(std::fs::read_to_string(repo.join("README.md")).unwrap(), "hello\nmine\n");

        // Changed since in the same lines: refused, with the file named, and nothing changed.
        let range = task_work(&paths, &wt.team_dir, |dir| std::fs::write(dir.join("c.txt"), "c\n").unwrap()).await;
        let Applied::Done { commit, .. } = squash(&paths, &repo, &wt.team_dir, &range, "Add c").await else { panic!() };
        std::fs::write(repo.join("c.txt"), "c, edited\n").unwrap();
        git_ok(&paths, &repo, &["commit", "--no-verify", "-m", "edit c", "c.txt"]).await;
        let head = rev_parse(&paths, &repo, "HEAD").await.unwrap();
        let refused = undo_landing(&paths, &repo, &wt.team_dir, "main", &commit).await.unwrap().unwrap_err();
        assert_eq!(refused, "c.txt changed since, in the same places, so these changes cannot be taken out on their own.");
        assert_eq!(rev_parse(&paths, &repo, "HEAD").await.unwrap(), head);
        assert_eq!(std::fs::read_to_string(repo.join("c.txt")).unwrap(), "c, edited\n");
        assert_eq!(git_ok(&paths, &repo, &["status", "--porcelain", "--untracked-files=no"]).await, "M README.md");
    }

    /// Stand-ins for git and gh in a folder of their own: gh says `auth` with `auth_code`, and prints a pull
    /// request's address for `pr create`. What gh was asked goes to `gh.log` beside it.
    #[cfg(unix)]
    async fn stand_ins(dir: &Path, auth_code: u8) -> Paths {
        use std::os::unix::fs::PermissionsExt;
        let real = Paths::resolve(false).await.find("git").unwrap();
        std::fs::create_dir_all(dir).unwrap();
        let log = dir.join("gh.log");
        let scripts = [
            ("git", format!("#!/bin/sh\nexec '{}' \"$@\"\n", real.display())),
            (
                "gh",
                format!(
                    "#!/bin/sh\necho \"$@\" >> '{}'\ncase \"$1\" in\n  auth) exit {auth_code} ;;\n  pr) echo 'https://github.com/acme/demo/pull/7' ;;\nesac\n",
                    log.display()
                ),
            ),
        ];
        for (name, body) in scripts {
            std::fs::write(dir.join(name), body).unwrap();
            std::fs::set_permissions(dir.join(name), std::fs::Permissions::from_mode(0o755)).unwrap();
        }
        Paths::within(vec![dir.to_path_buf()])
    }

    /// Open PR pushes the commit as a branch of its own, and gives gh's pull request when gh is signed in, else
    /// GitHub's page for one, else nothing for a remote elsewhere.
    #[cfg(unix)]
    #[tokio::test]
    async fn open_pull_request_with_and_without_gh() {
        let scratch = tempfile::tempdir().unwrap();
        let repo = scratch.path().join("repo");
        let bare = scratch.path().join("remote.git");
        let real = setup_repo(&repo, "main").await;
        git_ok(&real, scratch.path(), &["init", "--bare", bare.to_str().unwrap()]).await;
        // Fetched from GitHub's address, pushed to the folder beside it.
        git_ok(&real, &repo, &["remote", "add", "origin", "https://github.com/acme/demo.git"]).await;
        git_ok(&real, &repo, &["config", "remote.origin.pushurl", bare.to_str().unwrap()]).await;
        std::fs::write(repo.join("a.txt"), "a\n").unwrap();
        git_ok(&real, &repo, &["add", "."]).await;
        git_ok(&real, &repo, &["commit", "--no-verify", "-m", "Add a"]).await;
        let commit = rev_parse(&real, &repo, "HEAD").await.unwrap();
        let open = |paths: Paths, head: &'static str| {
            let (repo, commit) = (repo.clone(), commit.clone());
            async move { open_pull_request(&paths, &repo, "main", head, &commit, "Add a", "Please add a.").await.unwrap() }
        };

        // No gh at all.
        let none = scratch.path().join("none");
        let paths = stand_ins(&none, 1).await;
        std::fs::remove_file(none.join("gh")).unwrap();
        assert_eq!(open(paths, "umbratic/land/task-1").await, Ok(Some("https://github.com/acme/demo/compare/main...umbratic/land/task-1?expand=1".to_owned())));
        assert_eq!(git_ok(&real, &bare, &["rev-parse", "umbratic/land/task-1"]).await, commit);
        assert!(!real.git(&repo, &["rev-parse", "--verify", "refs/heads/umbratic/land/task-1"]).await.unwrap().success);

        // gh not signed in: the same page, and gh asked nothing else.
        let out = scratch.path().join("out");
        assert_eq!(open(stand_ins(&out, 1).await, "umbratic/land/task-2").await, Ok(Some("https://github.com/acme/demo/compare/main...umbratic/land/task-2?expand=1".to_owned())));
        assert_eq!(std::fs::read_to_string(out.join("gh.log")).unwrap(), "auth status --hostname github.com\n");

        // gh signed in: its pull request.
        let signed = scratch.path().join("in");
        assert_eq!(open(stand_ins(&signed, 0).await, "umbratic/land/task-3").await, Ok(Some("https://github.com/acme/demo/pull/7".to_owned())));
        let asked = std::fs::read_to_string(signed.join("gh.log")).unwrap();
        assert!(asked.ends_with("pr create --repo github.com/acme/demo --base main --head umbratic/land/task-3 --title Add a --body Please add a.\n"), "{asked}");

        // A remote that is not on GitHub has no page for it.
        git_ok(&real, &repo, &["remote", "set-url", "origin", "https://git.example.com/acme/demo.git"]).await;
        git_ok(&real, &repo, &["config", "remote.origin.pushurl", bare.to_str().unwrap()]).await;
        assert_eq!(open(stand_ins(&scratch.path().join("other"), 1).await, "umbratic/land/task-4").await, Ok(None));
        assert_eq!(remote_place("https://git.example.com/acme/demo.git").as_deref(), Some("git.example.com/acme/demo"));
        assert_eq!(remote_place("git@github.com:acme/demo.git").as_deref(), Some("github.com/acme/demo"));
        assert_eq!(remote_place(bare.to_str().unwrap()).as_deref(), Some("remote"));
    }
}
