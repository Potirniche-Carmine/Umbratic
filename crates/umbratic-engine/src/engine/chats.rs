//! Channel, DM, and project lifecycle: file lookup, git state, teardown, removal, and full reset.

use std::path::{Component, Path, PathBuf};
use std::sync::Arc;

use serde_json::Value;

use super::workspace_files::{find_file, strip_line_suffix, WorkspaceFile};
use super::{connected, held, Answer, Engine, CURRENT, NEW_CHAT};
use crate::model::{ChannelKind, Environment, GitState, Project, ProviderId, Team};
use crate::providers::Paths;
use crate::store::StoredChannel;
use crate::worktrees;

impl Engine {
    /// Where the file viewer keeps what it converts.
    pub(super) fn documents_dir(&self) -> PathBuf {
        self.data_dir.join("tmp").join("documents")
    }

    /// The file `reference` names for a channel: in its team's worktree once it has one, else in its folder.
    pub(super) async fn channel_file(self: &Arc<Self>, channel: &str, reference: &str) -> Answer<WorkspaceFile> {
        if let Some((path, name)) = self.store.kept_video(reference) {
            let size = std::fs::metadata(&path).map_err(|_| format!("{name} could not be read."))?.len();
            return Ok(WorkspaceFile { path, given: name.clone(), relative_path: name.clone(), name, size });
        }
        let stored = self.store.channel(channel)?;
        let folder = self.folder_of(&stored);
        if Self::isolated(&stored) && worktrees::team_dir(&self.data_dir, &stored.id).is_dir() {
            let paths = self.ready().await;
            if let Some(team_cwd) = worktrees::existing_team_cwd(paths, &self.data_dir, &folder, &stored.id).await {
                if let Ok(file) = find_file(&team_cwd, reference) {
                    return Ok(file);
                }
            }
        }
        find_file(&folder, reference)
            .or_else(|error| find_file(&self.store.automation_files(channel), reference).map_err(|_| error))
            .or_else(|error| self.file_touched(channel, reference).ok_or(error))
    }

    /// A file outside a chat's folder that one of its agents read or changed there, such as an automation's own notes.
    fn file_touched(&self, channel: &str, reference: &str) -> Option<WorkspaceFile> {
        let cleaned = strip_line_suffix(reference).trim();
        let wanted = cleaned.strip_prefix("~/").or_else(|| cleaned.strip_prefix("./")).unwrap_or(cleaned);
        if wanted.is_empty() || Path::new(wanted).components().any(|part| part == Component::ParentDir) {
            return None;
        }
        let path = self.store.files_touched(channel, wanted).ok()?.into_iter().find(|path| path.is_file())?;
        find_file(path.parent()?, path.to_str()?).ok()
    }

    pub(super) fn folder_of(&self, stored: &StoredChannel) -> PathBuf {
        stored.folder.as_ref().map_or_else(|| self.store.scratch(&stored.id), PathBuf::from)
    }

    /// The git branch a chat's model works on, for the buttons over the message box.
    pub(super) async fn git_state(&self, id: &str, paths: &Paths) -> Answer<Option<GitState>> {
        let stored = self.store.channel(id)?;
        let Some(folder) = stored.folder.as_deref().map(PathBuf::from) else { return Ok(None) };
        if !Self::isolated(&stored) {
            return Ok(worktrees::git_state(paths, &folder, None).await);
        }
        let Some(cwd) = worktrees::existing_team_cwd(paths, &self.data_dir, &folder, id).await else { return Ok(None) };
        let base = worktrees::folder_branch(paths, &folder).await.or(stored.base_branch);
        Ok(worktrees::git_state(paths, &cwd, base).await)
    }

    /// The team a channel works with now.
    pub(super) fn team_now(&self, stored: &StoredChannel) -> Team {
        Self::team_of(stored, &self.setup(), &connected(&held(&self.providers)))
    }

    /// Whether a channel's runs work in a git worktree of its own: a channel's team always, a DM when set to.
    pub(super) fn isolated(stored: &StoredChannel) -> bool {
        stored.kind == ChannelKind::Channel || stored.worktree
    }

    /// Whether a stored chat is a DM with `model` of `provider`.
    pub(super) fn chats_with(stored: &StoredChannel, provider: ProviderId, model: &str) -> bool {
        stored.kind == ChannelKind::Dm && stored.model.as_ref().is_some_and(|seat| seat.provider == provider && seat.model == model)
    }

    /// Stops a channel's run and removes its worktrees and in-memory state.
    pub(super) async fn let_go(&self, stored: &StoredChannel, paths: &Paths) {
        self.stop(&stored.id, false).await;
        held(&self.contexts).remove(&stored.id);
        held(&self.handoffs).remove(&stored.id);
        held(&self.merge_locks).remove(&stored.id);
        held(&self.streams).retain(|(ch, _), _| ch != &stored.id);
        held(&self.later).remove(&stored.id);
        held(&self.asked_since).remove(&stored.id);
        held(&self.archived_opened).remove(&stored.id);
        let folder = self.folder_of(stored);
        let repo_lock = self.repo_lock_for_folder(paths, &folder).await;
        let _repo = repo_lock.lock().await;
        worktrees::cleanup_channel(paths, &self.data_dir, &folder, &stored.id, (stored.branch.as_deref(), stored.base_branch.as_deref())).await;
    }

    /// Removes a channel completely (worktrees, in-memory state, DB rows, folders, and background page reclamation).
    pub(super) async fn remove_channel(self: &Arc<Self>, id: &str, paths: &Paths) -> Answer<bool> {
        if let Ok(stored) = self.store.channel(id) {
            self.let_go(&stored, paths).await;
        } else {
            held(&self.streams).retain(|(ch, _), _| ch != id);
            held(&self.later).remove(id);
            held(&self.asked_since).remove(id);
            held(&self.archived_opened).remove(id);
        }
        let remove_id = id.to_owned();
        let deleted = self.blocking(move |engine| engine.store.remove_channel_fast(&remove_id)).await?;
        self.changed();
        self.automations_changed();
        if deleted {
            let engine = self.clone();
            tokio::task::spawn_blocking(move || engine.store.reclaim_removed_channel());
        }
        Ok(deleted)
    }

    /// Removes a project and all its chats, letting go of each chat as `channels.remove` does.
    pub(super) async fn remove_project(self: &Arc<Self>, id: &str, paths: &Paths) -> Answer<()> {
        let chats: Vec<StoredChannel> = self.store.channels()?.into_iter().filter(|ch| ch.project_id == id).collect();
        for stored in &chats {
            self.let_go(stored, paths).await;
        }
        let project_id = id.to_owned();
        let deleted = self.blocking(move |engine| engine.store.remove_project_fast(&project_id)).await?;
        let removed_approvals = {
            let mut approvals = held(&self.approvals);
            let before = approvals.len();
            approvals.retain(|row| row.project_id.as_deref() != Some(id));
            approvals.len() < before
        };
        if removed_approvals {
            self.emit("approvals", &Value::Null);
        }
        self.changed();
        self.automations_changed();
        if deleted {
            let engine = self.clone();
            tokio::task::spawn_blocking(move || engine.store.reclaim_removed_channel());
        }
        Ok(())
    }

    /// Stops every active run, wipes the database, old data folders, skills and environments, and starts afresh.
    pub(super) async fn reset_all(self: &Arc<Self>, paths: &Paths) -> Answer<Project> {
        for stored in self.store.channels().unwrap_or_default() {
            self.let_go(&stored, paths).await;
        }
        self.browsers.shutdown();
        self.computers.shutdown();
        held(&self.streams).clear();
        held(&self.later).clear();
        held(&self.asked_since).clear();
        held(&self.contexts).clear();
        held(&self.handoffs).clear();
        held(&self.merge_locks).clear();
        self.flush_steps().await;
        let (project, _chat) = self.blocking(|engine| engine.store.reset_all("Default", NEW_CHAT, CURRENT)).await?;
        self.environments.clear();
        self.emit("environments", &Vec::<Environment>::new());
        held(&self.approvals).clear();
        self.emit("approvals", &Value::Null);
        self.changed();
        self.automations_changed();
        self.skills_changed();
        Ok(Project::from(&project))
    }
}
