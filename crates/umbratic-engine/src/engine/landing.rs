//! Landing changes for both DMs (channels) and tasks, plus task git actions (apply, undo, push, open PR, diff).

use super::*;

/// Post-landing git operations on a task's applied commit.
enum TaskGitAction {
    Undo,
    Push,
    OpenPr,
}

/// The paths a change report names, one a line: `M path`, `XY path` or ` path | 3 +-`.
fn stat_files(stat: &str) -> Vec<String> {
    stat.lines()
        .filter_map(|line| match line.split_once(" | ") {
            Some((path, _)) => Some(path.trim()),
            None if line.contains("changed,") => None,
            None => line.trim_start().split_once(' ').map(|(_, path)| path.trim()),
        })
        .filter(|path| !path.is_empty())
        .fold(Vec::new(), |mut files: Vec<String>, path| {
            if !files.iter().any(|file| file == path) {
                files.push(path.to_owned());
            }
            files
        })
}

impl Engine {
    /// Shows the landing card for what the channel's branch holds now, when `wt` changed since it was opened.
    pub(super) async fn finalize_run_landing(&self, channel_id: &str, run_id: &str, wt: &ActiveWorktree) {
        if worktrees::diff_since(self.paths(), &wt.team_dir, &wt.run_base_commit).await.ok().flatten().is_none() {
            return;
        }
        if let Ok(summary) = worktrees::landing_summary(self.paths(), &wt.repo_root, &wt.branch, (&wt.base_branch, &wt.base_commit), run_id).await {
            let _ = self.store.set_channel_landing(channel_id, summary.as_ref());
        }
    }

    /// Acts on a DM's landing card: what its worktree's branch holds goes to the folder's branch, to its remote, or
    /// stays apart. A channel's tasks land by themselves.
    pub(super) async fn land_channel(self: &Arc<Self>, id: &str, action: LandingAction, paths: &Paths) -> Answer<Channel> {
        if held(&self.runs).contains_key(id) {
            return Err("Wait for the team to finish before applying changes.".to_owned());
        }
        let stored = self.store.channel(id)?;
        if stored.kind != ChannelKind::Dm {
            return Err("A channel's changes land as each task is done.".to_owned());
        }
        let settings = self.settings()?;
        let folder = self.folder_of(&stored);
        let repo_root = worktrees::inspect_repo(paths, &folder).await?.map(|info| info.root).unwrap_or(folder);
        let resolved = match stored.landing.clone() {
            Some(landing) => Some(landing),
            None => match (stored.branch.as_deref(), stored.base_branch.as_deref(), stored.base_commit.as_deref()) {
                (Some(branch), Some(base_branch), Some(base_commit)) => {
                    let now = worktrees::folder_branch(paths, &repo_root).await;
                    worktrees::landing_summary(paths, &repo_root, branch, (now.as_deref().unwrap_or(base_branch), base_commit), "").await?
                }
                _ => None,
            },
        };
        let Some(landing) = resolved else {
            return Err("There are no changes to apply for this channel.".to_owned());
        };

        let (landing, conflicts) = {
            let merge_lock = self.merge_lock(id);
            let _merge = merge_lock.lock().await;
            if held(&self.runs).contains_key(id) {
                return Err("Wait for the team to finish before applying changes.".to_owned());
            }
            let repo_lock = self.repo_lock(&repo_root);
            let _repo = repo_lock.lock().await;
            self.run_channel_action((paths, &repo_root, &stored, &settings.copy_ignored), landing, action).await?
        };

        if let Some((files, base_branch)) = conflicts {
            self.store.set_channel_landing(id, None)?;
            self.changed_channel(id);
            let prompt = format!(
                "Applying our changes to `{base_branch}` hit merge conflicts in: {}.\n\n\
                 `{base_branch}` has already been merged into this workspace with conflict markers in place. \
                 Resolve every conflict cleanly in your workspace, verify tests or checks pass, and do not switch branches.",
                files.join(", ")
            );
            let _ = self.send(id, (&prompt, &[]), None, None)?;
            return self.single_channel(id);
        }

        // The branch of the folder the changes are for is kept with them: it may be another than the last run's.
        if stored.base_branch.as_deref() != Some(landing.base_branch.as_str()) {
            self.store.set_channel_git(id, &landing.branch, &landing.base_branch, stored.base_commit.as_deref().unwrap_or_default())?;
        }
        self.store.set_channel_landing(id, Some(&landing))?;
        self.emit_channel(id)
    }

    async fn run_channel_action(
        &self,
        (paths, repo_root, stored, copy_ignored): (&Paths, &Path, &StoredChannel, &[String]),
        mut landing: Landing,
        action: LandingAction,
    ) -> Answer<(Landing, Option<(Vec<String>, String)>)> {
        let team_dir = worktrees::team_dir(&self.data_dir, &stored.id);
        let (branch, base_branch) = (landing.branch.clone(), landing.base_branch.clone());
        let message = format!("Merge {}", stored.name);
        let apply = worktrees::Apply::Merge { branch: &branch, message: &message };
        let base_refspec = format!("refs/heads/{base_branch}");
        let (mut conflicts, mut do_apply) = (None, false);

        match action {
            LandingAction::Keep => {
                landing.status = if landing.status == LandingStatus::PushBlocked { LandingStatus::AppliedLocal } else { LandingStatus::KeptSeparate };
                landing.error = None;
            }
            LandingAction::Apply | LandingAction::ApplyAndPush => do_apply = true,
            LandingAction::Push | LandingAction::PushBranch => {
                let separate = action == LandingAction::PushBranch;
                if separate && team_dir.is_dir() && paths.git(&team_dir, &["rev-parse", "--is-inside-work-tree"]).await.is_ok_and(|out| out.success) {
                    worktrees::snapshot_seat(paths, &team_dir, None, "umbratic: final edits", copy_ignored).await?;
                }
                let branch_refspec = format!("refs/heads/{branch}:refs/heads/{branch}");
                let (refspec, target) = if separate { (branch_refspec.as_str(), branch.as_str()) } else { (base_refspec.as_str(), base_branch.as_str()) };
                let pushed = worktrees::push_branch_to_remote(paths, repo_root, &base_branch, refspec, target).await?;
                landing = Self::dm_pushed(landing, pushed, separate, worktrees::live_remote_label(paths, repo_root, Some(&base_branch)).await);
            }
            LandingAction::ResolveConflicts => {
                // A folder that has moved to another branch is asked about again, before anything of the
                // branch the card named is merged into the agent's work.
                if let Some(asked) = worktrees::moved(paths, repo_root, &landing).await {
                    landing = asked;
                } else {
                    match worktrees::prepare_conflict_resolution(paths, &team_dir, repo_root, &base_branch, copy_ignored).await? {
                        worktrees::ConflictPrep::Clean => do_apply = true,
                        worktrees::ConflictPrep::NeedsTeam { files } => conflicts = Some((files, base_branch.clone())),
                    }
                }
            }
        }
        if do_apply {
            let applied = worktrees::apply_to_base(paths, (repo_root, &team_dir), Some(&base_branch), copy_ignored, apply).await?;
            let label = worktrees::live_remote_label(paths, repo_root, Some(&base_branch)).await;
            landing = Self::dm_applied(landing, applied, label.clone());
            if action == LandingAction::ApplyAndPush && landing.status == LandingStatus::AppliedLocal && label.is_some() {
                let pushed = worktrees::push_branch_to_remote(paths, repo_root, &base_branch, &base_refspec, &base_branch).await?;
                landing = Self::dm_pushed(landing, pushed, false, label);
            }
        }
        Ok((landing, conflicts))
    }

    fn dm_applied(mut landing: Landing, applied: worktrees::Applied, remote_label: Option<String>) -> Landing {
        landing.remote_label = remote_label;
        match applied {
            worktrees::Applied::Done { .. } | worktrees::Applied::Nothing => {
                landing.status = LandingStatus::AppliedLocal;
                landing.error = None;
            }
            worktrees::Applied::Moved { now } => return worktrees::asked_again(&landing, now),
            worktrees::Applied::Stopped { reason, .. } => {
                landing.status = LandingStatus::Conflict;
                landing.error = Some(reason);
            }
        }
        landing
    }

    fn dm_pushed(mut landing: Landing, pushed: worktrees::Pushed, separate: bool, remote_label: Option<String>) -> Landing {
        landing.remote_label = remote_label;
        match pushed {
            worktrees::Pushed::Done => {
                landing.status = if separate { LandingStatus::BranchPushed } else { LandingStatus::AppliedPushed };
                landing.error = None;
            }
            worktrees::Pushed::NoRemote if separate => {
                landing.remote_label = None;
                landing.status = LandingStatus::PushBlocked;
                landing.error = Some("This folder is not connected to an online repository yet.".to_owned());
            }
            worktrees::Pushed::NoRemote => {
                landing.remote_label = None;
                landing.status = LandingStatus::AppliedLocal;
                landing.error = None;
            }
            worktrees::Pushed::Refused(error) => {
                landing.status = LandingStatus::PushBlocked;
                landing.error = Some(error);
            }
        }
        landing
    }

    /// Lands a finished writing task's changes on the branch the person's folder is on, as one commit, and keeps where
    /// they went. In a folder that is not a git repository they are there already: `direct` says what changed.
    async fn land_task(
        &self,
        (channel_id, folder, copy_ignored): (&str, &Path, &[String]),
        kept: &StoredTask,
        direct: Option<&worktrees::DiffReport>,
    ) -> Answer<Option<TaskLanding>> {
        let paths = self.paths();
        let landing = match (&kept.land_from, &kept.land_to) {
            (Some(from), Some(to)) => {
                let Some(info) = worktrees::inspect_repo(paths, folder).await? else { return Ok(None) };
                let team_dir = worktrees::team_dir(&self.data_dir, channel_id);
                let applied = {
                    let merge_lock = self.merge_lock(channel_id);
                    let _merge = merge_lock.lock().await;
                    let repo_lock = self.repo_lock(&info.root);
                    let _repo = repo_lock.lock().await;
                    let squash = worktrees::Apply::Squash { from, to, title: &kept.task.title };
                    worktrees::apply_to_base(paths, (&info.root, &team_dir), None, copy_ignored, squash).await?
                };
                let (branch, commit, error) = match applied {
                    worktrees::Applied::Done { branch, commit } => (branch, Some(commit), None),
                    worktrees::Applied::Nothing => return Ok(None),
                    worktrees::Applied::Moved { now } => (now, None, Some("Your folder moved to another branch.".to_owned())),
                    worktrees::Applied::Stopped { branch, reason } => (branch.unwrap_or_default(), None, Some(reason)),
                };
                let changed = match &commit {
                    Some(commit) => worktrees::changed_between(paths, &info.root, &format!("{commit}^"), commit).await?,
                    None => worktrees::changed_between(paths, &team_dir, from, to).await?,
                };
                TaskLanding {
                    status: if commit.is_some() { TaskLandingStatus::Applied } else { TaskLandingStatus::Blocked },
                    remote_label: worktrees::live_remote_place(paths, &info.root, Some(&branch)).await,
                    branch,
                    commit,
                    files_changed: changed.files_changed,
                    insertions: changed.insertions,
                    deletions: changed.deletions,
                    files: changed.files,
                    pr_url: None,
                    error,
                }
            }
            _ => {
                let Some(diff) = direct else { return Ok(None) };
                let files = stat_files(&diff.stat);
                TaskLanding {
                    status: TaskLandingStatus::Applied,
                    branch: String::new(),
                    commit: None,
                    files_changed: u32::try_from(files.len().max(diff.files_changed.min(1))).unwrap_or(u32::MAX),
                    insertions: 0,
                    deletions: 0,
                    files: files.into_iter().take(TaskLanding::MOST_FILES).collect(),
                    remote_label: None,
                    pr_url: None,
                    error: None,
                }
            }
        };
        self.store.set_task_landing(channel_id, &kept.task.id, Some(&landing))?;
        Ok(Some(landing))
    }

    /// Completes a task after optional landing (shared by `finish_task` and `run_review`), appending landing status
    /// to `said`.
    pub(super) async fn conclude_task_landing(
        self: &Arc<Self>,
        context: &Arc<Context>,
        kept: &StoredTask,
        direct: Option<&worktrees::DiffReport>,
        said: &mut String,
    ) -> Answer<()> {
        let channel_id = &context.channel_id;
        let fresh = self.store.task(channel_id, &kept.task.id).ok().flatten().unwrap_or_else(|| kept.clone());
        let landed = if kept.task.writes { self.land_task((channel_id, &context.folder, &context.copy_ignored), &fresh, direct).await? } else { None };
        match &landed {
            Some(landing) if landing.status == TaskLandingStatus::Blocked => {
                let _ = self.store.set_task_status(channel_id, &kept.task.id, TaskStatus::Waiting);
                let reason = landing.error.clone().unwrap_or_default();
                said.push_str(&format!("\n\n{}", team::not_applied(&landing.branch, &reason, &context.person, fresh.land_to.as_deref())));
            }
            Some(landing) => {
                self.end_task(kept, TaskStatus::Done);
                if let Some(commit) = &landing.commit {
                    said.push_str(&format!("\n\n{}", team::applied(&landing.branch, commit)));
                }
            }
            None => self.end_task(kept, TaskStatus::Done),
        }
        self.changed_channel(channel_id);
        self.dispatch_queued(context).await;
        Ok(())
    }

    /// Records a landing error from a background review as a blocked landing on the task.
    pub(super) fn block_task_landing(&self, context: &Context, kept: &StoredTask, error: &str, said: &mut String) {
        let channel_id = &context.channel_id;
        let fresh = self.store.task(channel_id, &kept.task.id).ok().flatten().unwrap_or_else(|| kept.clone());
        let mut blocked = fresh.task.landing.unwrap_or(TaskLanding {
            status: TaskLandingStatus::Blocked,
            branch: String::new(),
            commit: None,
            files_changed: 0,
            insertions: 0,
            deletions: 0,
            files: Vec::new(),
            remote_label: None,
            pr_url: None,
            error: None,
        });
        (blocked.status, blocked.commit, blocked.error) = (TaskLandingStatus::Blocked, None, Some(error.to_owned()));
        let _ = self.store.set_task_landing(channel_id, &kept.task.id, Some(&blocked));
        let _ = self.store.set_task_status(channel_id, &kept.task.id, TaskStatus::Waiting);
        said.push_str(&format!("\n\n{}", team::not_applied(&blocked.branch, error, &context.person, fresh.land_to.as_deref())));
        self.task_changed(channel_id, &kept.task.id);
    }

    fn landed_task(&self, channel_id: &str, task_id: &str) -> Answer<(StoredTask, TaskLanding)> {
        let id = task_id.trim().trim_start_matches('#');
        let kept = self.store.task(channel_id, id)?.ok_or_else(|| format!("There is no task {id} in this channel."))?;
        let landing = kept.task.landing.clone().ok_or_else(|| format!("{} changed nothing.", team::named_task(&kept.task.id, &kept.task.title)))?;
        Ok((kept, landing))
    }

    fn keep_landing(&self, kept: &StoredTask, landing: &TaskLanding) -> Answer<Task> {
        self.store.set_task_landing(&kept.task.channel_id, &kept.task.id, Some(landing))?;
        self.task_changed(&kept.task.channel_id, &kept.task.id);
        Ok(self.store.task(&kept.task.channel_id, &kept.task.id)?.map_or_else(|| kept.task.clone(), |fresh| fresh.task))
    }

    async fn landing_repo(&self, channel_id: &str, landing: &TaskLanding) -> Answer<(PathBuf, String)> {
        let commit = landing.commit.clone().ok_or_else(|| "These changes are in a folder that is not a git repository.".to_owned())?;
        let stored = self.store.channel(channel_id)?;
        let folder = self.folder_of(&stored);
        let info = worktrees::inspect_repo(self.paths(), &folder).await?.ok_or_else(|| format!("{} is not a git repository any more.", folder.display()))?;
        Ok((info.root, commit))
    }

    /// Lands a task whose changes git refused, once the person has seen to what stood in the way.
    pub(super) async fn apply_task(self: &Arc<Self>, channel_id: &str, task_id: &str) -> Answer<Task> {
        let (kept, landing) = self.landed_task(channel_id, task_id)?;
        if landing.status != TaskLandingStatus::Blocked {
            return Err(format!("{} is applied already.", team::named_task(&kept.task.id, &kept.task.title)));
        }
        if held(&self.workers).contains_key(&(channel_id.to_owned(), kept.task.id.clone())) {
            return Err(format!("{} is working on it again: its changes land once it is done.", kept.task.handle));
        }
        let stored = self.store.channel(channel_id)?;
        let folder = self.folder_of(&stored);
        let settings = self.settings()?;
        let landed = self.land_task((channel_id, &folder, &settings.copy_ignored), &kept, None).await?;
        let named = team::named_task(&kept.task.id, &kept.task.title);
        match &landed {
            Some(landing) if landing.status == TaskLandingStatus::Blocked => self.task_changed(channel_id, &kept.task.id),
            _ => {
                if landed.is_none() {
                    self.store.set_task_landing(channel_id, &kept.task.id, None)?;
                }
                self.end_task(&kept, TaskStatus::Done);
                if let Some(TaskLanding { branch, commit: Some(commit), .. }) = &landed {
                    self.tell_lead_later(channel_id, team::person_applied(&team::user_handle(&settings.user_name), &named, branch, commit));
                }
                self.changed_channel(channel_id);
            }
        }
        Ok(self.store.task(channel_id, &kept.task.id)?.map_or(kept.task, |fresh| fresh.task))
    }

    pub(super) async fn undo_task(&self, channel_id: &str, task_id: &str) -> Answer<Task> {
        self.act_on_task_landing(channel_id, task_id, TaskGitAction::Undo).await
    }

    pub(super) async fn push_task(&self, channel_id: &str, task_id: &str) -> Answer<Task> {
        self.act_on_task_landing(channel_id, task_id, TaskGitAction::Push).await
    }

    pub(super) async fn open_task_pr(&self, channel_id: &str, task_id: &str) -> Answer<Task> {
        self.act_on_task_landing(channel_id, task_id, TaskGitAction::OpenPr).await
    }

    async fn act_on_task_landing(&self, channel_id: &str, task_id: &str, action: TaskGitAction) -> Answer<Task> {
        let (kept, mut landing) = self.landed_task(channel_id, task_id)?;
        if matches!(action, TaskGitAction::OpenPr) && landing.pr_url.is_some() {
            return Ok(kept.task);
        }
        let named = team::named_task(&kept.task.id, &kept.task.title);
        if !matches!(landing.status, TaskLandingStatus::Applied | TaskLandingStatus::Pushed) {
            return Err(format!("{named} is not applied now."));
        }
        let (root, commit) = self.landing_repo(channel_id, &landing).await?;
        let branch = landing.branch.clone();
        let error = match action {
            TaskGitAction::Undo => {
                let undone = {
                    let merge_lock = self.merge_lock(channel_id);
                    let _merge = merge_lock.lock().await;
                    let repo_lock = self.repo_lock(&root);
                    let _repo = repo_lock.lock().await;
                    worktrees::undo_landing(self.paths(), &root, &worktrees::team_dir(&self.data_dir, channel_id), &branch, &commit).await?
                };
                match undone {
                    Ok(()) => {
                        landing.status = TaskLandingStatus::Undone;
                        let person = team::user_handle(&self.settings()?.user_name);
                        self.tell_lead_later(channel_id, team::person_undid(&person, &named, &branch));
                        None
                    }
                    Err(reason) => Some(reason),
                }
            }
            TaskGitAction::Push => {
                let pushed = {
                    let repo_lock = self.repo_lock(&root);
                    let _repo = repo_lock.lock().await;
                    worktrees::push_branch_to_remote(self.paths(), &root, &branch, &format!("refs/heads/{branch}"), &branch).await?
                };
                landing.remote_label = worktrees::live_remote_place(self.paths(), &root, Some(&branch)).await;
                match pushed {
                    worktrees::Pushed::Done => {
                        landing.status = TaskLandingStatus::Pushed;
                        None
                    }
                    worktrees::Pushed::NoRemote => Some("This folder is not connected to an online repository yet.".to_owned()),
                    worktrees::Pushed::Refused(error) => Some(error),
                }
            }
            TaskGitAction::OpenPr => {
                let stored = self.store.channel(channel_id)?;
                let head = format!("umbratic/{}/task-{}", worktrees::branch_slug(&stored.name), kept.task.id);
                let body: String = kept.task.request.trim().chars().take(MAX_PR_BODY).collect();
                let opened = {
                    let repo_lock = self.repo_lock(&root);
                    let _repo = repo_lock.lock().await;
                    worktrees::open_pull_request(self.paths(), &root, (&branch, &head), &commit, (&kept.task.title, &body)).await?
                };
                match opened {
                    Ok(Some(url)) => {
                        landing.pr_url = Some(url);
                        None
                    }
                    Ok(None) => {
                        let place = landing.remote_label.clone().unwrap_or_else(|| "its remote".to_owned());
                        Some(format!("{head} is on {place}: open a pull request for it there."))
                    }
                    Err(error) => Some(error),
                }
            }
        };
        landing.error = error;
        self.keep_landing(&kept, &landing)
    }

    /// What a task's landed commit changed, as a unified diff; in a folder that is not a git repository, the files.
    pub(super) async fn task_diff(&self, channel_id: &str, task_id: &str) -> Answer<String> {
        let (_, landing) = self.landed_task(channel_id, task_id)?;
        if landing.commit.is_none() {
            return Ok(landing.files.join("\n"));
        }
        let (root, commit) = self.landing_repo(channel_id, &landing).await?;
        worktrees::commit_diff(self.paths(), &root, &commit).await
    }
}
