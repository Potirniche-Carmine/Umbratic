//! Archiving, packing/re-packing, and 30-day retention sweeps for idle and archived chats.

use std::collections::HashSet;
use std::sync::Arc;
use std::time::Duration;

use super::{held, Answer, Engine, CURRENT};
use crate::providers::Paths;
use crate::worktrees;

impl Engine {
    fn pack_channels(engine: &Engine, ids: Vec<String>) -> usize {
        let mut count = 0usize;
        for id in ids {
            match engine.store.pack_channel(&id) {
                Ok(true) => count += 1,
                Ok(false) => {}
                Err(e) => crate::log_warn!("engine", "could not pack archived chat {id}: {e}"),
            }
        }
        if count > 0 {
            engine.store.reclaim_removed_channel();
        }
        count
    }

    /// Archives the chats `ids` names, or brings them back, and packs newly archived ones off the async runtime.
    pub(super) fn archive(self: &Arc<Self>, ids: &[String], archived: bool) -> Answer<()> {
        let changed = self.store.set_archived(ids, archived)?;
        if archived && !changed.is_empty() {
            for id in &changed {
                held(&self.archived_opened).remove(id);
            }
            if let Ok(runtime) = tokio::runtime::Handle::try_current() {
                let engine = self.clone();
                // One whose agents still work is packed by a later sweep.
                let to_pack: Vec<String> = changed.iter().filter(|id| !self.busy(id)).cloned().collect();
                runtime.spawn_blocking(move || Self::pack_channels(&engine, to_pack));
            }
        }
        if changed.len() > 1 {
            self.changed();
        } else if let Some(id) = changed.first() {
            self.changed_channel(id);
        }
        Ok(())
    }

    /// Runs the archive sweep once at wall-clock time `now_ms`:
    /// 1. Auto-archives idle chats older than `settings.auto_archive_hours` (when non-zero), respecting all exemptions.
    /// 2. Packs newly archived chats and re-packs opened archived chats idle for an hour.
    /// 3. Deletes chats archived for at least 30 days, unless they own an automation or have unlanded git work.
    pub async fn sweep_archives(self: &Arc<Self>, now_ms: i64, paths: &Paths) -> Answer<(Vec<String>, Vec<String>, usize)> {
        const HOUR_MS: i64 = 60 * 60 * 1000;
        const DELETE_AFTER_MS: i64 = 30 * 24 * HOUR_MS;

        let auto_hours = self.settings()?.auto_archive_hours;
        let current = self.store.setting(CURRENT)?;
        let channels = self.store.channels()?;
        let automations = self.store.automation_channel_ids()?;

        // 1. Auto-archive idle active chats when enabled.
        let mut to_archive = Vec::new();
        if auto_hours > 0 {
            let threshold_ms = i64::from(auto_hours) * HOUR_MS;
            let latest_msgs = self.store.latest_message_times()?;
            let open_tasks = self.store.open_task_channel_ids()?;
            let asks: HashSet<String> = held(&self.asks).keys().cloned().collect();
            let active = self.active_channels();
            for ch in &channels {
                if ch.archived
                    || active.contains(&ch.id)
                    || ch.waiting.is_some()
                    || asks.contains(&ch.id)
                    || ch.paused_until.is_some()
                    || open_tasks.contains(&ch.id)
                    || ch.unread > 0
                    || ch.draft.as_deref().is_some_and(|d| !d.trim().is_empty())
                    || ch.draft_images
                    || automations.contains(&ch.id)
                    || current.as_deref() == Some(ch.id.as_str())
                {
                    continue;
                }
                let last_activity =
                    latest_msgs.get(&ch.id).copied().unwrap_or(0).max(ch.replied_at.unwrap_or(0)).max(ch.created_at).max(ch.unarchived_at.unwrap_or(0));
                if now_ms - last_activity >= threshold_ms {
                    to_archive.push(ch.id.clone());
                }
            }
        }
        let archived = if to_archive.is_empty() {
            Vec::new()
        } else {
            let changed = self.store.set_archived_at(&to_archive, true, now_ms)?;
            for id in &changed {
                held(&self.archived_opened).remove(id);
            }
            if changed.len() > 1 {
                self.changed();
            } else if let Some(id) = changed.first() {
                self.changed_channel(id);
            }
            changed
        };

        // 2. Pack newly archived chats and re-pack opened archived chats idle for an hour.
        let to_pack: Vec<String> = {
            let opened = held(&self.archived_opened);
            channels
                .iter()
                .filter(|ch| ch.archived || archived.contains(&ch.id))
                .filter(|ch| !self.store.is_packed(&ch.id) && !self.busy(&ch.id) && current.as_deref() != Some(ch.id.as_str()))
                .filter(|ch| opened.get(&ch.id).is_none_or(|&opened_at| now_ms - opened_at >= HOUR_MS))
                .map(|ch| ch.id.clone())
                .collect()
        };
        let repacked = if to_pack.is_empty() {
            0
        } else {
            let engine = self.clone();
            tokio::task::spawn_blocking(move || Self::pack_channels(&engine, to_pack)).await.unwrap_or(0)
        };

        // 3. Delete chats archived for 30+ days, keeping any with automations or unlanded/indeterminate git work.
        let mut deleted = Vec::new();
        for ch in channels {
            if !ch.archived
                || ch.archived_at.is_none_or(|at| now_ms - at < DELETE_AFTER_MS)
                || automations.contains(&ch.id)
                || self.busy(&ch.id)
                || current.as_deref() == Some(ch.id.as_str())
            {
                continue;
            }
            let folder = self.folder_of(&ch);
            if worktrees::has_unlanded_work(paths, &self.data_dir, &folder, &ch.id, (ch.branch.as_deref(), ch.base_branch.as_deref())).await {
                continue;
            }
            // Recheck right before deleting that it is still archived, past its time, and owns no automation.
            let Ok(fresh) = self.store.channel(&ch.id) else { continue };
            if self.busy(&ch.id)
                || !fresh.archived
                || fresh.archived_at.is_none_or(|at| now_ms - at < DELETE_AFTER_MS)
                || self.store.automation_channel_ids()?.contains(&ch.id)
            {
                continue;
            }
            if self.remove_channel(&ch.id, paths).await? {
                deleted.push(ch.id);
            }
        }

        Ok((archived, deleted, repacked))
    }

    /// Background hourly sweep that compares wall-clock times so it catches up promptly after sleep.
    pub async fn keep_sweeping_archives(self: Arc<Self>) {
        const CHECK_EVERY: Duration = Duration::from_secs(60);
        const INTERVAL_MS: i64 = 60 * 60 * 1000;

        let paths = self.ready().await;
        tokio::time::sleep(Duration::from_secs(30)).await;
        let mut last_sweep = crate::store::now();
        if let Err(err) = self.sweep_archives(last_sweep, paths).await {
            crate::log_warn!("engine", "initial archive sweep failed: {err}");
        }
        loop {
            tokio::time::sleep(CHECK_EVERY).await;
            let now_ms = crate::store::now();
            if now_ms.saturating_sub(last_sweep) >= INTERVAL_MS {
                last_sweep = now_ms;
                if let Err(err) = self.sweep_archives(now_ms, paths).await {
                    crate::log_warn!("engine", "archive sweep failed: {err}");
                }
            }
        }
    }
}
