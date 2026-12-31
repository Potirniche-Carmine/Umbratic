//! Snapshots, channel state, context usage, browser/computer settings, and team configuration.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::Path;
use std::sync::Arc;

use super::approvals::asking;
use super::{connected, held, Answer, ComputerGrant, ComputerGrantGuard, Context, Engine, Run, CURRENT, SETTINGS, TEAM};
use crate::model::{
    agents, Access, Agent, Browser, BrowserSession, BrowserSettings, BrowserState, Channel, ChannelKind, ChannelPause, ComputerSession, ContextUsage, Dictated,
    Download, Pending, Project, Provider, ProviderId, Role, Seating, Settings, Snapshot, Startup, Team, TeamSetup, Theme, Waiting,
};
use crate::providers::{self, McpCommand, TurnUsage};
use crate::seating;
use crate::store::{SnapshotData, StoredChannel};

/// Lead context-window tracking held in memory per channel, tagged with the lead's provider and model so switching
/// seats resets stale token counts cleanly.
#[derive(Clone)]
pub(super) struct KeptContext {
    pub(super) provider: ProviderId,
    pub(super) model: String,
    pub(super) usage: ContextUsage,
}

struct ChannelViewCtx<'a> {
    data: &'a SnapshotData,
    global_team: &'a Team,
    providers: &'a [Provider],
    connected: &'a [seating::Connected<'a>],
    observed: &'a HashMap<(ProviderId, String), u64>,
    handoffs: &'a HashMap<String, String>,
    contexts: &'a HashMap<String, KeptContext>,
}

impl Engine {
    /// Remote control's state, to the windows on this computer.
    pub(crate) fn tell_remote(&self, state: &crate::model::Remote) {
        self.emit("remote", state);
    }

    pub(super) fn browsers_changed(&self, list: &[BrowserSession]) {
        self.emit("browsers", &list);
    }

    pub(super) fn computers_changed(&self, list: &[ComputerSession]) {
        self.emit("computers", &list);
    }

    /// Tells the windows what a dictation wrote so far, or all of it and how it ended.
    pub(super) fn dictated(&self, dictated: &Dictated) {
        self.emit("dictation", dictated);
    }

    /// Tells the windows where the local models stand, and when one became ready or went, lists OpenCode's anew.
    pub(super) fn local_changed(&self, ready_changed: bool) {
        self.emit("local", &self.local.list());
        if ready_changed {
            self.provider(ProviderId::OpenCode, crate::local::list_in);
        }
    }

    pub(super) fn context_window(&self, provider: ProviderId, model: &str) -> u64 {
        Self::fallback_window_for(provider, model, &held(&self.providers), &held(&self.observed_windows))
    }

    pub(super) fn remember_window(&self, provider: ProviderId, model: &str, window: u64) {
        if window > 0 {
            held(&self.observed_windows).insert((provider, model.to_owned()), window);
        }
    }

    pub(super) fn record_lead_usage(&self, channel_id: &str, lead: &Agent, reported: TurnUsage) {
        if let Some(window) = reported.context_window.filter(|w| *w > 0) {
            self.remember_window(lead.provider, &lead.model, window);
        }
        let fallback_window = self.context_window(lead.provider, &lead.model);
        let updated = {
            let mut map = held(&self.contexts);
            let inserted = !map.contains_key(channel_id);
            let entry = map.entry(channel_id.to_owned()).or_insert_with(|| KeptContext {
                provider: lead.provider,
                model: lead.model.clone(),
                usage: ContextUsage { used: 0, window: fallback_window, cached: 0, compacting: false, has_session: true },
            });
            if entry.provider != lead.provider {
                *entry = KeptContext {
                    provider: lead.provider,
                    model: lead.model.clone(),
                    usage: ContextUsage { used: 0, window: fallback_window, cached: 0, compacting: false, has_session: true },
                };
            } else if entry.model != lead.model {
                entry.model = lead.model.clone();
                entry.usage.window = fallback_window;
            }
            let prev = entry.usage.clone();
            if let Some(window) = reported.context_window.filter(|w| *w > 0) {
                entry.usage.window = window;
            } else if entry.usage.window == 0 {
                entry.usage.window = fallback_window;
            }
            if reported.context_tokens > 0 {
                entry.usage.used = reported.context_tokens;
                entry.usage.cached = reported.cached_tokens;
            }
            entry.usage.has_session = true;
            (inserted || prev != entry.usage).then(|| entry.usage.clone())
        };
        if let Some(updated) = updated {
            self.emit_context(channel_id, &updated);
        }
    }

    /// The global team as the person set it on the members panel.
    pub(super) fn setup(&self) -> TeamSetup {
        self.store.cached_team_setup(TEAM).map(|arc| (*arc).clone()).unwrap_or_default()
    }

    /// The global team as it works now.
    pub(super) fn global_team(setup: &TeamSetup, connected_list: &[seating::Connected<'_>]) -> Team {
        let seating = seating::seated(setup, connected_list);
        Team { agents: agents(&seating, providers::agent_name), access: seating.access }
    }

    /// The team a channel works with: its own setup (falling back to the global team) with global access, or the one
    /// model a DM chats with.
    pub(super) fn team_of(stored: &StoredChannel, setup: &TeamSetup, connected_list: &[seating::Connected<'_>]) -> Team {
        if let Some(lead) = stored.model.clone().filter(|_| stored.kind == ChannelKind::Dm) {
            let seating = Seating { lead, workers: Vec::new(), reviewer: None, access: setup.access };
            return Team { agents: agents(&seating, providers::agent_name), access: setup.access };
        }
        match &stored.team {
            Some(own) => Self::global_team(&TeamSetup { access: setup.access, ..own.clone() }, connected_list),
            None => Self::global_team(setup, connected_list),
        }
    }

    fn fallback_window_for(provider: ProviderId, model: &str, providers: &[Provider], observed: &HashMap<(ProviderId, String), u64>) -> u64 {
        if let Some(&window) = observed.iter().find(|((p, m), _)| *p == provider && m == model).map(|(_, w)| w) {
            return window;
        }
        let catalog = providers.iter().find(|known| known.id == provider).map(|known| known.models.as_slice()).unwrap_or_default();
        providers::context_window_for(provider, model, catalog)
    }

    /// All channel ids currently busy with a lead run, worker, or background review.
    pub(super) fn active_channels(&self) -> HashSet<String> {
        let mut active: HashSet<String> = held(&self.runs).keys().cloned().collect();
        active.extend(held(&self.workers).keys().map(|(ch, _)| ch.clone()));
        active.extend(held(&self.reviews).keys().map(|(ch, _)| ch.clone()));
        active
    }

    /// Whether anyone of a channel is at work: its lead, a task's worker, or a background review.
    pub(super) fn busy(&self, id: &str) -> bool {
        // Workers and reviews first: one that ends wakes the lead before it lets go, so the channel is never seen idle
        // in between.
        held(&self.workers).keys().any(|(ch, _)| ch == id) || held(&self.reviews).keys().any(|(ch, _)| ch == id) || held(&self.runs).contains_key(id)
    }

    fn pending_of(run: &Run) -> Pending {
        let queued: Vec<String> = run.waiting.iter().filter(|item| !item.steered).filter_map(|item| item.message.clone()).collect();
        let (mut sent, read) = run.live.as_ref().map(|live| live.written()).unwrap_or_default();
        let live_unread = !sent.is_empty();
        let interrupting = run.waiting.iter().any(|item| item.steered && item.message.is_some());
        sent.extend(run.waiting.iter().filter(|item| item.steered).filter_map(|item| item.message.clone()));
        let send_now = !queued.is_empty() || (live_unread && run.resumes && !interrupting);
        Pending { working: true, queued, sent, read: run.read.iter().cloned().chain(read).collect(), send_now, asking: None }
    }

    fn pending(&self) -> HashMap<String, Pending> {
        let mut pending: HashMap<String, Pending> = held(&self.runs).iter().map(|(id, run)| (id.clone(), Self::pending_of(run))).collect();
        for id in self.active_channels() {
            pending.entry(id).or_default().working = true;
        }
        for (id, asks) in held(&self.asks).iter() {
            pending.entry(id.clone()).or_default().asking = asks.first().map(|(_, agent, asked)| asking(agent, asked));
        }
        pending
    }

    pub(super) fn pending_for(&self, id: &str) -> Pending {
        let working = self.busy(id);
        let mut pending = held(&self.runs).get(id).map(Self::pending_of).unwrap_or(Pending { working, ..Pending::default() });
        if let Some(asks) = held(&self.asks).get(id) {
            pending.asking = asks.first().map(|(_, agent, asked)| asking(agent, asked));
        }
        pending
    }

    fn channel_view(stored: &StoredChannel, ctx: &ChannelViewCtx<'_>, pending: Pending) -> Channel {
        let (team, lead, tasks_paused) = if let Some(seat) = stored.model.as_ref().filter(|_| stored.kind == ChannelKind::Dm) {
            let window = Self::fallback_window_for(seat.provider, &seat.model, ctx.providers, ctx.observed);
            (None, Some((seat.provider, seat.model.clone(), window)), None)
        } else {
            let channel_team = if stored.team.is_some() { Self::team_of(stored, &ctx.data.team_setup, ctx.connected) } else { ctx.global_team.clone() };
            let lead = channel_team
                .agents
                .first()
                .map(|a| (a.provider, a.model.clone(), Self::fallback_window_for(a.provider, &a.model, ctx.providers, ctx.observed)));
            (Some(channel_team), lead, ctx.data.paused_tasks.get(&stored.id).copied())
        };
        let context = lead.map(|(lead_provider, lead_model, fallback_window)| {
            let has_session =
                ctx.data.lead_sessions.get(&stored.id).is_some_and(|set| set.contains(lead_provider.as_str())) || ctx.handoffs.contains_key(&stored.id);
            if let Some(kept) = ctx.contexts.get(&stored.id).filter(|kept| kept.provider == lead_provider) {
                let mut usage = kept.usage.clone();
                if usage.window == 0 || kept.model != lead_model {
                    usage.window = fallback_window;
                }
                usage.has_session = has_session || usage.has_session;
                return usage;
            }
            ContextUsage { used: 0, window: fallback_window, cached: 0, compacting: false, has_session }
        });
        let limit_over = !stored.auto_continue && stored.paused_until.into_iter().chain(tasks_paused).any(|until| until <= crate::store::now());
        Channel {
            id: stored.id.clone(),
            project_id: stored.project_id.clone(),
            kind: stored.kind,
            name: stored.name.clone(),
            folder: stored.folder.clone(),
            extra_folders: stored.extra_folders.clone(),
            model: stored.model.clone(),
            team,
            worktree: stored.worktree,
            pending,
            unread: stored.unread,
            // What a usage limit paused goes on by itself once it resets, and waits on no one until then; when it does
            // not go on by itself, it waits for the person from then on.
            waiting: if limit_over { Some(Waiting::Limit) } else { stored.waiting.filter(|_| stored.paused_until.is_none()) },
            question: stored.question.clone().filter(|_| stored.waiting == Some(Waiting::Question) && stored.paused_until.is_none()),
            replied_at: stored.replied_at,
            context,
            landing: stored.landing.clone(),
            pause: ChannelPause {
                paused_until: stored.paused_until,
                paused_by: stored.paused_by.clone(),
                tasks_paused: tasks_paused.is_some(),
                auto_continue: stored.auto_continue,
            },
            suggestion: stored.suggestion.clone(),
            archived: stored.archived,
            archived_at: stored.archived_at,
            automation: stored.automation,
            created_at: stored.created_at,
        }
    }

    pub(super) fn single_channel(&self, id: &str) -> Answer<Channel> {
        let data = self.store.snapshot_data(SETTINGS, CURRENT)?;
        let stored = data.channels.iter().find(|ch| ch.id == id).ok_or_else(|| "That channel no longer exists.".to_owned())?;
        let providers = held(&self.providers);
        let connected_list = connected(&providers);
        let global_team = Self::global_team(&data.team_setup, &connected_list);
        let observed = held(&self.observed_windows);
        let handoffs = held(&self.handoffs);
        let contexts = held(&self.contexts);
        let ctx = ChannelViewCtx {
            data: &data,
            global_team: &global_team,
            providers: &providers,
            connected: &connected_list,
            observed: &observed,
            handoffs: &handoffs,
            contexts: &contexts,
        };
        Ok(Self::channel_view(stored, &ctx, self.pending_for(id)))
    }

    pub(super) fn snapshot(&self) -> Answer<Snapshot> {
        let data = self.store.snapshot_data(SETTINGS, CURRENT)?;
        let mut pending = self.pending();
        let providers = held(&self.providers).clone();
        let connected_list = connected(&providers);
        let team = Self::global_team(&data.team_setup, &connected_list);
        let channels: Vec<Channel> = {
            let observed = held(&self.observed_windows);
            let handoffs = held(&self.handoffs);
            let contexts = held(&self.contexts);
            let ctx = ChannelViewCtx {
                data: &data,
                global_team: &team,
                providers: &providers,
                connected: &connected_list,
                observed: &observed,
                handoffs: &handoffs,
                contexts: &contexts,
            };
            data.channels.iter().map(|stored| Self::channel_view(stored, &ctx, pending.remove(&stored.id).unwrap_or_default())).collect()
        };
        let current = data.current.as_ref().filter(|id| channels.iter().any(|ch| &ch.id == *id)).cloned();
        let drafts: BTreeMap<String, String> =
            data.channels.iter().filter_map(|ws| ws.draft.as_ref().filter(|text| !text.trim().is_empty()).map(|text| (ws.id.clone(), text.clone()))).collect();
        let draft_images: Vec<String> = data.channels.iter().filter(|ws| ws.draft_images).map(|ws| ws.id.clone()).collect();
        let projects: Vec<Project> = data.projects.iter().map(|project| Project::from(project.as_ref())).collect();
        Ok(Snapshot {
            providers,
            looked: self.paths.initialized(),
            projects,
            channels,
            team,
            current,
            browser: self.browser_state(&data.settings.browser),
            dictation: self.local.dictation_ready(),
            settings: (*data.settings).clone(),
            drafts,
            draft_images,
            startup: Startup { recovered: self.store.recovered().is_some(), fresh_start: data.fresh_start },
            home: self.home.clone(),
            data: self.data_display.clone(),
            version: env!("CARGO_PKG_VERSION").to_owned(),
        })
    }

    pub(super) fn settings(&self) -> Answer<Settings> {
        // Settings kept by a newer version that this one cannot read fall back to the shipped ones.
        self.store.cached_settings(SETTINGS)
    }

    /// The saved theme read straight from SQLite on startup so the native host paints the right surface on frame 0.
    pub fn initial_theme(&self) -> Theme {
        self.settings().map(|settings| settings.theme).unwrap_or_default()
    }

    /// Cached disk probe for installed browsers and downloaded Chromium so `snapshot()` skips repeated filesystem scans.
    fn cached_browsers(&self) -> (Vec<Browser>, bool) {
        let mut slot = held(&self.browser_cache);
        if let Some((installed, downloaded)) = slot.as_ref() {
            if *downloaded || !self.playwright_browsers.is_dir() {
                return (installed.clone(), *downloaded);
            }
        }
        let installed = providers::installed_browsers();
        let downloaded = providers::chromium_in(&self.playwright_browsers).is_some();
        *slot = Some((installed.clone(), downloaded));
        (installed, downloaded)
    }

    /// The browser agents use, and whether Chromium is downloaded.
    fn browser_state(&self, settings: &BrowserSettings) -> BrowserState {
        let (installed, downloaded) = self.cached_browsers();
        BrowserState {
            current: providers::browser_in_effect(settings.chosen, &installed),
            installed,
            downloaded,
            download: held(&self.chromium).clone(),
            megabytes: providers::CHROMIUM_MEGABYTES,
        }
    }

    /// The command that starts the browser agents use, or None while it is not ready: Chromium not downloaded.
    pub(super) fn browser_command(&self, settings: &BrowserSettings) -> Option<McpCommand> {
        let (installed, _) = self.cached_browsers();
        providers::playwright_mcp_command(providers::browser_in_effect(settings.chosen, &installed), &self.playwright_browsers)
    }

    /// Attaches a per-turn live-preview Playwright config when `base` is present.
    pub(super) fn prepare_browser(&self, channel_id: &str, handle: &str, base: Option<&McpCommand>) -> Option<crate::browser::BrowserLease> {
        self.browsers.prepare(&self.data_dir, channel_id, handle, base?, Arc::clone(&self.clock))
    }

    /// Creates a turn-scoped computer-use lease and loopback bearer token when Computer use is enabled for this turn.
    pub(super) async fn prepare_computer(self: &Arc<Self>, context: &Context, agent: &Agent, access: Access, cwd: &Path) -> Option<ComputerGrantGuard> {
        let channel_id = &context.channel_id;
        if !context.computer_for(agent.provider, access) {
            return None;
        }
        let port = self.ensure_bridge_listener().await.ok()?;
        let lease = self.computers.lease(&self.data_dir, channel_id, &agent.handle);
        let token = crate::link::fresh_token();
        held(&self.computer_grants).insert(
            token.clone(),
            ComputerGrant {
                lease_id: lease.id().to_owned(),
                channel_id: channel_id.to_owned(),
                handle: agent.handle.clone(),
                agent_name: agent.name.clone(),
                access,
                asks: true,
                cwd: cwd.to_owned(),
            },
        );
        Some(ComputerGrantGuard { engine: Arc::clone(self), token, port, _lease: lease })
    }

    /// Downloads Chromium, its progress and how it ended told in snapshots. One already under way goes on.
    pub(super) fn download_chromium(self: &Arc<Self>) {
        {
            let mut chromium = held(&self.chromium);
            if chromium.progress.is_some() {
                return;
            }
            *chromium = Download { progress: Some(0), error: None };
        }
        self.changed();
        let engine = self.clone();
        tokio::spawn(async move {
            let paths = engine.ready().await;
            let ended = providers::download_chromium(paths, &engine.playwright_browsers, |percent| {
                held(&engine.chromium).progress = Some(percent);
                engine.changed();
            })
            .await;
            if let Err(why) = &ended {
                crate::log_warn!("browser", "{why}");
            }
            *held(&engine.browser_cache) = None;
            *held(&engine.chromium) = Download { progress: None, error: ended.err() };
            engine.changed();
        });
    }

    /// Keeps the team for one channel (when `channel_id` is given) or the global default team (when omitted).
    pub(super) fn set_team(&self, channel_id: Option<&str>, setup: &TeamSetup) -> Answer<Team> {
        setup.check()?;
        if let Some(id) = channel_id {
            if self.store.channel(id)?.kind != ChannelKind::Channel {
                return Err("Only a channel has a team.".to_owned());
            }
            let kept = TeamSetup { access: self.setup().access, ..setup.clone() };
            self.store.set_channel_team(id, &kept)?;
            self.team_changed.notify_waiters();
            self.changed_channel(id);
            return Ok(Self::global_team(&kept, &connected(&held(&self.providers))));
        }
        let raw = serde_json::to_string(setup).map_err(|error| error.to_string())?;
        self.store.set_setting(TEAM, &raw)?;
        self.team_changed.notify_waiters();
        self.changed();
        Ok(Self::global_team(setup, &connected(&held(&self.providers))))
    }

    /// Returns the channel's current team from the store, falling back to `context.team`.
    pub(super) fn fresh_team(&self, context: &Context) -> Vec<Agent> {
        self.store.channel(&context.channel_id).ok().map(|stored| self.team_now(&stored).agents).unwrap_or_else(|| context.team.clone())
    }

    /// The channel's reviewer now, if it has one.
    pub(super) fn reviewer_now(&self, context: &Context) -> Option<Agent> {
        self.fresh_team(context).into_iter().find(|agent| agent.role == Role::Reviewer)
    }

    /// Returns once the channel's reviewer is turned off or runs on another model than `reviewer`.
    pub(super) async fn reviewer_replaced(&self, context: &Context, reviewer: &Agent) {
        loop {
            let mut changed = std::pin::pin!(self.team_changed.notified());
            changed.as_mut().enable();
            if !self.reviewer_now(context).is_some_and(|now| now.provider == reviewer.provider && now.model == reviewer.model) {
                return;
            }
            changed.await;
        }
    }

    /// Tells every window what there is now.
    pub(super) fn changed(&self) {
        self.sync_working_marker();
        if self.events.receiver_count() > 0 {
            let _ = self.emit_snapshot();
        }
    }

    /// Pushes a lightweight single-channel update instead of broadcasting the entire snapshot.
    pub(super) fn changed_channel(&self, id: &str) {
        self.sync_working_marker();
        if self.events.receiver_count() > 0 {
            let _ = self.emit_channel(id);
        }
    }
}
