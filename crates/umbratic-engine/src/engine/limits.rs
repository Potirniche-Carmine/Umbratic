//! Usage limits: noticing when a CLI hits its limit, pausing work until it resets, and resuming when it does.

use super::*;
use crate::model::{Limit, Model};

enum LimitTrigger {
    Said(Option<i64>),
    Full(Option<i64>),
}

impl LimitTrigger {
    fn kind(&self) -> &'static str {
        match self {
            Self::Said(_) => "said",
            Self::Full(_) => "full",
        }
    }

    fn reset_secs(&self) -> Option<i64> {
        match *self {
            Self::Said(secs) | Self::Full(secs) => secs,
        }
    }
}

/// Whether a cached limit bucket is currently exhausted and applies to `model`.
/// Expired buckets (`resets_at <= now_secs`) and buckets scoped to another model are ignored.
fn limit_applies(limit: &Limit, model: &str, catalog: &[Model], now_secs: i64) -> bool {
    if limit.used < 100.0 || limit.resets_at.is_some_and(|at| at <= now_secs) {
        return false;
    }
    let Some(label) = limit.label.as_deref() else { return true };
    let scope = label.trim().strip_suffix(" weekly limit").unwrap_or(label.trim()).trim().to_ascii_lowercase();
    if scope.is_empty() {
        return true;
    }
    let effective = if model.is_empty() || model == DEFAULT {
        catalog.iter().find(|entry| entry.default).or_else(|| catalog.first())
    } else {
        crate::model::listed(catalog, model)
    };
    let matches = |text: &str| text.to_ascii_lowercase().contains(&scope);
    if let Some(entry) = effective {
        return matches(&entry.id) || matches(&entry.label);
    }
    !model.is_empty() && model != DEFAULT && matches(model)
}

impl Engine {
    /// Until when a CLI is at its usage limit, while it is.
    pub(super) fn limited_until(&self, id: ProviderId) -> Option<i64> {
        let now = crate::store::now();
        held(&self.providers).iter().find(|known| known.id == id).and_then(|known| known.limited_until).filter(|until| *until > now)
    }

    /// Whether a turn of `provider` on `model` that failed with `error` stopped at the account's usage limit: its CLI
    /// says so, or an active, applicable window of its limits is full. Then the CLI is at its limit until it resets
    /// (an hour when nothing says when), its limits are asked again then, and that time is returned.
    pub(super) fn hit_limit(self: &Arc<Self>, provider: ProviderId, model: &str, error: &str) -> Option<i64> {
        if providers::is_auth_error(error) {
            return None;
        }
        let now = crate::store::now();
        let now_secs = now / 1000;
        let trigger = if let Some(reset) = providers::usage_limit(provider, error, now_secs) {
            LimitTrigger::Said(reset)
        } else {
            let providers = held(&self.providers);
            let known = providers.iter().find(|known| known.id == provider)?;
            let mut hit = false;
            let max = known
                .limits
                .iter()
                .filter(|limit| limit_applies(limit, model, &known.models, now_secs))
                .inspect(|_| hit = true)
                .filter_map(|limit| limit.resets_at)
                .max();
            hit.then_some(LimitTrigger::Full(max))?
        };
        let reset = trigger.reset_secs().map(|seconds| seconds * 1000).filter(|at| *at > now);
        let until = reset.unwrap_or(now + LIMIT_WAIT);
        crate::log_warn!("engine", "{} ({}) hit usage limit ({}) until {until}: {}", provider.as_str(), model, trigger.kind(), providers::clip_end(error));
        self.provider(provider, |known| known.limited_until = Some(known.limited_until.map_or(until, |was| was.max(until))));
        self.wake_at(until);
        Some(until)
    }

    /// Wakes the engine at `at`, in milliseconds since 1970, to go on with what waited for a limit to reset.
    pub(super) fn wake_at(self: &Arc<Self>, at: i64) {
        let engine = self.clone();
        tokio::spawn(async move {
            until(at, AUTOMATIONS_NAP, crate::store::now).await;
            engine.wake().await;
        });
    }

    /// A limit reset: each CLI whose time is up has its limits asked again, and the tasks and leads paused until now go on.
    async fn wake(self: &Arc<Self>) {
        let now = crate::store::now();
        let reset: Vec<ProviderId> = held(&self.providers)
            .iter_mut()
            .filter(|known| known.limited_until.is_some_and(|until| until <= now))
            .map(|known| {
                known.limited_until = None;
                known.id
            })
            .collect();
        join_all(reset.iter().map(|id| self.read_limits(*id))).await;
        if !reset.is_empty() {
            self.changed();
        }
        let paused_tasks = self.store.paused_task_channels().unwrap_or_default();
        for stored in self.store.channels().unwrap_or_default() {
            if stored.paused_until.into_iter().chain(paused_tasks.get(&stored.id).copied()).any(|until| until <= now) {
                if stored.auto_continue {
                    self.go_on(stored, now);
                } else {
                    // It waits for the person from now on (`Waiting::Limit`).
                    self.changed_channel(&stored.id);
                }
            }
        }
    }

    /// What a usage limit paused in a chat until `by` or before goes on: its tasks, then its lead.
    pub(super) fn go_on(self: &Arc<Self>, stored: StoredChannel, by: i64) {
        for kept in self.store.paused_tasks().unwrap_or_default() {
            if kept.task.channel_id == stored.id && kept.task.resumes_at.is_none_or(|at| at <= by) {
                self.resume_task(&kept);
            }
        }
        if stored.paused_until.is_some_and(|until| until <= by) {
            self.resume_lead(stored);
        }
    }

    /// Schedules what was paused when the engine last closed: each at its own time, or at once when that has passed.
    pub(super) fn wake_paused(self: &Arc<Self>) {
        let tasks = self.store.paused_tasks().unwrap_or_default().into_iter().filter_map(|kept| kept.task.resumes_at);
        let channels = self.store.channels().unwrap_or_default().into_iter().filter_map(|stored| stored.paused_until);
        let mut times: Vec<i64> = tasks.chain(channels).collect();
        times.sort_unstable();
        times.dedup();
        for at in times {
            self.wake_at(at);
        }
    }

    /// Pauses a task whose worker is at a usage limit, until `until`, and tells the lead.
    pub(super) fn pause_task(self: &Arc<Self>, kept: &StoredTask, until: i64, error: &str) {
        let channel_id = &kept.task.channel_id;
        let _ = self.store.pause_task(channel_id, &kept.task.id, until);
        self.task_changed(channel_id, &kept.task.id);
        self.tell_lead_later(channel_id, team::task_paused(&kept.task.handle, &team::named_task(&kept.task.id, &kept.task.title), error));
        self.wake_at(until);
        self.changed_channel(channel_id);
    }

    /// A paused task goes on: its worker, on the seat it has now, starts a fresh session from where the task stands.
    fn resume_task(self: &Arc<Self>, kept: &StoredTask) {
        let (channel_id, id) = (kept.task.channel_id.clone(), kept.task.id.clone());
        let Ok(Some(now)) = self.store.task(&channel_id, &id) else { return };
        if now.task.status != TaskStatus::Paused || held(&self.workers).contains_key(&(channel_id.clone(), id.clone())) {
            return;
        }
        let (Ok(stored), Ok(settings)) = (self.store.channel(&channel_id), self.settings()) else { return };
        let _ = self.store.set_task_status(&channel_id, &id, TaskStatus::Working);
        let _ = self.store.set_task_session(&channel_id, &id, None);
        let folder = self.folder_of(&stored);
        let context = self.context(stored, folder, &settings, tasks::task_run(&id));
        // On the seat its handle has now: one on Auto is seated again by the limits as they are.
        if let Some(agent) = context.agent(&now.task.handle) {
            let _ = self.store.set_task_seat(&channel_id, &id, None, &Author::from(agent));
        }
        let Ok(Some(kept)) = self.store.task(&channel_id, &id) else { return };
        let engine = self.clone();
        tokio::spawn(async move {
            let prompt = engine.task_handoff(&context, &kept).await;
            engine.tell_worker(context, &kept, (prompt, Vec::new(), true));
        });
    }

    /// Pauses a channel's lead at its CLI's usage limit: what it was to read waits with the channel until
    /// that limit resets.
    pub(super) fn pause_lead(self: &Arc<Self>, channel_id: &str, lead: ProviderId, until: i64, items: Vec<(String, bool)>) {
        let Ok(stored) = self.store.channel(channel_id) else { return };
        let mut waiting = stored.paused_items;
        waiting.extend(items);
        let _ = self.store.set_channel_paused(channel_id, Some(until), &[lead], &waiting);
        self.wake_at(until);
        self.changed_channel(channel_id);
    }

    /// A paused lead goes on with what it was to read.
    fn resume_lead(self: &Arc<Self>, stored: StoredChannel) {
        if stored.paused_until.is_none() {
            return;
        }
        let _ = self.store.set_channel_paused(&stored.id, None, &[], &[]);
        let items: Vec<Item> = stored.paused_items.iter().map(|(text, person)| Item::plain(text.clone(), Vec::new(), *person, None)).collect();
        if items.is_empty() {
            return self.changed_channel(&stored.id);
        }
        let channel_id = stored.id.clone();
        let mut runs = held(&self.runs);
        if let Some(run) = runs.get_mut(&channel_id) {
            run.waiting.extend(items);
            return;
        }
        let Ok(settings) = self.settings() else { return };
        let folder = self.folder_of(&stored);
        let run_id = self.run_to_go_on(&channel_id);
        self.start_run(&mut runs, self.context(stored, folder, &settings, run_id), items);
        drop(runs);
        self.changed_channel(&channel_id);
    }
}
