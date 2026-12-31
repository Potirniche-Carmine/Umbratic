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
use crate::store::{SeatState, Store, StoredChannel};

pub const TEAM_SEAT: &str = "team";
pub const MAX_COPY_IGNORED_BYTES: u64 = 256 * 1024;
const MAX_DIFF_CHARS: usize = 24_000;
const MAX_FS_ENTRIES: usize = 5_000;
const MAX_FS_DEPTH: usize = 10;
const QUICK_GIT: Duration = Duration::from_secs(5);

/// Dependency caches and build directories preserved across `git clean -fd` inside persistent worker seats.
const PRESERVED_CACHES: &[&str] =
    &["node_modules", "target", ".venv", "venv", ".next", ".nuxt", "dist", "build", ".turbo", ".cache", "Pods", "vendor", "__pycache__", ".gradle"];
const WALK_SKIP_DIRS: &[&str] = &[".git", "node_modules", "target", "dist", "build", ".next", ".venv", "__pycache__", "vendor"];

pub struct Worktrees<'a> {
    pub paths: &'a Paths,
    pub store: &'a Store,
    pub data_dir: &'a Path,
}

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
    Git { head: Option<String>, fingerprint: u64 },
    Fs(Vec<(String, u64, u128)>),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ConflictPrep {
    Clean,
    NeedsTeam { files: Vec<String> },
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

/// How `push_branch_to_remote` went.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Pushed {
    Done,
    /// The folder has no remote to push to.
    NoRemote,
    /// The remote refused it, or could not be reached: why, in plain words.
    Refused(String),
}

/// What a commit changed: its paths (at most `TaskLanding::MOST_FILES`), how many, and the lines added and taken out.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Changed {
    pub files: Vec<String>,
    pub files_changed: u32,
    pub insertions: u32,
    pub deletions: u32,
}

enum MergeAttempt {
    Clean,
    Conflict(Vec<String>),
    Failed(GitOutput),
}

/// Typed runner for git commands in one directory.
#[derive(Clone, Copy)]
struct Git<'a> {
    paths: &'a Paths,
    dir: &'a Path,
}

impl<'a> Git<'a> {
    fn new(paths: &'a Paths, dir: &'a Path) -> Self {
        Self { paths, dir }
    }

    async fn raw(self, args: &[&str]) -> Result<GitOutput, String> {
        self.paths.git(self.dir, args).await
    }

    async fn run(self, args: &[&str], context: &str) -> Result<String, String> {
        let out = self.raw(args).await?;
        if !out.success {
            return Err(git_err(context, &out));
        }
        Ok(out.stdout)
    }

    async fn ok(self, args: &[&str]) -> bool {
        self.raw(args).await.is_ok_and(|out| out.success)
    }

    async fn trimmed(self, args: &[&str]) -> Option<String> {
        let out = self.raw(args).await.ok()?;
        let text = out.stdout.trim();
        (out.success && !text.is_empty()).then(|| text.to_owned())
    }

    async fn quick(self, args: &[&str]) -> Option<String> {
        let out = self.paths.git_with_timeout(self.dir, args, QUICK_GIT).await.ok()?;
        out.success.then(|| out.stdout.trim().to_owned())
    }

    async fn quick_count(self, args: &[&str]) -> u32 {
        self.quick(args).await.and_then(|text| text.parse().ok()).unwrap_or(0)
    }

    async fn rev_parse(self, rev: &str) -> Result<String, String> {
        Ok(self.run(&["rev-parse", "--verify", rev], &format!("Could not resolve git revision `{rev}`")).await?.trim().to_owned())
    }

    async fn ref_exists(self, full_ref: &str) -> Result<bool, String> {
        Ok(self.raw(&["show-ref", "--verify", "--quiet", full_ref]).await?.success)
    }

    async fn is_worktree(self) -> bool {
        self.dir.is_dir() && self.trimmed(&["rev-parse", "--is-inside-work-tree"]).await.as_deref() == Some("true")
    }

    async fn head_branch(self) -> Option<String> {
        self.trimmed(&["symbolic-ref", "--quiet", "--short", "HEAD"]).await
    }

    async fn toplevel(self) -> Option<PathBuf> {
        self.dir.is_dir().then_some(())?;
        self.trimmed(&["rev-parse", "--show-toplevel"]).await.map(PathBuf::from).filter(|p| p.is_dir())
    }

    async fn with_identity(self, rest: &[&str]) -> Result<GitOutput, String> {
        let mut args: Vec<&str> = Vec::with_capacity(6 + rest.len());
        args.extend(["-c", "commit.gpgsign=false"]);
        if self.trimmed(&["config", "--get", "user.name"]).await.is_none() {
            args.extend(["-c", "user.name=Umbratic"]);
        }
        if self.trimmed(&["config", "--get", "user.email"]).await.is_none() {
            args.extend(["-c", "user.email=umbratic@local"]);
        }
        args.extend_from_slice(rest);
        self.raw(&args).await
    }

    async fn conflicted_files(self) -> Vec<String> {
        let Ok(out) = self.raw(&["diff", "--name-only", "--diff-filter=U"]).await else { return Vec::new() };
        if !out.success {
            return Vec::new();
        }
        out.stdout.lines().map(str::trim).filter(|line| !line.is_empty()).map(str::to_owned).collect()
    }

    async fn try_merge(self, target: &str, message: Option<&str>, abort_on_conflict: bool) -> Result<MergeAttempt, String> {
        let mut args = vec!["merge", "--no-edit", "--no-verify"];
        if let Some(msg) = message {
            args.extend(["-m", msg]);
        }
        args.push(target);
        let out = self.with_identity(&args).await?;
        if out.success {
            return Ok(MergeAttempt::Clean);
        }
        let files = self.conflicted_files().await;
        if files.is_empty() {
            let _ = self.raw(&["merge", "--abort"]).await;
            return Ok(MergeAttempt::Failed(out));
        }
        if abort_on_conflict {
            let _ = self.raw(&["merge", "--abort"]).await;
        }
        Ok(MergeAttempt::Conflict(files))
    }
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

pub fn seat_ref(channel_id: &str, handle: &str) -> String {
    format!("refs/umbratic/{channel_id}/{handle}")
}

/// Removes a workspace folder of Umbratic's own, and nothing that is not one.
fn remove_workspace(data_dir: &Path, path: &Path) {
    crate::store::remove_own_folder(&data_dir.join("worktrees"), path);
}

/// Has git forget the workspaces of Umbratic's whose folders are gone, so the same place and branch can be used anew.
/// `git worktree prune` is not used for it: that forgets every worktree whose folder is away, also one of the person's
/// own on a drive that is not plugged in.
async fn forget_missing_workspaces(paths: &Paths, repo_root: &Path, data_dir: &Path) {
    let git = Git::new(paths, repo_root);
    let Ok(listed) = git.raw(&["worktree", "list", "--porcelain"]).await else { return };
    // Git lists a worktree by the path its folder really has, which is not always the one it was made by: on Windows,
    // `C:\Users\runneradmin` for `C:\Users\RUNNER~1`, and never with the `\\?\` that `canonicalize` puts before it.
    let real = std::fs::canonicalize(data_dir).map(without_verbatim_prefix).unwrap_or_else(|_| data_dir.to_owned());
    let own = [data_dir.join("worktrees"), real.join("worktrees")];
    for path in listed.stdout.lines().filter_map(|line| line.strip_prefix("worktree ")).map(Path::new) {
        if own.iter().any(|root| crate::store::is_inside(root, path)) && !path.exists() {
            let _ = git.raw(&["worktree", "remove", "--force", &path.to_string_lossy()]).await;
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

/// Converts a channel name into a safe branch slug capped at 40 ASCII characters.
pub fn branch_slug(name: &str) -> String {
    let mut slug = String::new();
    for ch in name.chars() {
        if ch.is_ascii_alphanumeric() {
            slug.push(ch.to_ascii_lowercase());
        } else if !slug.is_empty() && !slug.ends_with('-') {
            slug.push('-');
        }
    }
    if slug.len() > 40 {
        slug.truncate(40);
    }
    let trimmed = slug.trim_end_matches('-');
    if trimmed.is_empty() {
        "work".to_owned()
    } else {
        trimmed.to_owned()
    }
}

fn looks_like_windows_drive(text: &str) -> bool {
    let b = text.as_bytes();
    b.len() >= 2 && b[0].is_ascii_alphabetic() && b[1] == b':'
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

/// Maps a git remote URL to a plain-language host label (`GitHub`, `GitLab`, `Bitbucket`, `online`, or `None`).
pub fn parse_remote_label(url: &str) -> Option<String> {
    let trimmed = url.trim();
    if trimmed.is_empty() {
        return None;
    }
    let host = remote_parts(trimmed).map(|(host, _)| host).unwrap_or_default();
    const HOSTS: &[(&str, &str)] = &[("github.com", "GitHub"), ("gitlab.com", "GitLab"), ("bitbucket.org", "Bitbucket")];
    for &(domain, label) in HOSTS {
        if host == domain || host.ends_with(&format!(".{domain}")) {
            return Some(label.to_owned());
        }
    }
    Some("online".to_owned())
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
    (path.split('/').filter(|part| !part.is_empty()).count() == 2).then(|| format!("https://github.com/{path}/compare/{base}...{branch}?expand=1"))
}

fn git_err(context: &str, out: &GitOutput) -> String {
    let msg = out.stderr.trim();
    let detail = if msg.is_empty() { out.stdout.trim() } else { msg };
    if detail.is_empty() {
        format!("{context}.")
    } else {
        format!("{context}: {detail}")
    }
}

fn relative_prefix(root: &Path, folder: &Path) -> PathBuf {
    let (Ok(canon_root), Ok(canon_folder)) = (std::fs::canonicalize(root), std::fs::canonicalize(folder)) else {
        return PathBuf::new();
    };
    canon_folder.strip_prefix(&canon_root).map(Path::to_path_buf).unwrap_or_default()
}

/// Inspects `folder` as a git repository. Returns `Ok(None)` for non-git folders or empty 0-commit repos.
pub async fn inspect_repo(paths: &Paths, folder: &Path) -> Result<Option<RepoInfo>, String> {
    let Some(root) = Git::new(paths, folder).toplevel().await else { return Ok(None) };
    let git = Git::new(paths, &root);
    let Some(base_commit) = git.trimmed(&["rev-parse", "--verify", "HEAD"]).await else { return Ok(None) };
    let rel_prefix = relative_prefix(&root, folder);
    let (base_branch, detached) = match git.head_branch().await {
        Some(branch) => (branch, false),
        None => (base_commit[..12.min(base_commit.len())].to_owned(), true),
    };
    let remote_label = live_remote_label(paths, &root, (!detached).then_some(base_branch.as_str())).await;
    Ok(Some(RepoInfo { root, rel_prefix, base_branch, base_commit, detached, remote_label }))
}

/// What a chat's working folder `dir` says of its branch, for the buttons over the message box: a few quick local git
/// commands, never the network.
pub async fn git_state(paths: &Paths, dir: &Path, landing_base: Option<String>) -> Option<GitState> {
    if !dir.is_dir() {
        return None;
    }
    let git = Git::new(paths, dir);
    let branch = git.quick(&["symbolic-ref", "--quiet", "--short", "HEAD"]).await.filter(|b| !b.is_empty())?;
    git.quick(&["rev-parse", "--verify", "--quiet", "HEAD"]).await?;
    // Checkouts that Claude Code's agents keep inside the folder are theirs, not changes of the person's to commit.
    let dirty = !git.quick(&["status", "--porcelain", "--", ":/", ":(exclude,top).claude/worktrees"]).await?.is_empty();
    let remote_name = detect_remote_name(git, Some(&branch)).await.ok()?;
    let ahead = if remote_name.is_some() { git.quick_count(&["rev-list", "--count", "HEAD", "--not", "--remotes"]).await } else { 0 };
    let base = match landing_base {
        Some(base) => Some(base),
        None => default_branch(git, remote_name.as_deref()).await,
    }
    .filter(|base| *base != branch);
    let unmerged = match &base {
        Some(base) => git.quick_count(&["rev-list", "--count", &format!("refs/heads/{base}..HEAD")]).await,
        None => 0,
    };
    Some(GitState { branch, base, dirty, ahead, unmerged, remote: remote_name.is_some() })
}

async fn default_branch(git: Git<'_>, remote: Option<&str>) -> Option<String> {
    let mut named = Vec::with_capacity(3);
    if let Some(remote) = remote {
        if let Some(text) = git.quick(&["symbolic-ref", "--quiet", "--short", &format!("refs/remotes/{remote}/HEAD")]).await {
            if let Some(branch) = text.strip_prefix(&format!("{remote}/")).filter(|b| !b.is_empty()) {
                named.push(branch.to_owned());
            }
        }
    }
    named.extend(["main".to_owned(), "master".to_owned()]);
    for branch in named {
        if git.ref_exists(&format!("refs/heads/{branch}")).await.unwrap_or(false) {
            return Some(branch);
        }
    }
    None
}

/// The branch the person's folder is on, or none when it is on no branch.
pub async fn folder_branch(paths: &Paths, repo_root: &Path) -> Option<String> {
    Git::new(paths, repo_root).head_branch().await
}

async fn detect_remote_name(git: Git<'_>, branch: Option<&str>) -> Result<Option<String>, String> {
    if let Some(branch) = branch {
        if let Some(tracked) = git.trimmed(&["config", "--get", &format!("branch.{branch}.remote")]).await {
            return Ok(Some(tracked));
        }
    }
    let remotes = git.raw(&["remote"]).await?;
    if !remotes.success {
        return Ok(None);
    }
    let list: Vec<&str> = remotes.stdout.lines().map(str::trim).filter(|line| !line.is_empty()).collect();
    Ok(if list.contains(&"origin") { Some("origin".to_owned()) } else { list.first().map(|s| (*s).to_owned()) })
}

async fn allocate_branch(git: Git<'_>, name: &str, ws_id: &str) -> Result<String, String> {
    let slug = branch_slug(name);
    let short_id: String = ws_id.chars().filter(|ch| ch.is_ascii_alphanumeric()).take(8).collect();
    let fallback = format!("umbratic/{slug}-{}", if short_id.is_empty() { "ws" } else { &short_id });
    let candidates = std::iter::once(format!("umbratic/{slug}")).chain((2..=99).map(|idx| format!("umbratic/{slug}-{idx}"))).chain(std::iter::once(fallback));
    for candidate in candidates {
        let full_ref = format!("refs/heads/{candidate}");
        if git.ok(&["check-ref-format", &full_ref]).await && !git.ref_exists(&full_ref).await? {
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
    rel.split('/').filter(|seg| !seg.is_empty() && *seg != ".").fold(root.to_path_buf(), |acc, seg| acc.join(seg))
}

fn wildcard_match(pattern: &str, text: &str) -> bool {
    let (p, t): (Vec<char>, Vec<char>) = (pattern.chars().collect(), text.chars().collect());
    let (mut pi, mut ti, mut star, mut match_ti) = (0, 0, None, 0);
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
    p[pi..].iter().all(|&c| c == '*')
}

fn copy_one_ignored_file(src: &Path, dst: &Path) {
    let Ok(meta) = std::fs::symlink_metadata(src) else { return };
    if !meta.file_type().is_file() || meta.len() > MAX_COPY_IGNORED_BYTES || std::fs::symlink_metadata(dst).is_ok() {
        return;
    }
    if dst.parent().is_some_and(|parent| std::fs::create_dir_all(parent).is_err()) {
        return;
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
pub async fn ensure_team_worktree(
    Worktrees { paths, store, data_dir }: Worktrees<'_>,
    folder_path: &Path,
    stored: &StoredChannel,
    access: Access,
    copy_ignored: &[String],
) -> Result<Option<ActiveWorktree>, String> {
    let (ws_id, ws_name) = (stored.id.as_str(), stored.name.as_str());
    let (stored_branch, stored_base_branch, stored_base_commit) = (stored.branch.as_deref(), stored.base_branch.as_deref(), stored.base_commit.as_deref());
    if stored_branch.is_none() && access == Access::Read {
        return Ok(None);
    }
    let Some(info) = inspect_repo(paths, folder_path).await? else { return Ok(None) };
    let (repo_git, t_dir) = (Git::new(paths, &info.root), team_dir(data_dir, ws_id));
    let team_git = Git::new(paths, &t_dir);
    // The team's changes are for the branch the folder is on now, whichever it was on when the channel began. A
    // folder on no branch keeps the one remembered.
    let base_branch = match stored_base_branch {
        Some(stored) if info.detached => stored.to_owned(),
        _ => info.base_branch.clone(),
    };

    if t_dir.exists() && team_git.is_worktree().await {
        if let Some(branch) = stored_branch {
            if repo_git.ref_exists(&format!("refs/heads/{branch}")).await? {
                if team_git.head_branch().await.as_deref() != Some(branch) {
                    team_git.run(&["checkout", branch], "Could not switch the channel workspace to its branch").await?;
                }
                let base_commit = stored_base_commit.unwrap_or(&info.base_commit).to_owned();
                if stored_base_branch != Some(base_branch.as_str()) {
                    store.set_channel_git(ws_id, branch, &base_branch, &base_commit)?;
                }
                let run_base_commit = team_git.rev_parse("HEAD").await?;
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
    std::fs::create_dir_all(&ws_root).map_err(|e| format!("Could not create workspace folder {}: {e}.", ws_root.display()))?;

    let t_dir_str = t_dir.to_string_lossy().into_owned();
    let (branch, base_branch, base_commit) = match stored_branch {
        Some(branch) if repo_git.ref_exists(&format!("refs/heads/{branch}")).await? => {
            repo_git.run(&["worktree", "add", &t_dir_str, branch], "Could not prepare the channel workspace").await?;
            (branch.to_owned(), base_branch, stored_base_commit.unwrap_or(&info.base_commit).to_owned())
        }
        _ => {
            let branch = allocate_branch(repo_git, ws_name, ws_id).await?;
            repo_git.run(&["worktree", "add", "-b", &branch, &t_dir_str, &info.base_commit], "Could not create the channel workspace").await?;
            (branch, info.base_branch, info.base_commit)
        }
    };

    copy_ignored_for_worktree(&info.root, &info.rel_prefix, &t_dir, copy_ignored);
    store.set_channel_git(ws_id, &branch, &base_branch, &base_commit)?;
    let run_base_commit = team_git.rev_parse("HEAD").await?;
    Ok(Some(ActiveWorktree { repo_root: info.root, rel_prefix: info.rel_prefix, team_dir: t_dir, branch, base_branch, base_commit, run_base_commit }))
}

async fn clean_worktree_preserving(git: Git<'_>, copy_ignored: &[String]) -> Result<(), String> {
    let excludes: Vec<String> = PRESERVED_CACHES.iter().map(|s| (*s).to_owned()).chain(copy_ignored.iter().filter_map(|raw| is_safe_pattern(raw))).collect();
    let mut args = vec!["clean", "-fd"];
    for pat in &excludes {
        args.extend(["-e", pat.as_str()]);
    }
    git.run(&args, "Could not clean the agent workspace").await?;
    Ok(())
}

/// Provisions or resets a persistent worker seat worktree (`worker-N/`).
/// Preserves uncommitted work when `worktree_seats.state == Dirty`.
pub async fn prepare_worker_worktree(
    Worktrees { paths, store, data_dir }: Worktrees<'_>,
    wt: &ActiveWorktree,
    ws_id: &str,
    handle: &str,
    copy_ignored: &[String],
) -> Result<PathBuf, String> {
    let (repo_root, rel_prefix, ws_branch) = (&wt.repo_root, &wt.rel_prefix, &wt.branch);
    let dir = seat_dir(data_dir, ws_id, handle);
    let (repo_git, dir_git) = (Git::new(paths, repo_root), Git::new(paths, &dir));
    let ws_tip = repo_git.rev_parse(&format!("refs/heads/{ws_branch}")).await?;
    let seat_state = store.seat_state(ws_id, handle)?;

    if !dir.exists() || !dir_git.is_worktree().await {
        remove_workspace(data_dir, &dir);
        forget_missing_workspaces(paths, repo_root, data_dir).await;
        std::fs::create_dir_all(channel_root(data_dir, ws_id)).map_err(|e| format!("Could not prepare worker workspace: {e}."))?;
        repo_git.run(&["worktree", "add", "--detach", &dir.to_string_lossy(), &ws_tip], "Could not create the worker workspace").await?;
        copy_ignored_for_worktree(repo_root, rel_prefix, &dir, copy_ignored);
        store.set_seat_state(ws_id, handle, SeatState::Clean, Some(&ws_tip))?;
    } else if !matches!(seat_state, Some((SeatState::Dirty, _))) {
        let _ = dir_git.raw(&["merge", "--abort"]).await;
        dir_git.run(&["reset", "--hard", &ws_tip], "Could not update the worker workspace").await?;
        clean_worktree_preserving(dir_git, copy_ignored).await?;
        copy_ignored_for_worktree(repo_root, rel_prefix, &dir, copy_ignored);
        store.set_seat_state(ws_id, handle, SeatState::Clean, Some(&ws_tip))?;
    }
    Ok(dir)
}

fn matches_copy_ignored(rel_path: &str, copy_ignored: &[String]) -> bool {
    let norm = rel_path.replace('\\', "/");
    copy_ignored.iter().filter_map(|raw| is_safe_pattern(raw)).any(|pat| {
        if pat == norm {
            return true;
        }
        if !pat.contains('/') {
            let name = norm.rsplit_once('/').map_or(norm.as_str(), |(_, n)| n);
            return wildcard_match(&pat, name);
        }
        if let (Some((pat_dir, file_pat)), Some((dir, name))) = (pat.rsplit_once('/'), norm.rsplit_once('/')) {
            return !pat_dir.contains('*') && dir == pat_dir && wildcard_match(file_pat, name);
        }
        false
    })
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
            std::path::Component::Prefix(_) | std::path::Component::RootDir | std::path::Component::CurDir => {}
        }
    }
    false
}

/// Stages and commits working tree changes inside `worktree_dir` (never staging newly added `copy_ignored` files or
/// links to somewhere outside it), completes any resolved `MERGE_HEAD`, and optionally updates hidden `ref_name`.
pub async fn snapshot_seat(paths: &Paths, worktree_dir: &Path, ref_name: Option<&str>, message: &str, copy_ignored: &[String]) -> Result<SeatSnapshot, String> {
    let git = Git::new(paths, worktree_dir);
    git.run(&["add", "-A"], "Could not stage workspace changes").await?;

    if let Ok(added) = git.raw(&["diff", "--cached", "--name-only", "-z", "--diff-filter=A"]).await {
        if added.success {
            let skip: Vec<&str> = added
                .stdout
                .split('\0')
                .filter(|path| !path.is_empty() && (matches_copy_ignored(path, copy_ignored) || links_outside(worktree_dir, path)))
                .collect();
            if !skip.is_empty() {
                let mut reset_args = vec!["reset", "-q", "HEAD", "--"];
                reset_args.extend(skip);
                let _ = git.raw(&reset_args).await;
            }
        }
    }

    let in_merge = git.ok(&["rev-parse", "-q", "--verify", "MERGE_HEAD"]).await;
    let has_staged = git.raw(&["diff", "--cached", "--quiet"]).await.is_ok_and(|out| !out.success);
    let committed = if in_merge || has_staged {
        let commit = git.with_identity(&["commit", "--no-verify", "-m", message]).await?;
        if !commit.success {
            return Err(git_err("Could not commit workspace snapshot", &commit));
        }
        true
    } else {
        false
    };

    let head = git.rev_parse("HEAD").await?;
    if let Some(ref_name) = ref_name {
        git.run(&["update-ref", ref_name, &head], "Could not record worker snapshot ref").await?;
    }
    Ok(SeatSnapshot { head, committed })
}

/// Merges `worker_ref` into `team_dir` (`umbratic/<slug>`). Caller must hold the channel's merge lock and
/// lead turn lock so `team/` files are never mutated beneath an active lead turn.
pub async fn merge_worker_into_team(
    paths: &Paths,
    wt: &ActiveWorktree,
    worker_dir: &Path,
    (handle, worker_ref): (&str, &str),
    copy_ignored: &[String],
) -> Result<MergeOutcome, String> {
    let (team_dir, ws_branch) = (&wt.team_dir, &wt.branch);
    snapshot_seat(paths, team_dir, None, "umbratic: lead edits", copy_ignored).await?;
    let (team_git, worker_git) = (Git::new(paths, team_dir), Git::new(paths, worker_dir));
    if team_git.run(&["rev-list", "--count", &format!("HEAD..{worker_ref}")], "Could not inspect worker commits").await?.trim() == "0" {
        return Ok(MergeOutcome::NoChanges);
    }

    let merge_msg = format!("umbratic: integrate {handle}");
    let team_conflicts = match team_git.try_merge(worker_ref, Some(&merge_msg), true).await? {
        MergeAttempt::Clean => return Ok(MergeOutcome::Merged { head: team_git.rev_parse("HEAD").await? }),
        MergeAttempt::Failed(out) => return Err(git_err("Could not integrate worker changes", &out)),
        MergeAttempt::Conflict(files) => files,
    };

    let _ = worker_git.raw(&["merge", "--abort"]).await;
    match worker_git.try_merge(ws_branch, None, false).await? {
        MergeAttempt::Clean => {
            let new_worker_head = worker_git.rev_parse("HEAD").await?;
            let _ = worker_git.raw(&["update-ref", worker_ref, &new_worker_head]).await;
            match team_git.try_merge(worker_ref, Some(&merge_msg), true).await? {
                MergeAttempt::Clean => Ok(MergeOutcome::Merged { head: team_git.rev_parse("HEAD").await? }),
                MergeAttempt::Failed(out) => Err(git_err("Could not integrate worker changes", &out)),
                MergeAttempt::Conflict(_) => Err("Could not integrate worker changes.".to_owned()),
            }
        }
        MergeAttempt::Conflict(files) => Ok(MergeOutcome::Conflict { files }),
        MergeAttempt::Failed(_) => Ok(MergeOutcome::Conflict { files: team_conflicts }),
    }
}

fn truncate_diff(diff: String) -> String {
    match diff.char_indices().nth(MAX_DIFF_CHARS) {
        Some((end, _)) => format!("{}\n... [diff truncated; inspect remaining files directly in this folder]", &diff[..end]),
        None => diff,
    }
}

/// Returns `Ok(None)` when zero files changed between `from_commit` and `HEAD` in `team_dir`.
pub async fn diff_since(paths: &Paths, team_dir: &Path, from_commit: &str) -> Result<Option<DiffReport>, String> {
    let git = Git::new(paths, team_dir);
    let range = format!("{from_commit}..HEAD");
    let names = git.run(&["diff", "--name-only", &range], "Could not compute run diff").await?;
    let files_changed = names.lines().filter(|line| !line.trim().is_empty()).count();
    if files_changed == 0 {
        return Ok(None);
    }
    let stat = git.raw(&["diff", "--stat", &range]).await?.stdout.trim().to_owned();
    let diff = truncate_diff(git.raw(&["diff", &range]).await?.stdout);
    Ok(Some(DiffReport { stat, diff, files_changed }))
}

fn hash_git_state(head: Option<&str>, status: &str, diff: &str) -> u64 {
    let mut hasher = DefaultHasher::new();
    (head, status, diff).hash(&mut hasher);
    hasher.finish()
}

async fn git_working_snapshot(git: Git<'_>) -> (Option<String>, String, String) {
    let head = git.trimmed(&["rev-parse", "--verify", "HEAD"]).await;
    let status = git.raw(&["status", "--porcelain"]).await.map(|o| o.stdout).unwrap_or_default();
    let diff_args: &[&str] = if head.is_some() { &["diff", "HEAD"] } else { &["diff"] };
    let diff = git.raw(diff_args).await.map(|o| o.stdout).unwrap_or_default();
    (head, status, diff)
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
            if ft.is_dir() && depth < MAX_FS_DEPTH && !WALK_SKIP_DIRS.contains(&name.as_str()) {
                queue.push_back((entry.path(), rel, depth + 1));
            } else if ft.is_file() {
                let meta = entry.metadata().ok();
                let size = meta.as_ref().map_or(0, std::fs::Metadata::len);
                let mtime = meta.and_then(|m| m.modified().ok()).and_then(|t| t.duration_since(UNIX_EPOCH).ok()).map_or(0, |d| d.as_nanos());
                out.push((rel, size, mtime));
            }
        }
    }
    out.sort();
    out
}

/// Captures a lightweight baseline for non-isolated runs (a DM in its folder, or a folder that is not a git repo).
pub async fn capture_direct_baseline(paths: &Paths, folder: &Path) -> FolderBaseline {
    let git = Git::new(paths, folder);
    if git.is_worktree().await {
        let (head, status, diff) = git_working_snapshot(git).await;
        return FolderBaseline::Git { fingerprint: hash_git_state(head.as_deref(), &status, &diff), head };
    }
    let folder = folder.to_path_buf();
    FolderBaseline::Fs(tokio::task::spawn_blocking(move || walk_folder_snapshot(&folder)).await.unwrap_or_default())
}

/// Compares `folder` against `baseline` for non-isolated runs; returns `None` if nothing changed.
pub async fn direct_changes_since(paths: &Paths, folder: &Path, baseline: &FolderBaseline) -> Result<Option<DiffReport>, String> {
    match baseline {
        FolderBaseline::Git { head: base_head, fingerprint: base_fp } => {
            let git = Git::new(paths, folder);
            if !git.is_worktree().await {
                return Ok(None);
            }
            let (cur_head, status, cur_diff) = git_working_snapshot(git).await;
            if cur_head.as_deref() == base_head.as_deref() && hash_git_state(cur_head.as_deref(), &status, &cur_diff) == *base_fp {
                return Ok(None);
            }
            let status_short = git.raw(&["status", "--short"]).await?.stdout.trim().to_owned();
            let status_count = status.lines().filter(|l| !l.trim().is_empty()).count();
            let (stat, diff, files_changed) = match (base_head.as_deref(), cur_head.as_deref()) {
                (Some(base), Some(cur)) if base != cur => {
                    let range = format!("{base}..{cur}");
                    let stat = git.raw(&["diff", "--stat", &range]).await?.stdout.trim().to_owned();
                    let mut combined = git.raw(&["diff", &range]).await?.stdout;
                    let names = git.raw(&["diff", "--name-only", &range]).await?.stdout;
                    if !cur_diff.trim().is_empty() {
                        if !combined.is_empty() {
                            combined.push('\n');
                        }
                        combined.push_str(&cur_diff);
                    }
                    let full_stat = [stat, status_short].into_iter().filter(|s| !s.is_empty()).collect::<Vec<_>>().join("\n");
                    let count = names.lines().filter(|l| !l.trim().is_empty()).count() + status_count;
                    (full_stat, truncate_diff(combined), count.max(1))
                }
                _ => (status_short, truncate_diff(cur_diff), status_count.max(1)),
            };
            Ok(Some(DiffReport { stat, diff, files_changed }))
        }
        FolderBaseline::Fs(before) => {
            let folder = folder.to_path_buf();
            let after = tokio::task::spawn_blocking(move || walk_folder_snapshot(&folder)).await.unwrap_or_default();
            if before == &after {
                return Ok(None);
            }
            let changed = diff_fs_snapshots(before, &after);
            let files_changed = changed.len();
            if files_changed == 0 {
                return Ok(None);
            }
            let summary = changed.join("\n");
            Ok(Some(DiffReport { stat: summary.clone(), diff: truncate_diff(summary), files_changed }))
        }
    }
}

fn diff_fs_snapshots(before: &[(String, u64, u128)], after: &[(String, u64, u128)]) -> Vec<String> {
    let (mut out, mut i, mut j) = (Vec::new(), 0, 0);
    while i < before.len() && j < after.len() {
        match before[i].0.cmp(&after[j].0) {
            std::cmp::Ordering::Equal => {
                if before[i].1 != after[j].1 || before[i].2 != after[j].2 {
                    out.push(format!("M {}", after[j].0));
                }
                i += 1;
                j += 1;
            }
            std::cmp::Ordering::Less => {
                out.push(format!("D {}", before[i].0));
                i += 1;
            }
            std::cmp::Ordering::Greater => {
                out.push(format!("A {}", after[j].0));
                j += 1;
            }
        }
    }
    out.extend(before[i..].iter().map(|e| format!("D {}", e.0)));
    out.extend(after[j..].iter().map(|e| format!("A {}", e.0)));
    out
}

/// Resolves the `team/` workspace `cwd` for an existing channel if its isolated worktree exists,
/// or returns `None` to fall back to `folder_path`.
pub async fn existing_team_cwd(paths: &Paths, data_dir: &Path, folder_path: &Path, ws_id: &str) -> Option<PathBuf> {
    let t_dir = team_dir(data_dir, ws_id);
    if !t_dir.is_dir() || !t_dir.join(".git").exists() || !Git::new(paths, &t_dir).is_worktree().await {
        return None;
    }
    // Avoid `inspect_repo`'s 4-6 sequential `git` calls when only `rel_prefix` is needed.
    if folder_path.join(".git").exists() {
        return Some(t_dir);
    }
    let rel_prefix = Git::new(paths, folder_path).trimmed(&["rev-parse", "--show-prefix"]).await;
    match rel_prefix.map(|prefix| t_dir.join(prefix)) {
        Some(sub) if sub.is_dir() => Some(sub),
        _ => Some(t_dir),
    }
}

/// Removes all worktrees and hidden `refs/umbratic/<ws_id>/*` refs for a deleted channel.
/// Deletes `branch` ONLY if it is already fully merged into `base_branch` — never drops unmerged work.
pub async fn cleanup_channel(paths: &Paths, data_dir: &Path, folder_path: &Path, ws_id: &str, (branch, base_branch): (Option<&str>, Option<&str>)) {
    let repo_root = Git::new(paths, folder_path).toplevel().await;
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
                    let _ = Git::new(paths, root).raw(&["worktree", "remove", "--force", &path.to_string_lossy()]).await;
                }
                remove_workspace(data_dir, &path);
            }
        }
        remove_workspace(data_dir, &ws_root);
    }

    let Some(root) = repo_root else { return };
    forget_missing_workspaces(paths, &root, data_dir).await;
    let git = Git::new(paths, &root);

    if let Ok(refs) = git.raw(&["for-each-ref", "--format=%(refname)", &format!("refs/umbratic/{ws_id}/")]).await {
        if refs.success {
            for full_ref in refs.stdout.lines().map(str::trim).filter(|l| !l.is_empty()) {
                let _ = git.raw(&["update-ref", "-d", full_ref]).await;
            }
        }
    }

    if let (Some(branch), Some(base_branch)) = (branch, base_branch) {
        let branch_ref = format!("refs/heads/{branch}");
        if git.ref_exists(&branch_ref).await.unwrap_or(false) && git.ok(&["merge-base", "--is-ancestor", &branch_ref, base_branch]).await {
            let _ = git.raw(&["branch", "-d", branch]).await;
        }
    }
}

/// Returns `true` when deleting `ws_id` could drop work that exists nowhere else (uncommitted changes in any of
/// its worktrees, commits on its branch or worktrees not in `base_branch`), or when that cannot be determined.
pub async fn has_unlanded_work(paths: &Paths, data_dir: &Path, folder_path: &Path, ws_id: &str, (branch, base_branch): (Option<&str>, Option<&str>)) -> bool {
    let ws_root = channel_root(data_dir, ws_id);
    let entries: Vec<PathBuf> = if crate::store::is_inside(&data_dir.join("worktrees"), &ws_root) && ws_root.is_dir() {
        let Ok(read) = std::fs::read_dir(&ws_root) else { return true };
        read.filter_map(|e| e.ok().map(|e| e.path())).filter(|p| p.is_dir()).collect()
    } else {
        Vec::new()
    };
    if entries.is_empty() && branch.is_none() {
        return false;
    }
    let Some(root) = Git::new(paths, folder_path).toplevel().await else { return true };
    let root_git = Git::new(paths, &root);
    let Some(head) = root_git.trimmed(&["rev-parse", "--verify", "--quiet", "HEAD"]).await else { return true };
    let mut kept_in: Vec<String> = base_branch.map(|base| format!("refs/heads/{base}")).into_iter().collect();
    kept_in.push(head);

    for entry in &entries {
        let entry_git = Git::new(paths, entry);
        let clean = entry_git.raw(&["status", "--porcelain"]).await.is_ok_and(|s| s.success && s.stdout.trim().is_empty());
        if !clean || !is_in_any(entry_git, "HEAD", &kept_in).await {
            return true;
        }
    }
    if let Some(branch) = branch {
        let branch_ref = format!("refs/heads/{branch}");
        return match root_git.ref_exists(&branch_ref).await {
            Ok(true) => !is_in_any(root_git, &branch_ref, &kept_in).await,
            Ok(false) => false,
            Err(_) => true,
        };
    }
    false
}

/// Whether what `commit` changed is in one of `kept_in`: as its history, or, as work lands in one commit of its own, when
/// merging it there would change nothing. False when git cannot tell.
async fn is_in_any(git: Git<'_>, commit: &str, kept_in: &[String]) -> bool {
    for kept in kept_in {
        if git.ok(&["merge-base", "--is-ancestor", commit, kept]).await {
            return true;
        }
        let tree = git.trimmed(&["rev-parse", "--verify", "--quiet", &format!("{kept}^{{tree}}")]).await;
        let merged = git.trimmed(&["merge-tree", "--write-tree", kept, commit]).await;
        if tree.is_some() && tree == merged {
            return true;
        }
    }
    false
}

async fn remote_url(paths: &Paths, repo_root: &Path, branch_hint: Option<&str>) -> Option<String> {
    let git = Git::new(paths, repo_root);
    let remote = detect_remote_name(git, branch_hint).await.ok().flatten()?;
    git.trimmed(&["remote", "get-url", &remote]).await
}

pub async fn live_remote_label(paths: &Paths, repo_root: &Path, branch_hint: Option<&str>) -> Option<String> {
    parse_remote_label(&remote_url(paths, repo_root, branch_hint).await?)
}

/// Where the remote `branch_hint` goes to is, as `remote_place` says it.
pub async fn live_remote_place(paths: &Paths, repo_root: &Path, branch_hint: Option<&str>) -> Option<String> {
    remote_place(&remote_url(paths, repo_root, branch_hint).await?)
}

fn sanitize_git_error(prefix: &str, stderr: &str) -> String {
    let cleaned: Vec<String> = stderr
        .lines()
        .map(str::trim)
        .filter(|line| !line.is_empty())
        .take(3)
        .map(|line| {
            let mut out = String::with_capacity(line.len());
            let mut rest = line;
            while let Some(ch) = rest.chars().next() {
                if rest.len() >= 8 && rest[..8].eq_ignore_ascii_case("worktree") {
                    out.push_str("workspace");
                    rest = &rest[8..];
                } else if rest.len() >= 6 && rest[..6].eq_ignore_ascii_case("origin") {
                    out.push_str("remote");
                    rest = &rest[6..];
                } else {
                    out.push(ch);
                    rest = &rest[ch.len_utf8()..];
                }
            }
            out
        })
        .collect();
    if cleaned.is_empty() {
        prefix.to_owned()
    } else {
        format!("{prefix} {}", cleaned.join(" "))
    }
}

fn plain_push_error(stderr: &str, branch: &str, remote_label: &str) -> String {
    let lower = stderr.to_ascii_lowercase();
    let cases: &[(&[&str], String)] = &[
        (
            &["protected branch", "pre-receive", "hook declined", "403", "permission denied", "not allowed to push"],
            format!("{remote_label} did not allow uploading directly to {branch}. You can upload these changes on a separate branch instead."),
        ),
        (
            &["authentication failed", "could not read username", "publickey", "401", "invalid credentials"],
            format!("Could not sign in to upload to {remote_label}. Check your account credentials in a terminal, then try again."),
        ),
        (
            &["non-fast-forward", "fetch first", "tip of your current branch is behind"],
            format!("{remote_label} already has newer commits on {branch}. Update your folder or upload on a separate branch instead."),
        ),
        (
            &["could not resolve host", "unable to access", "connection refused", "timed out", "network"],
            format!("Could not reach {remote_label}. Check your internet connection and try again."),
        ),
    ];
    for (needles, message) in cases {
        if needles.iter().any(|needle| lower.contains(needle)) {
            return message.clone();
        }
    }
    sanitize_git_error(&format!("Could not upload {branch} to {remote_label}."), stderr)
}

fn parse_numstat(output: &str, nul: bool) -> Changed {
    let mut changed = Changed::default();
    let sep = if nul { '\0' } else { '\n' };
    for entry in output.split(sep).filter(|e| !e.trim().is_empty()) {
        let mut cols = entry.trim_start_matches('\n').splitn(3, '\t');
        let add = cols.next().and_then(|s| s.parse::<u32>().ok()).unwrap_or(0);
        let del = cols.next().and_then(|s| s.parse::<u32>().ok()).unwrap_or(0);
        let path = cols.next();
        changed.files_changed = changed.files_changed.saturating_add(1);
        changed.insertions = changed.insertions.saturating_add(add);
        changed.deletions = changed.deletions.saturating_add(del);
        if let Some(path) = path {
            if changed.files.len() < crate::model::TaskLanding::MOST_FILES {
                changed.files.push(path.to_owned());
            }
        }
    }
    changed
}

/// Computes diff statistics between `base_branch` (or fallback `base_commit`) and `branch`.
/// Returns `Ok(None)` if the channel branch has zero net file changes or zero ahead commits.
pub async fn landing_summary(
    paths: &Paths,
    repo_root: &Path,
    branch: &str,
    (base_branch, base_commit): (&str, &str),
    run_id: &str,
) -> Result<Option<Landing>, String> {
    let git = Git::new(paths, repo_root);
    let branch_ref = format!("refs/heads/{branch}");
    if !git.ref_exists(&branch_ref).await? {
        return Ok(None);
    }
    let base_head_ref = format!("refs/heads/{base_branch}");
    let base_ref = if git.ref_exists(&base_head_ref).await? { base_head_ref } else { base_commit.to_owned() };
    let count = git.raw(&["rev-list", "--count", &format!("{base_ref}..{branch_ref}")]).await?;
    if !count.success || count.stdout.trim() == "0" {
        return Ok(None);
    }
    let numstat = git.run(&["diff", "--numstat", &format!("{base_ref}...{branch_ref}")], "Could not compute summary of changes").await?;
    let stats = parse_numstat(&numstat, false);
    if stats.files_changed == 0 {
        return Ok(None);
    }
    let remote_label = live_remote_label(paths, repo_root, Some(base_branch)).await;
    Ok(Some(Landing {
        status: LandingStatus::Ready,
        run_id: run_id.to_owned(),
        branch: branch.to_owned(),
        base_branch: base_branch.to_owned(),
        remote_label,
        files_changed: stats.files_changed,
        insertions: stats.insertions,
        deletions: stats.deletions,
        error: None,
    }))
}

/// What stands in `repo_root`, tracked by nothing, where merging `branch_ref` into `base_ref` adds a file. Git stops
/// for the ones it lists as untracked, and replaces the ignored ones (a whole `node_modules`, a `.env`) without a word.
async fn local_files_in_the_way(git: Git<'_>, base_ref: &str, branch_ref: &str) -> Result<Vec<String>, String> {
    let added = git
        .run(
            &["diff", "--name-only", "-z", "--no-renames", "--diff-filter=A", &format!("{base_ref}...{branch_ref}")],
            "Could not list the files these changes add",
        )
        .await?;
    let mut standing: Vec<String> = Vec::new();
    for path in added.split('\0').filter(|p| !p.is_empty()) {
        let mut at = String::new();
        for part in path.split('/') {
            if !at.is_empty() {
                at.push('/');
            }
            at.push_str(part);
            let Ok(meta) = std::fs::symlink_metadata(join_rel(git.dir, &at)) else { break };
            if meta.is_dir() && at.len() < path.len() {
                continue;
            }
            if !standing.contains(&at) {
                standing.push(at);
            }
            break;
        }
    }
    let mut tracked: Vec<String> = Vec::new();
    for chunk in standing.chunks(200) {
        let mut args = vec!["--literal-pathspecs", "ls-files", "-z", "--"];
        args.extend(chunk.iter().map(String::as_str));
        let listed = git.run(&args, "Could not list the files in your folder").await?;
        tracked.extend(listed.split('\0').filter(|p| !p.is_empty()).map(str::to_owned));
    }
    standing.retain(|path| !tracked.iter().any(|kept| kept.strip_prefix(path.as_str()).is_some_and(|rest| rest.is_empty() || rest.starts_with('/'))));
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

enum Squashed {
    Commit(String),
    Empty,
    Conflict(Vec<String>),
}

fn some_names(names: &[String]) -> String {
    let more = names.len().saturating_sub(5);
    let mut out = names[..names.len() - more].join(", ");
    if more > 0 {
        out.push_str(&format!(" and {more} more"));
    }
    out
}

/// Makes one commit named `title` on top of `base_ref` that changes what changed in `team_dir` from `from` to `to`,
/// without moving the worktree's branch: the worktree is back where it was after, whatever happened.
async fn squash_onto(git: Git<'_>, base_ref: &str, from: &str, to: &str, title: &str) -> Result<Squashed, String> {
    if git.ok(&["merge-base", "--is-ancestor", to, base_ref]).await {
        return Ok(Squashed::Empty);
    }
    let made = git.with_identity(&["commit-tree", &format!("{to}^{{tree}}"), "-p", from, "-m", title]).await?;
    if !made.success {
        return Err(git_err("Could not gather the task's changes", &made));
    }
    let squashed = made.stdout.trim().to_owned();
    let back = match git.head_branch().await {
        Some(branch) => branch,
        None => git.rev_parse("HEAD").await?,
    };
    git.run(&["checkout", "--detach", base_ref], "Could not prepare the task's changes").await?;

    let outcome = match git.with_identity(&["cherry-pick", "--no-commit", &squashed]).await {
        Ok(out) if out.success => {
            if git.ok(&["diff", "--cached", "--quiet"]).await {
                Ok(Squashed::Empty)
            } else {
                match git.with_identity(&["commit", "--no-verify", "-C", &squashed]).await {
                    Ok(out) if out.success => git.rev_parse("HEAD").await.map(Squashed::Commit),
                    Ok(out) => Err(git_err("Could not make the commit", &out)),
                    Err(e) => Err(e),
                }
            }
        }
        Ok(out) => {
            let files = git.conflicted_files().await;
            if files.is_empty() {
                Err(git_err("Could not put the task's changes together", &out))
            } else {
                Ok(Squashed::Conflict(files))
            }
        }
        Err(e) => Err(e),
    };
    let _ = git.raw(&["reset", "--hard"]).await;
    let _ = git.raw(&["cherry-pick", "--quit"]).await;
    git.run(&["checkout", &back], "Could not put the channel's worktree back").await?;
    outcome
}

/// What the person changed in `repo_root` and has not committed, among the files that going from `base_ref` to
/// `target` changes: git does not replace those.
async fn local_changes_in(git: Git<'_>, base_ref: &str, target: &str) -> Result<Vec<String>, String> {
    let changed_out = git.run(&["diff", "--name-only", "-z", "--no-renames", base_ref, target], "Could not list the files these changes touch").await?;
    let changed: Vec<&str> = changed_out.split('\0').filter(|p| !p.is_empty()).collect();
    let status = git.run(&["status", "--porcelain", "-z", "--untracked-files=no"], "Could not read what changed in your folder").await?;
    let mut local: Vec<String> = Vec::new();
    let mut entries = status.split('\0');
    while let Some(entry) = entries.next() {
        if entry.len() < 4 {
            continue;
        }
        let (codes, path) = entry.split_at(3);
        let mut paths_here = vec![path];
        if codes.contains(['R', 'C']) {
            paths_here.extend(entries.next());
        }
        for path in paths_here {
            if changed.contains(&path) && !local.iter().any(|p| p == path) {
                local.push(path.to_owned());
            }
        }
    }
    Ok(local)
}

/// Applies changes to the branch the person's folder is on inside `repo_root`: a DM's branch (`Apply::Merge`), or a
/// channel task's work as one commit (`Apply::Squash`). With `base_branch`, only while the folder is on that branch.
pub async fn apply_to_base(
    paths: &Paths,
    (repo_root, team_dir): (&Path, &Path),
    base_branch: Option<&str>,
    copy_ignored: &[String],
    how: Apply<'_>,
) -> Result<Applied, String> {
    let (repo_git, team_git) = (Git::new(paths, repo_root), Git::new(paths, team_dir));
    let then = |what: &str| match how {
        Apply::Merge { .. } => format!(" {what}, then try Apply again."),
        Apply::Squash { .. } => String::new(),
    };
    let Some(now) = repo_git.head_branch().await else {
        return Ok(Applied::Stopped { branch: None, reason: format!("Your folder is not on a branch right now.{}", then("Switch it to a branch")) });
    };
    if base_branch.is_some_and(|base| base != now) {
        return Ok(Applied::Moved { now });
    }
    let stop = |reason: String| Ok(Applied::Stopped { branch: Some(now.clone()), reason });
    if team_git.is_worktree().await {
        snapshot_seat(paths, team_dir, None, "umbratic: final edits", copy_ignored).await?;
    }

    let base_ref = format!("refs/heads/{now}");
    if !repo_git.ref_exists(&base_ref).await? {
        return stop(format!("The starting branch {now} was not found in your folder."));
    }

    let target = match how {
        Apply::Merge { branch, .. } => {
            if repo_git.trimmed(&["status", "--porcelain", "--untracked-files=no"]).await.is_some() {
                return stop(format!("Your folder has unsaved changes.{}", then("Save or undo them first")));
            }
            let branch_ref = format!("refs/heads/{branch}");
            if !repo_git.ref_exists(&branch_ref).await? {
                return stop(format!("Branch {branch} was not found in your folder."));
            }
            branch_ref
        }
        Apply::Squash { from, to, title } => match squash_onto(team_git, &base_ref, from, to, title).await? {
            Squashed::Commit(commit) => commit,
            Squashed::Empty => return Ok(Applied::Nothing),
            Squashed::Conflict(files) => return stop(format!("{now} has changed in {} since this task started, in the same places.", some_names(&files))),
        },
    };

    let standing = local_files_in_the_way(repo_git, &base_ref, &target).await?;
    if !standing.is_empty() {
        return stop(format!(
            "Your folder has local files that would be overwritten by these changes: {}.{}",
            some_names(&standing),
            then("Move or save them first")
        ));
    }
    if let Apply::Squash { .. } = how {
        let local = local_changes_in(repo_git, &base_ref, &target).await?;
        if !local.is_empty() {
            return stop(format!("Your folder has unsaved changes in {}, which these changes also change.", some_names(&local)));
        }
    }

    let attempt = match how {
        Apply::Merge { message, .. } => repo_git.try_merge(&target, Some(message), true).await?,
        Apply::Squash { .. } => {
            let out = repo_git.raw(&["merge", "--ff-only", &target]).await?;
            if out.success {
                MergeAttempt::Clean
            } else {
                MergeAttempt::Failed(out)
            }
        }
    };
    match attempt {
        MergeAttempt::Clean => {
            if team_git.is_worktree().await {
                match how {
                    Apply::Merge { .. } => {
                        let _ = team_git.raw(&["merge", "--ff-only", &base_ref]).await;
                    }
                    Apply::Squash { .. } => catch_up(paths, team_dir, &base_ref).await,
                }
            }
            Ok(Applied::Done { commit: repo_git.rev_parse("HEAD").await?, branch: now })
        }
        MergeAttempt::Conflict(conflicts) => stop(format!(
            "Could not apply cleanly because {now} also changed: {}.{}",
            conflicts.join(", "),
            then(&format!("Have the team update its changes to match {now}"))
        )),
        MergeAttempt::Failed(out) => {
            let lower = out.stderr.to_ascii_lowercase();
            if lower.contains("untracked working tree files") || lower.contains("would be overwritten") {
                stop(format!("Your folder has local files that would be overwritten by these changes.{}", then("Move or save them first")))
            } else {
                stop(sanitize_git_error(&format!("Could not apply cleanly to {now}."), &out.stderr))
            }
        }
    }
}

/// Brings what the folder's branch holds now into the channel's worktree, so the next task starts from it and nothing
/// lands twice. One that would not merge cleanly is left as it was.
pub async fn catch_up(paths: &Paths, team_dir: &Path, base_ref: &str) {
    let message = format!("umbratic: bring in {}", base_ref.trim_start_matches("refs/heads/"));
    let _ = Git::new(paths, team_dir).try_merge(base_ref, Some(&message), true).await;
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
    let git = Git::new(paths, repo_root);
    let Some(remote) = detect_remote_name(git, Some(remote_branch_hint)).await? else { return Ok(Pushed::NoRemote) };
    let label = live_remote_label(paths, repo_root, Some(remote_branch_hint)).await.unwrap_or_else(|| "the remote".to_owned());
    Ok(match paths.git_with_timeout(repo_root, &["push", "-u", &remote, push_refspec], Duration::from_secs(60)).await {
        Ok(out) if out.success => Pushed::Done,
        Ok(out) => Pushed::Refused(plain_push_error(&out.stderr, target_label_branch, &label)),
        Err(_) => Pushed::Refused(format!("Uploading to {label} took too long. Check your connection and try again.")),
    })
}

/// What changed in `dir` from `from` to `to`.
pub async fn changed_between(paths: &Paths, dir: &Path, from: &str, to: &str) -> Result<Changed, String> {
    let numstat = Git::new(paths, dir).run(&["diff", "--numstat", "-z", "--no-renames", from, to], "Could not count the changes").await?;
    Ok(parse_numstat(&numstat, true))
}

/// What `commit` changed, as a unified diff, cut short as a run's diff is.
pub async fn commit_diff(paths: &Paths, repo_root: &Path, commit: &str) -> Result<String, String> {
    let shown =
        Git::new(paths, repo_root).run(&["show", "--format=", "--no-color", "--no-ext-diff", "--no-renames", commit], "Could not show these changes").await?;
    Ok(truncate_diff(shown.trim_start().to_owned()))
}

/// Takes the commit `commit` off `branch` again: off the end of the branch while it is still its newest and on no
/// remote, else with a commit that reverts it. The channel's worktree in `team_dir` follows.
pub async fn undo_landing(paths: &Paths, repo_root: &Path, team_dir: &Path, branch: &str, commit: &str) -> Result<Result<(), String>, String> {
    let (repo_git, team_git) = (Git::new(paths, repo_root), Git::new(paths, team_dir));
    match repo_git.head_branch().await {
        Some(now) if now == branch => {}
        Some(now) => return Ok(Err(format!("Your folder is on {now} now. Switch it back to {branch}, then press Undo again."))),
        None => return Ok(Err(format!("Your folder is not on a branch right now. Switch it back to {branch}, then press Undo again."))),
    }
    let head = repo_git.rev_parse("HEAD").await?;
    let parent = format!("{commit}^");
    let touched: Vec<String> =
        repo_git.raw(&["diff", "--name-only", "--no-renames", &parent, commit]).await?.stdout.lines().filter(|l| !l.is_empty()).map(str::to_owned).collect();
    let on_remote = repo_git.trimmed(&["branch", "-r", "--contains", commit]).await.is_some();
    let local = local_changes_in(repo_git, &parent, commit).await?;
    if !local.is_empty() {
        return Ok(Err(format!("Your folder has unsaved changes in {}. Save or undo them there, then press Undo again.", some_names(&local))));
    }

    if head == commit && !on_remote {
        let reset = repo_git.raw(&["reset", "--keep", &parent]).await?;
        if !reset.success {
            return Ok(Err(sanitize_git_error("Could not undo these changes.", &reset.stderr)));
        }
        if team_git.is_worktree().await && !team_git.with_identity(&["revert", "--no-edit", commit]).await.is_ok_and(|o| o.success) {
            let _ = team_git.raw(&["revert", "--abort"]).await;
        }
        return Ok(Ok(()));
    }

    let reverted = repo_git.with_identity(&["revert", "--no-edit", commit]).await?;
    if reverted.success {
        if team_git.is_worktree().await {
            catch_up(paths, team_dir, &format!("refs/heads/{branch}")).await;
        }
        return Ok(Ok(()));
    }
    let _ = repo_git.raw(&["revert", "--abort"]).await;
    if reverted.stderr.contains("local changes would be overwritten") {
        return Ok(Err("Your folder has changes staged for a commit. Commit or unstage them, then press Undo again.".to_owned()));
    }
    let mut since = Vec::new();
    if !touched.is_empty() {
        let mut args = vec!["diff", "--name-only", "--no-renames", commit, "HEAD", "--"];
        args.extend(touched.iter().map(String::as_str));
        if let Ok(out) = repo_git.raw(&args).await {
            since = out.stdout.lines().filter(|l| !l.is_empty()).map(str::to_owned).collect();
        }
    }
    Ok(Err(if since.is_empty() {
        sanitize_git_error("Could not undo these changes.", &reverted.stderr)
    } else {
        format!("{} changed since, in the same places, so these changes cannot be taken out on their own.", some_names(&since))
    }))
}

/// Pushes `commit` to the folder's remote as the branch `head`, and opens a pull request for it into `base`.
pub async fn open_pull_request(
    paths: &Paths,
    repo_root: &Path,
    (base, head): (&str, &str),
    commit: &str,
    (title, body): (&str, &str),
) -> Result<Result<Option<String>, String>, String> {
    match push_branch_to_remote(paths, repo_root, base, &format!("{commit}:refs/heads/{head}"), head).await? {
        Pushed::Done => {}
        Pushed::NoRemote => return Ok(Err("This folder is not connected to an online repository yet.".to_owned())),
        Pushed::Refused(error) => return Ok(Err(error)),
    }
    let Some(url) = remote_url(paths, repo_root, Some(base)).await else { return Ok(Ok(None)) };
    if let Some((host, path)) = remote_parts(&url).filter(|(host, _)| !host.is_empty()) {
        if paths.gh(repo_root, &["auth", "status", "--hostname", &host], Duration::from_secs(15)).await.is_some_and(|o| o.success) {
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
    let (team_git, repo_git) = (Git::new(paths, team_dir), Git::new(paths, repo_root));
    if !team_git.is_worktree().await {
        return Err("This channel does not have an active workspace yet.".to_owned());
    }
    let base_ref = format!("refs/heads/{base_branch}");
    if !repo_git.ref_exists(&base_ref).await? {
        return Err(format!("The starting branch {base_branch} was not found."));
    }
    snapshot_seat(paths, team_dir, None, "umbratic: save workspace changes", copy_ignored).await?;
    let _ = team_git.raw(&["merge", "--abort"]).await;
    match team_git.try_merge(&base_ref, None, false).await? {
        MergeAttempt::Clean => Ok(ConflictPrep::Clean),
        MergeAttempt::Conflict(files) => Ok(ConflictPrep::NeedsTeam { files }),
        MergeAttempt::Failed(out) => Err(sanitize_git_error(&format!("Could not prepare {base_branch} changes for conflict resolution."), &out.stderr)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::ChannelKind;

    async fn setup_repo(dir: &Path, branch: &str) -> Paths {
        let paths = Paths::resolve(false).await;
        std::fs::create_dir_all(dir).unwrap();
        for args in [
            &["init", "-b", branch][..],
            &["config", "user.name", "Tester"],
            &["config", "user.email", "tester@example.com"],
            // Git for Windows turns line endings into CRLF on checkout unless told otherwise; the tests compare bytes.
            &["config", "core.autocrlf", "false"],
        ] {
            assert!(paths.git(dir, args).await.unwrap().success);
        }
        std::fs::write(dir.join("README.md"), "hello\n").unwrap();
        std::fs::write(dir.join(".gitignore"), ".env\nnode_modules/\n").unwrap();
        assert!(paths.git(dir, &["add", "."]).await.unwrap().success);
        assert!(paths.git(dir, &["commit", "--no-verify", "-m", "initial"]).await.unwrap().success);
        paths
    }

    fn worktrees<'a>(paths: &'a Paths, store: &'a Store, data_dir: &'a Path) -> Worktrees<'a> {
        Worktrees { paths, store, data_dir }
    }

    fn channel(store: &Store, repo: &Path, name: &str) -> String {
        let project = store.add_project(name, Some(repo.to_str().unwrap()), &[], "seed", None).unwrap();
        store.add_channel(&project.id, ChannelKind::Channel, name, Some(repo.to_str().unwrap()), None, false).unwrap().id
    }

    #[test]
    fn remote_label_parsing() {
        for (url, expected) in [
            ("https://github.com/org/repo.git", Some("GitHub")),
            ("git@github.com:org/repo.git", Some("GitHub")),
            ("ssh://git@ssh.github.com:443/org/repo.git", Some("GitHub")),
            ("https://gitlab.com/org/repo.git", Some("GitLab")),
            ("git@gitlab.com:org/sub/repo.git", Some("GitLab")),
            ("https://bitbucket.org/org/repo.git", Some("Bitbucket")),
            ("https://git.sr.ht/~user/repo", Some("online")),
            ("/tmp/local-bare.git", Some("online")),
            ("   ", None),
        ] {
            assert_eq!(parse_remote_label(url).as_deref(), expected, "url={url}");
        }
    }

    #[test]
    fn branch_slug_normalizes_and_bounds() {
        for (input, expected) in [("Login Fix!", "login-fix"), ("   ---   ", "work"), ("🚀", "work")] {
            assert_eq!(branch_slug(input), expected);
        }
        assert_eq!(branch_slug(&"a".repeat(60)).len(), 40);
    }

    #[tokio::test]
    async fn non_git_and_unborn_repo_fall_back_gracefully() {
        let scratch = tempfile::tempdir().unwrap();
        let (plain, unborn) = (scratch.path().join("plain"), scratch.path().join("unborn"));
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
        let (data, repo) = (scratch.path().join("data"), scratch.path().join("repo"));
        let paths = setup_repo(&repo, "release/1.2").await;
        paths.git(&repo, &["remote", "add", "origin", "https://github.com/acme/demo.git"]).await.unwrap();

        std::fs::write(repo.join(".env"), "SECRET=123\n").unwrap();
        std::fs::write(repo.join(".env.unignored"), "TOKEN=456\n").unwrap();
        std::fs::write(repo.join("huge.env"), vec![b'x'; MAX_COPY_IGNORED_BYTES as usize + 1]).unwrap();
        #[cfg(unix)]
        std::os::unix::fs::symlink(repo.join(".env"), repo.join(".env.link")).unwrap();

        std::fs::create_dir_all(&data).unwrap();
        let store = Store::open(&data.join("umbratic.sqlite")).unwrap();
        let (ws1, ws2) = (channel(&store, &repo, "Login Fix"), channel(&store, &repo, "Login Fix"));

        let info = inspect_repo(&paths, &repo).await.unwrap().unwrap();
        assert_eq!(info.base_branch, "release/1.2");
        assert_eq!(info.remote_label.as_deref(), Some("GitHub"));

        let read_only =
            ensure_team_worktree(worktrees(&paths, &store, &data), &repo, &store.channel(&ws2).unwrap(), Access::Read, &[".env".into()]).await.unwrap();
        assert!(read_only.is_none());
        assert!(!team_dir(&data, &ws2).exists());

        let copy_patterns = vec![".env".into(), ".env.unignored".into(), "huge.env".into(), ".env.link".into()];
        let wt1 =
            ensure_team_worktree(worktrees(&paths, &store, &data), &repo, &store.channel(&ws1).unwrap(), Access::Auto, &copy_patterns).await.unwrap().unwrap();
        assert_eq!(wt1.branch, "umbratic/login-fix");
        assert_eq!(wt1.base_branch, "release/1.2");
        assert_eq!(std::fs::read_to_string(wt1.team_dir.join(".env")).unwrap(), "SECRET=123\n");
        assert_eq!(std::fs::read_to_string(wt1.team_dir.join(".env.unignored")).unwrap(), "TOKEN=456\n");
        assert!(!wt1.team_dir.join("huge.env").exists());
        assert!(!wt1.team_dir.join(".env.link").exists());

        let wt2 =
            ensure_team_worktree(worktrees(&paths, &store, &data), &repo, &store.channel(&ws2).unwrap(), Access::Auto, &copy_patterns).await.unwrap().unwrap();
        assert_eq!(wt2.branch, "umbratic/login-fix-2");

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
        let (data, repo) = (scratch.path().join("data"), scratch.path().join("repo"));
        let paths = setup_repo(&repo, "main").await;
        std::fs::create_dir_all(&data).unwrap();
        let store = Store::open(&data.join("umbratic.sqlite")).unwrap();
        let ws = channel(&store, &repo, "Feature");

        let wt =
            ensure_team_worktree(worktrees(&paths, &store, &data), &repo, &store.channel(&ws).unwrap(), Access::Auto, &[".env".into()]).await.unwrap().unwrap();
        let w1 = prepare_worker_worktree(worktrees(&paths, &store, &data), &wt, &ws, "worker-1", &[".env".into()]).await.unwrap();
        let w2 = prepare_worker_worktree(worktrees(&paths, &store, &data), &wt, &ws, "worker-2", &[".env".into()]).await.unwrap();

        std::fs::create_dir_all(w1.join("node_modules/pkg")).unwrap();
        std::fs::write(w1.join("node_modules/pkg/index.js"), "ok").unwrap();
        std::fs::write(w1.join("README.md"), "from worker 1\n").unwrap();
        std::fs::write(w1.join("extra.txt"), "w1\n").unwrap();
        let r1 = seat_ref(&ws, "worker-1");
        assert!(snapshot_seat(&paths, &w1, Some(&r1), "w1", &[".env".into()]).await.unwrap().committed);

        std::fs::write(w2.join("README.md"), "from worker 2\n").unwrap();
        let r2 = seat_ref(&ws, "worker-2");
        snapshot_seat(&paths, &w2, Some(&r2), "w2", &[".env".into()]).await.unwrap();
        assert_eq!(std::fs::read_to_string(repo.join("README.md")).unwrap(), "hello\n");

        assert!(matches!(merge_worker_into_team(&paths, &wt, &w1, ("worker-1", &r1), &[".env".into()]).await.unwrap(), MergeOutcome::Merged { .. }));
        store.set_seat_state(&ws, "worker-1", SeatState::Clean, None).unwrap();

        match merge_worker_into_team(&paths, &wt, &w2, ("worker-2", &r2), &[".env".into()]).await.unwrap() {
            MergeOutcome::Conflict { files } => assert_eq!(files, vec!["README.md".to_owned()]),
            other => panic!("expected Conflict for worker-2, got {other:?}"),
        }
        assert_eq!(std::fs::read_to_string(wt.team_dir.join("README.md")).unwrap(), "from worker 1\n");
        let w2_content = std::fs::read_to_string(w2.join("README.md")).unwrap();
        assert!(w2_content.contains("<<<<<<<"), "expected conflict markers in worker-2:\n{w2_content}");

        std::fs::write(w2.join("README.md"), "from worker 1 and 2\n").unwrap();
        snapshot_seat(&paths, &w2, Some(&r2), "resolve conflict", &[".env".into()]).await.unwrap();
        assert!(matches!(merge_worker_into_team(&paths, &wt, &w2, ("worker-2", &r2), &[".env".into()]).await.unwrap(), MergeOutcome::Merged { .. }));
        assert_eq!(std::fs::read_to_string(wt.team_dir.join("README.md")).unwrap(), "from worker 1 and 2\n");
        assert_eq!(std::fs::read_to_string(repo.join("README.md")).unwrap(), "hello\n");

        let diff = diff_since(&paths, &wt.team_dir, &wt.run_base_commit).await.unwrap().unwrap();
        assert_eq!(diff.files_changed, 2);
        let head = Git::new(&paths, &wt.team_dir).rev_parse("HEAD").await.unwrap();
        assert_eq!(diff_since(&paths, &wt.team_dir, &head).await.unwrap(), None);

        std::fs::write(w1.join("stray.tmp"), "remove me").unwrap();
        prepare_worker_worktree(worktrees(&paths, &store, &data), &wt, &ws, "worker-1", &[".env".into()]).await.unwrap();
        assert!(w1.join("node_modules/pkg/index.js").is_file());
        assert!(!w1.join("stray.tmp").exists());
        assert_eq!(std::fs::read_to_string(w1.join("README.md")).unwrap(), "from worker 1 and 2\n");

        std::fs::write(w1.join("wip.txt"), "keep wip").unwrap();
        store.set_seat_state(&ws, "worker-1", SeatState::Dirty, None).unwrap();
        prepare_worker_worktree(worktrees(&paths, &store, &data), &wt, &ws, "worker-1", &[".env".into()]).await.unwrap();
        assert_eq!(std::fs::read_to_string(w1.join("wip.txt")).unwrap(), "keep wip");

        let repo_git = Git::new(&paths, &repo);
        cleanup_channel(&paths, &data, &repo, &ws, (Some(&wt.branch), Some(&wt.base_branch))).await;
        assert!(!channel_root(&data, &ws).exists());
        assert!(repo_git.ref_exists(&format!("refs/heads/{}", wt.branch)).await.unwrap());
        assert!(!repo_git.ref_exists(&r1).await.unwrap());

        assert!(paths.git(&repo, &["merge", "--no-verify", &wt.branch]).await.unwrap().success);
        cleanup_channel(&paths, &data, &repo, &ws, (Some(&wt.branch), Some(&wt.base_branch))).await;
        assert!(!repo_git.ref_exists(&format!("refs/heads/{}", wt.branch)).await.unwrap());
    }

    #[tokio::test]
    async fn landing_summary_and_apply_to_base_edges() {
        let scratch = tempfile::tempdir().unwrap();
        let (data, repo) = (scratch.path().join("data"), scratch.path().join("repo"));
        let paths = setup_repo(&repo, "main").await;
        std::fs::create_dir_all(&data).unwrap();
        let store = Store::open(&data.join("umbratic.sqlite")).unwrap();
        let ws = channel(&store, &repo, "Feature");
        let wt =
            ensure_team_worktree(worktrees(&paths, &store, &data), &repo, &store.channel(&ws).unwrap(), Access::Auto, &[".env".into()]).await.unwrap().unwrap();

        assert_eq!(landing_summary(&paths, &wt.repo_root, &wt.branch, (&wt.base_branch, &wt.base_commit), "run1").await.unwrap(), None);

        std::fs::write(wt.team_dir.join("README.md"), "hello\nworld\n").unwrap();
        std::fs::write(wt.team_dir.join("added.txt"), "one\ntwo\n").unwrap();
        snapshot_seat(&paths, &wt.team_dir, None, "work", &[".env".into()]).await.unwrap();

        let summary = landing_summary(&paths, &wt.repo_root, &wt.branch, (&wt.base_branch, &wt.base_commit), "run1").await.unwrap().unwrap();
        assert_eq!(summary.status, LandingStatus::Ready);
        assert_eq!(summary.files_changed, 2);
        assert_eq!(summary.insertions, 3);
        assert_eq!(summary.deletions, 0);
        assert_eq!(summary.remote_label, None);

        std::fs::write(repo.join("README.md"), "dirty host\n").unwrap();
        let merge = Apply::Merge { branch: &wt.branch, message: "umbratic: Feature" };
        let dirty = apply_to_base(&paths, (&repo, &wt.team_dir), Some(&wt.base_branch), &[".env".into()], merge).await.unwrap();
        assert!(matches!(&dirty, Applied::Stopped { reason, .. } if reason.contains("unsaved changes")), "{dirty:?}");
        assert!(!repo.join("added.txt").exists());

        assert!(paths.git(&repo, &["checkout", "--", "README.md"]).await.unwrap().success);
        assert!(paths.git(&repo, &["checkout", "--detach", "HEAD"]).await.unwrap().success);
        let detached = apply_to_base(&paths, (&repo, &wt.team_dir), Some(&wt.base_branch), &[".env".into()], merge).await.unwrap();
        assert!(matches!(&detached, Applied::Stopped { branch: None, reason } if reason.contains("not on a branch")), "{detached:?}");

        assert!(paths.git(&repo, &["checkout", "-b", "feature/next", "main"]).await.unwrap().success);
        let asked = apply_to_base(&paths, (&repo, &wt.team_dir), Some(&wt.base_branch), &[".env".into()], merge).await.unwrap();
        assert_eq!(asked, Applied::Moved { now: "feature/next".to_owned() });
        assert!(!repo.join("added.txt").exists());
        assert_eq!(folder_branch(&paths, &repo).await.as_deref(), Some("feature/next"));

        let applied = apply_to_base(&paths, (&repo, &wt.team_dir), Some("feature/next"), &[".env".into()], merge).await.unwrap();
        assert!(matches!(&applied, Applied::Done { branch, .. } if branch == "feature/next"), "{applied:?}");
        assert_eq!(std::fs::read_to_string(repo.join("added.txt")).unwrap(), "one\ntwo\n");
        assert_eq!(folder_branch(&paths, &repo).await.as_deref(), Some("feature/next"));
        assert!(!paths.git(&repo, &["cat-file", "-e", "main:added.txt"]).await.unwrap().success);

        assert!(paths.git(&repo, &["checkout", "main"]).await.unwrap().success);
        let applied = apply_to_base(&paths, (&repo, &wt.team_dir), Some(&wt.base_branch), &[".env".into()], merge).await.unwrap();
        assert!(matches!(&applied, Applied::Done { branch, .. } if branch == "main"), "{applied:?}");
        assert_eq!(std::fs::read_to_string(repo.join("added.txt")).unwrap(), "one\ntwo\n");

        let again = |stored: StoredChannel| {
            let (paths, store, data, repo) = (&paths, &store, &data, &repo);
            async move { ensure_team_worktree(worktrees(paths, store, data), repo, &stored, Access::Auto, &[".env".into()]).await.unwrap().unwrap() }
        };
        assert_eq!(store.channel(&ws).unwrap().base_branch.as_deref(), Some("main"));
        assert!(paths.git(&repo, &["checkout", "feature/next"]).await.unwrap().success);
        assert_eq!(again(store.channel(&ws).unwrap()).await.base_branch, "feature/next");
        assert_eq!(store.channel(&ws).unwrap().base_branch.as_deref(), Some("feature/next"));
        assert!(paths.git(&repo, &["checkout", "--detach", "HEAD"]).await.unwrap().success);
        assert_eq!(again(store.channel(&ws).unwrap()).await.base_branch, "feature/next");
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn snapshot_leaves_out_links_to_outside_the_workspace() {
        use std::os::unix::fs::symlink;
        let scratch = tempfile::tempdir().unwrap();
        let (data, repo) = (scratch.path().join("data"), scratch.path().join("repo"));
        let paths = setup_repo(&repo, "main").await;
        std::fs::create_dir_all(repo.join("node_modules/pkg")).unwrap();
        std::fs::create_dir_all(&data).unwrap();
        let store = Store::open(&data.join("umbratic.sqlite")).unwrap();
        let ws = channel(&store, &repo, "Links");
        let wt = ensure_team_worktree(worktrees(&paths, &store, &data), &repo, &store.channel(&ws).unwrap(), Access::Auto, &[]).await.unwrap().unwrap();

        symlink(repo.join("node_modules"), wt.team_dir.join("node_modules")).unwrap();
        std::fs::create_dir_all(wt.team_dir.join("sub")).unwrap();
        symlink("../../elsewhere", wt.team_dir.join("sub/up")).unwrap();
        assert!(!snapshot_seat(&paths, &wt.team_dir, None, "links", &[]).await.unwrap().committed);

        symlink("README.md", wt.team_dir.join("readme-link")).unwrap();
        symlink("../README.md", wt.team_dir.join("sub/readme-link")).unwrap();
        assert!(snapshot_seat(&paths, &wt.team_dir, None, "links", &[]).await.unwrap().committed);
        let listed = paths.git(&wt.team_dir, &["ls-files"]).await.unwrap().stdout;
        assert_eq!(listed.lines().collect::<Vec<_>>(), vec![".gitignore", "README.md", "readme-link", "sub/readme-link"]);
        assert!(wt.team_dir.join("node_modules").is_symlink());
    }

    #[tokio::test]
    async fn the_persons_own_worktrees_are_left_alone() {
        let scratch = tempfile::tempdir().unwrap();
        let (data, repo) = (scratch.path().join("data"), scratch.path().join("repo"));
        let paths = setup_repo(&repo, "main").await;
        std::fs::create_dir_all(&data).unwrap();
        let store = Store::open(&data.join("umbratic.sqlite")).unwrap();
        let ws = channel(&store, &repo, "Mine");

        let (away, here) = (scratch.path().join("away"), scratch.path().join("here"));
        assert!(paths.git(&repo, &["worktree", "add", "-b", "away", away.to_str().unwrap()]).await.unwrap().success);
        assert!(paths.git(&repo, &["worktree", "add", "-b", "here", here.to_str().unwrap()]).await.unwrap().success);
        std::fs::remove_dir_all(&away).unwrap();
        std::fs::write(here.join("unsaved.txt"), "mine\n").unwrap();
        let theirs = |list: &str| list.lines().filter(|line| line.starts_with("worktree ") && (line.ends_with("/away") || line.ends_with("/here"))).count();

        let wt = ensure_team_worktree(worktrees(&paths, &store, &data), &repo, &store.channel(&ws).unwrap(), Access::Auto, &[]).await.unwrap().unwrap();
        std::fs::remove_dir_all(&wt.team_dir).unwrap();
        let again = ensure_team_worktree(worktrees(&paths, &store, &data), &repo, &store.channel(&ws).unwrap(), Access::Auto, &[]).await.unwrap().unwrap();
        assert!(Git::new(&paths, &again.team_dir).is_worktree().await);
        assert_eq!(again.branch, wt.branch);
        prepare_worker_worktree(worktrees(&paths, &store, &data), &wt, &ws, "worker-1", &[]).await.unwrap();
        assert_eq!(theirs(&paths.git(&repo, &["worktree", "list", "--porcelain"]).await.unwrap().stdout), 2);

        cleanup_channel(&paths, &data, &repo, &ws, (Some(&wt.branch), Some(&wt.base_branch))).await;
        let after = paths.git(&repo, &["worktree", "list", "--porcelain"]).await.unwrap().stdout;
        assert!(!after.contains("/worktrees/"), "{after}");
        assert_eq!(theirs(&after), 2, "{after}");
        assert_eq!(std::fs::read_to_string(here.join("unsaved.txt")).unwrap(), "mine\n");

        for bad in [scratch.path().to_str().unwrap(), "..", ""] {
            cleanup_channel(&paths, &data, &repo, bad, (None, None)).await;
        }
        assert_eq!(theirs(&paths.git(&repo, &["worktree", "list", "--porcelain"]).await.unwrap().stdout), 2);
        assert_eq!(std::fs::read_to_string(here.join("unsaved.txt")).unwrap(), "mine\n");
        assert!(data.join("umbratic.sqlite").is_file());
    }

    #[tokio::test]
    async fn apply_keeps_ignored_local_files() {
        let scratch = tempfile::tempdir().unwrap();
        let (data, repo) = (scratch.path().join("data"), scratch.path().join("repo"));
        let paths = setup_repo(&repo, "main").await;
        std::fs::create_dir_all(&data).unwrap();
        let store = Store::open(&data.join("umbratic.sqlite")).unwrap();
        let ws = channel(&store, &repo, "Local");
        let wt = ensure_team_worktree(worktrees(&paths, &store, &data), &repo, &store.channel(&ws).unwrap(), Access::Auto, &[]).await.unwrap().unwrap();

        std::fs::create_dir_all(repo.join("node_modules/pkg")).unwrap();
        std::fs::write(repo.join("node_modules/pkg/index.js"), "installed").unwrap();
        std::fs::write(repo.join(".env"), "SECRET=mine\n").unwrap();

        std::fs::write(wt.team_dir.join("node_modules"), "a file where the folder is\n").unwrap();
        std::fs::write(wt.team_dir.join(".env"), "SECRET=theirs\n").unwrap();
        std::fs::write(wt.team_dir.join("added.txt"), "one\n").unwrap();
        assert!(paths.git(&wt.team_dir, &["add", "-f", ".env"]).await.unwrap().success);
        snapshot_seat(&paths, &wt.team_dir, None, "work", &[]).await.unwrap();
        let merge = Apply::Merge { branch: &wt.branch, message: "umbratic: Local" };
        let head = Git::new(&paths, &repo).rev_parse("HEAD").await.unwrap();

        let kept = |repo: &Path| {
            assert_eq!(std::fs::read_to_string(repo.join("node_modules/pkg/index.js")).unwrap(), "installed");
            assert_eq!(std::fs::read_to_string(repo.join(".env")).unwrap(), "SECRET=mine\n");
            assert!(!repo.join("added.txt").exists());
        };

        let stopped = apply_to_base(&paths, (&repo, &wt.team_dir), Some(&wt.base_branch), &[], merge).await.unwrap();
        let Applied::Stopped { reason: error, .. } = &stopped else { panic!("{stopped:?}") };
        assert!(error.contains("local files") && error.contains("node_modules") && error.contains(".env"), "{error}");
        assert_eq!(Git::new(&paths, &repo).rev_parse("HEAD").await.unwrap(), head);
        kept(&repo);

        std::fs::write(repo.join("README.md"), "hello\nagain\n").unwrap();
        assert!(paths.git(&repo, &["commit", "--no-verify", "-am", "host commit"]).await.unwrap().success);
        assert!(matches!(apply_to_base(&paths, (&repo, &wt.team_dir), Some(&wt.base_branch), &[], merge).await.unwrap(), Applied::Stopped { .. }));
        kept(&repo);

        std::fs::remove_dir_all(repo.join("node_modules")).unwrap();
        std::fs::remove_file(repo.join(".env")).unwrap();
        assert!(matches!(apply_to_base(&paths, (&repo, &wt.team_dir), Some(&wt.base_branch), &[], merge).await.unwrap(), Applied::Done { .. }));
        assert_eq!(std::fs::read_to_string(repo.join("added.txt")).unwrap(), "one\n");
        assert_eq!(std::fs::read_to_string(repo.join(".env")).unwrap(), "SECRET=theirs\n");
    }

    #[tokio::test]
    async fn push_branch_and_prepare_conflict_resolution_with_bare_remote() {
        let scratch = tempfile::tempdir().unwrap();
        let (data, repo, bare) = (scratch.path().join("data"), scratch.path().join("repo"), scratch.path().join("remote.git"));
        let paths = setup_repo(&repo, "release/1.2").await;
        assert!(paths.git(scratch.path(), &["init", "--bare", bare.to_str().unwrap()]).await.unwrap().success);
        assert!(paths.git(&repo, &["remote", "add", "origin", bare.to_str().unwrap()]).await.unwrap().success);
        assert!(paths.git(&repo, &["push", "-u", "origin", "release/1.2"]).await.unwrap().success);

        std::fs::create_dir_all(&data).unwrap();
        let store = Store::open(&data.join("umbratic.sqlite")).unwrap();
        let ws = channel(&store, &repo, "ConflictFeature");
        let wt =
            ensure_team_worktree(worktrees(&paths, &store, &data), &repo, &store.channel(&ws).unwrap(), Access::Auto, &[".env".into()]).await.unwrap().unwrap();

        std::fs::write(repo.join("README.md"), "host upstream change\n").unwrap();
        assert!(paths.git(&repo, &["add", "README.md"]).await.unwrap().success);
        assert!(paths.git(&repo, &["commit", "--no-verify", "-m", "host commit"]).await.unwrap().success);

        std::fs::write(wt.team_dir.join("README.md"), "team conflicting change\n").unwrap();
        snapshot_seat(&paths, &wt.team_dir, None, "team edit", &[".env".into()]).await.unwrap();

        let summary = landing_summary(&paths, &repo, &wt.branch, (&wt.base_branch, &wt.base_commit), "run2").await.unwrap().unwrap();
        assert_eq!(summary.remote_label.as_deref(), Some("online"));

        let merge = Apply::Merge { branch: &wt.branch, message: "umbratic: ConflictFeature" };
        let conflicted = apply_to_base(&paths, (&repo, &wt.team_dir), Some(&wt.base_branch), &[".env".into()], merge).await.unwrap();
        let Applied::Stopped { reason, .. } = &conflicted else { panic!("{conflicted:?}") };
        assert!(reason.contains("README.md"));
        assert!(!reason.to_ascii_lowercase().contains("origin") && !reason.to_ascii_lowercase().contains("worktree"));
        assert_eq!(std::fs::read_to_string(repo.join("README.md")).unwrap(), "host upstream change\n");

        match prepare_conflict_resolution(&paths, &wt.team_dir, &repo, &wt.base_branch, &[".env".into()]).await.unwrap() {
            ConflictPrep::NeedsTeam { files } => assert_eq!(files, vec!["README.md".to_owned()]),
            other => panic!("expected NeedsTeam, got {other:?}"),
        }
        assert!(std::fs::read_to_string(wt.team_dir.join("README.md")).unwrap().contains("<<<<<<<"));
        assert_eq!(std::fs::read_to_string(repo.join("README.md")).unwrap(), "host upstream change\n");

        std::fs::write(wt.team_dir.join("README.md"), "combined clean change\n").unwrap();
        snapshot_seat(&paths, &wt.team_dir, None, "resolve conflict", &[".env".into()]).await.unwrap();
        assert!(matches!(apply_to_base(&paths, (&repo, &wt.team_dir), Some(&wt.base_branch), &[".env".into()], merge).await.unwrap(), Applied::Done { .. }));
        assert_eq!(std::fs::read_to_string(repo.join("README.md")).unwrap(), "combined clean change\n");
        assert_eq!(push_branch_to_remote(&paths, &repo, &wt.base_branch, "refs/heads/release/1.2", &wt.base_branch).await.unwrap(), Pushed::Done);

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

            let Pushed::Refused(msg) = push_branch_to_remote(&paths, &repo, &wt.base_branch, "refs/heads/release/1.2", &wt.base_branch).await.unwrap() else {
                panic!("expected Refused")
            };
            assert!(!msg.to_ascii_lowercase().contains("origin") && !msg.to_ascii_lowercase().contains("worktree"), "{msg}");

            let spec = format!("refs/heads/{0}:refs/heads/{0}", wt.branch);
            assert_eq!(push_branch_to_remote(&paths, &repo, &wt.base_branch, &spec, &wt.branch).await.unwrap(), Pushed::Done);
        }
    }

    async fn git_ok(paths: &Paths, dir: &Path, args: &[&str]) -> String {
        let out = paths.git(dir, args).await.unwrap();
        assert!(out.success, "git {args:?}: {}", out.stderr);
        out.stdout.trim().to_owned()
    }

    async fn task_work(paths: &Paths, team_dir: &Path, change: impl FnOnce(&Path)) -> (String, String) {
        let from = Git::new(paths, team_dir).rev_parse("HEAD").await.unwrap();
        change(team_dir);
        snapshot_seat(paths, team_dir, None, "umbratic: worker-1 work", &[]).await.unwrap();
        (from, Git::new(paths, team_dir).rev_parse("HEAD").await.unwrap())
    }

    async fn squash(paths: &Paths, repo: &Path, team_dir: &Path, range: &(String, String), title: &str) -> Applied {
        apply_to_base(paths, (repo, team_dir), None, &[], Apply::Squash { from: &range.0, to: &range.1, title }).await.unwrap()
    }

    #[tokio::test]
    async fn a_task_lands_as_one_commit_and_the_next_builds_on_it() {
        let scratch = tempfile::tempdir().unwrap();
        let (data, repo) = (scratch.path().join("data"), scratch.path().join("repo"));
        let paths = setup_repo(&repo, "main").await;
        std::fs::write(repo.join("notes.txt"), "one\ntwo\nthree\n").unwrap();
        git_ok(&paths, &repo, &["add", "."]).await;
        git_ok(&paths, &repo, &["commit", "--no-verify", "-m", "notes"]).await;
        std::fs::create_dir_all(&data).unwrap();
        let store = Store::open(&data.join("umbratic.sqlite")).unwrap();
        let ws = channel(&store, &repo, "Land");
        let wt = ensure_team_worktree(worktrees(&paths, &store, &data), &repo, &store.channel(&ws).unwrap(), Access::Auto, &[]).await.unwrap().unwrap();
        let start = Git::new(&paths, &repo).rev_parse("HEAD").await.unwrap();

        let first = {
            let from = Git::new(&paths, &wt.team_dir).rev_parse("HEAD").await.unwrap();
            std::fs::write(wt.team_dir.join("added.txt"), "a\n").unwrap();
            snapshot_seat(&paths, &wt.team_dir, None, "umbratic: worker-1 work", &[]).await.unwrap();
            std::fs::write(wt.team_dir.join("added.txt"), "a\nb\n").unwrap();
            snapshot_seat(&paths, &wt.team_dir, None, "umbratic: worker-2 work", &[]).await.unwrap();
            (from, Git::new(&paths, &wt.team_dir).rev_parse("HEAD").await.unwrap())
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
        assert_eq!(
            changed_between(&paths, &repo, &format!("{commit}^"), &commit).await.unwrap(),
            Changed { files: vec!["added.txt".to_owned()], files_changed: 1, insertions: 2, deletions: 0 }
        );
        assert!(commit_diff(&paths, &repo, &commit).await.unwrap().contains("+++ b/added.txt"));
        assert_eq!(git_ok(&paths, &wt.team_dir, &["symbolic-ref", "--short", "HEAD"]).await, wt.branch);
        assert!(paths.git(&wt.team_dir, &["merge-base", "--is-ancestor", &commit, "HEAD"]).await.unwrap().success);

        let second = task_work(&paths, &wt.team_dir, |dir| std::fs::write(dir.join("notes.txt"), "one\ntwo\nthree\nfour\n").unwrap()).await;
        let Applied::Done { commit: next, .. } = squash(&paths, &repo, &wt.team_dir, &second, "Add four").await else { panic!() };
        assert_eq!(git_ok(&paths, &repo, &["rev-parse", "main~1"]).await, commit);
        assert_eq!(changed_between(&paths, &repo, &format!("{next}^"), &next).await.unwrap().files, ["notes.txt"]);
        assert_eq!(squash(&paths, &repo, &wt.team_dir, &second, "Add four").await, Applied::Nothing);

        let third = task_work(&paths, &wt.team_dir, |dir| std::fs::write(dir.join("README.md"), "hello\nteam\n").unwrap()).await;
        let head = Git::new(&paths, &repo).rev_parse("HEAD").await.unwrap();
        let Applied::Stopped { branch, reason } = squash(&paths, &repo, &wt.team_dir, &third, "Greet").await else { panic!() };
        assert_eq!(branch.as_deref(), Some("main"));
        assert_eq!(reason, "Your folder has unsaved changes in README.md, which these changes also change.");
        assert_eq!(Git::new(&paths, &repo).rev_parse("HEAD").await.unwrap(), head);
        assert_eq!(std::fs::read_to_string(repo.join("README.md")).unwrap(), "hello\nmine\n");

        std::fs::write(repo.join("README.md"), "hello\n").unwrap();
        let fourth = task_work(&paths, &wt.team_dir, |dir| std::fs::write(dir.join("scratch.txt"), "theirs\n").unwrap()).await;
        let range = (third.0.clone(), fourth.1.clone());
        let Applied::Stopped { reason, .. } = squash(&paths, &repo, &wt.team_dir, &range, "Greet").await else { panic!() };
        assert!(reason.contains("local files") && reason.contains("scratch.txt"), "{reason}");
        assert_eq!(std::fs::read_to_string(repo.join("scratch.txt")).unwrap(), "draft\n");

        std::fs::remove_file(repo.join("scratch.txt")).unwrap();
        std::fs::write(repo.join("README.md"), "hello\nhost\n").unwrap();
        git_ok(&paths, &repo, &["commit", "--no-verify", "-am", "host"]).await;
        let team_head = Git::new(&paths, &wt.team_dir).rev_parse("HEAD").await.unwrap();
        let Applied::Stopped { reason, .. } = squash(&paths, &repo, &wt.team_dir, &range, "Greet").await else { panic!() };
        assert!(reason.starts_with("main has changed in README.md since this task started"), "{reason}");
        assert_eq!(std::fs::read_to_string(repo.join("README.md")).unwrap(), "hello\nhost\n");
        assert_eq!(Git::new(&paths, &wt.team_dir).rev_parse("HEAD").await.unwrap(), team_head);
        assert_eq!(git_ok(&paths, &wt.team_dir, &["status", "--porcelain"]).await, "");

        git_ok(&paths, &repo, &["merge", "--no-verify", "--no-edit", "-X", "ours", &range.1]).await;
        assert_eq!(squash(&paths, &repo, &wt.team_dir, &range, "Greet").await, Applied::Nothing);

        git_ok(&paths, &repo, &["checkout", "--detach", "HEAD"]).await;
        let Applied::Stopped { branch: None, reason } = squash(&paths, &repo, &wt.team_dir, &range, "Greet").await else { panic!() };
        assert!(reason.contains("not on a branch"), "{reason}");
    }

    #[tokio::test]
    async fn undo_resets_reverts_or_says_why_not() {
        let scratch = tempfile::tempdir().unwrap();
        let (data, repo, bare) = (scratch.path().join("data"), scratch.path().join("repo"), scratch.path().join("remote.git"));
        let paths = setup_repo(&repo, "main").await;
        git_ok(&paths, scratch.path(), &["init", "--bare", bare.to_str().unwrap()]).await;
        git_ok(&paths, &repo, &["remote", "add", "origin", bare.to_str().unwrap()]).await;
        git_ok(&paths, &repo, &["push", "-u", "origin", "main"]).await;
        std::fs::create_dir_all(&data).unwrap();
        let store = Store::open(&data.join("umbratic.sqlite")).unwrap();
        let ws = channel(&store, &repo, "Undo");
        let wt = ensure_team_worktree(worktrees(&paths, &store, &data), &repo, &store.channel(&ws).unwrap(), Access::Auto, &[]).await.unwrap().unwrap();
        let start = Git::new(&paths, &repo).rev_parse("HEAD").await.unwrap();

        let range = task_work(&paths, &wt.team_dir, |dir| std::fs::write(dir.join("a.txt"), "a\n").unwrap()).await;
        let Applied::Done { commit, .. } = squash(&paths, &repo, &wt.team_dir, &range, "Add a").await else { panic!() };
        std::fs::write(repo.join("README.md"), "hello\nmine\n").unwrap();
        std::fs::write(repo.join("a.txt"), "a\nmine\n").unwrap();
        assert_eq!(
            undo_landing(&paths, &repo, &wt.team_dir, "main", &commit).await.unwrap().unwrap_err(),
            "Your folder has unsaved changes in a.txt. Save or undo them there, then press Undo again."
        );
        std::fs::write(repo.join("a.txt"), "a\n").unwrap();
        assert_eq!(undo_landing(&paths, &repo, &wt.team_dir, "main", &commit).await.unwrap(), Ok(()));
        assert_eq!(Git::new(&paths, &repo).rev_parse("HEAD").await.unwrap(), start);
        assert!(!repo.join("a.txt").exists());
        assert_eq!(std::fs::read_to_string(repo.join("README.md")).unwrap(), "hello\nmine\n");
        assert!(!wt.team_dir.join("a.txt").exists());

        let range = task_work(&paths, &wt.team_dir, |dir| std::fs::write(dir.join("b.txt"), "b\n").unwrap()).await;
        let Applied::Done { commit, .. } = squash(&paths, &repo, &wt.team_dir, &range, "Add b").await else { panic!() };
        assert_eq!(push_branch_to_remote(&paths, &repo, "main", "refs/heads/main", "main").await.unwrap(), Pushed::Done);
        assert_eq!(git_ok(&paths, &bare, &["rev-parse", "main"]).await, commit);
        assert_eq!(undo_landing(&paths, &repo, &wt.team_dir, "main", &commit).await.unwrap(), Ok(()));
        assert_eq!(git_ok(&paths, &repo, &["rev-parse", "HEAD~1"]).await, commit);
        assert!(!repo.join("b.txt").exists());
        assert_eq!(std::fs::read_to_string(repo.join("README.md")).unwrap(), "hello\nmine\n");

        let range = task_work(&paths, &wt.team_dir, |dir| std::fs::write(dir.join("c.txt"), "c\n").unwrap()).await;
        let Applied::Done { commit, .. } = squash(&paths, &repo, &wt.team_dir, &range, "Add c").await else { panic!() };
        std::fs::write(repo.join("c.txt"), "c, edited\n").unwrap();
        git_ok(&paths, &repo, &["commit", "--no-verify", "-m", "edit c", "c.txt"]).await;
        let head = Git::new(&paths, &repo).rev_parse("HEAD").await.unwrap();
        assert_eq!(
            undo_landing(&paths, &repo, &wt.team_dir, "main", &commit).await.unwrap().unwrap_err(),
            "c.txt changed since, in the same places, so these changes cannot be taken out on their own."
        );
        assert_eq!(Git::new(&paths, &repo).rev_parse("HEAD").await.unwrap(), head);
        assert_eq!(std::fs::read_to_string(repo.join("c.txt")).unwrap(), "c, edited\n");
        assert_eq!(git_ok(&paths, &repo, &["status", "--porcelain", "--untracked-files=no"]).await, "M README.md");
    }

    #[cfg(unix)]
    async fn stand_ins(dir: &Path, auth_code: u8) -> Paths {
        use std::os::unix::fs::PermissionsExt;
        let real = Paths::resolve(false).await.find("git").unwrap();
        std::fs::create_dir_all(dir).unwrap();
        let log = dir.join("gh.log");
        for (name, body) in [
            ("git", format!("#!/bin/sh\nexec '{}' \"$@\"\n", real.display())),
            (
                "gh",
                format!(
                    "#!/bin/sh\necho \"$@\" >> '{}'\ncase \"$1\" in\n  auth) exit {auth_code} ;;\n  pr) echo 'https://github.com/acme/demo/pull/7' ;;\nesac\n",
                    log.display()
                ),
            ),
        ] {
            std::fs::write(dir.join(name), body).unwrap();
            std::fs::set_permissions(dir.join(name), std::fs::Permissions::from_mode(0o755)).unwrap();
        }
        Paths::within(vec![dir.to_path_buf()])
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn open_pull_request_with_and_without_gh() {
        let scratch = tempfile::tempdir().unwrap();
        let (repo, bare) = (scratch.path().join("repo"), scratch.path().join("remote.git"));
        let real = setup_repo(&repo, "main").await;
        git_ok(&real, scratch.path(), &["init", "--bare", bare.to_str().unwrap()]).await;
        git_ok(&real, &repo, &["remote", "add", "origin", "https://github.com/acme/demo.git"]).await;
        git_ok(&real, &repo, &["config", "remote.origin.pushurl", bare.to_str().unwrap()]).await;
        std::fs::write(repo.join("a.txt"), "a\n").unwrap();
        git_ok(&real, &repo, &["add", "."]).await;
        git_ok(&real, &repo, &["commit", "--no-verify", "-m", "Add a"]).await;
        let commit = Git::new(&real, &repo).rev_parse("HEAD").await.unwrap();
        let open = |paths: Paths, head: &'static str| {
            let (repo, commit) = (repo.clone(), commit.clone());
            async move { open_pull_request(&paths, &repo, ("main", head), &commit, ("Add a", "Please add a.")).await.unwrap() }
        };

        let none = scratch.path().join("none");
        let paths = stand_ins(&none, 1).await;
        std::fs::remove_file(none.join("gh")).unwrap();
        assert_eq!(open(paths, "umbratic/land/task-1").await, Ok(Some("https://github.com/acme/demo/compare/main...umbratic/land/task-1?expand=1".to_owned())));
        assert_eq!(git_ok(&real, &bare, &["rev-parse", "umbratic/land/task-1"]).await, commit);
        assert!(!real.git(&repo, &["rev-parse", "--verify", "refs/heads/umbratic/land/task-1"]).await.unwrap().success);

        let out = scratch.path().join("out");
        assert_eq!(
            open(stand_ins(&out, 1).await, "umbratic/land/task-2").await,
            Ok(Some("https://github.com/acme/demo/compare/main...umbratic/land/task-2?expand=1".to_owned()))
        );
        assert_eq!(std::fs::read_to_string(out.join("gh.log")).unwrap(), "auth status --hostname github.com\n");

        let signed = scratch.path().join("in");
        assert_eq!(open(stand_ins(&signed, 0).await, "umbratic/land/task-3").await, Ok(Some("https://github.com/acme/demo/pull/7".to_owned())));
        assert!(std::fs::read_to_string(signed.join("gh.log"))
            .unwrap()
            .ends_with("pr create --repo github.com/acme/demo --base main --head umbratic/land/task-3 --title Add a --body Please add a.\n"));

        git_ok(&real, &repo, &["remote", "set-url", "origin", "https://git.example.com/acme/demo.git"]).await;
        git_ok(&real, &repo, &["config", "remote.origin.pushurl", bare.to_str().unwrap()]).await;
        assert_eq!(open(stand_ins(&scratch.path().join("other"), 1).await, "umbratic/land/task-4").await, Ok(None));
        assert_eq!(remote_place("https://git.example.com/acme/demo.git").as_deref(), Some("git.example.com/acme/demo"));
        assert_eq!(remote_place("git@github.com:acme/demo.git").as_deref(), Some("github.com/acme/demo"));
        assert_eq!(remote_place(bare.to_str().unwrap()).as_deref(), Some("remote"));
    }
}
