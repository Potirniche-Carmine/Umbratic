//! The engine itself: it answers the interface's requests and runs the teams.
//!
//! A run is what one request from the person sets off. The lead gets the request, whoever it names; each
//! line of its reply that starts with a teammate's handle is a task for that teammate, and what it wrote before the
//! first of them is shown to the person at once; a worker's report goes to the reviewer until the reviewer passes
//! it; all results of a round go back to the lead together; a reply with no task in it is the answer.

use std::collections::{HashMap, HashSet, VecDeque};
use std::future::Future;
use std::io::Read;
use std::ops::Deref;
use std::path::{Path, PathBuf};
use std::pin::Pin;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant};

use futures_util::future::join_all;
use serde::de::DeserializeOwned;
use serde::Serialize;
use serde_json::{json, Value};
use tokio::io::{AsyncBufReadExt, AsyncRead, AsyncReadExt, AsyncWriteExt};
use tokio::sync::{broadcast, mpsc, Notify};
use tokio::task::{JoinHandle, JoinSet};

use crate::auto;
use crate::handoff::{self, TopicDecision};
use crate::model::{
    agents, Access, Activity, Agent, Author, Browse, BrowseEntry, BrowserSettings, Busy, ContextUsage, Extensions, FileView, ImageAttachment, Landing,
    LandingAction, LandingMode, LandingStatus, Limit, Message, MessageImage, MessageKind, Provider, ProviderId, ReviewCadence, Role, SavedSeats, Settings,
    Snapshot, Team, TeamChoice, TeamMode, Theme, Verdict, Waiting, Workstream, DEFAULT, LEAD, USER,
};
use crate::providers::{self, extensions, strip_ansi, Heard, Paths, Steering, Turn, TurnUsage};
use crate::store::{random_id, Draft, SeatState, Store};
use crate::team::{self, Checked, Outcome, Task};
use crate::worktrees::{self, ActiveWorktree, FolderBaseline, MergeOutcome};

const CURRENT: &str = "current";
const SETTINGS: &str = "settings";
const CONNECTED_PROVIDERS: &str = "connected_providers";
const STILL_BUSY: &str = "Umbratic is still busy with that one.";
/// How often the engine looks for newer versions of the CLIs while it runs, after the look as it starts.
const LOOK_FOR_UPDATES: Duration = Duration::from_secs(10 * 60 * 60);
/// How often the engine refreshes each CLI's plugins, connectors and skills in the background.
const REFRESH_EVERY: Duration = Duration::from_secs(5 * 60 * 60);
/// How quickly a transient plugin listing error is retried instead of staying cached for `REFRESH_EVERY`.
const ERROR_RETRY_EVERY: Duration = Duration::from_secs(30);
/// Minimum interval between manual extensions refreshes for one CLI.
const REFRESH_COOLDOWN: Duration = Duration::from_secs(8);
/// How long a fast extensions load waits for slow remote MCP connector probes before returning plugins and skills first.
const CONNECTORS_GRACE: Duration = Duration::from_millis(250);
/// The least time between two askings of one CLI for its limits.
const ASK_LIMITS: Duration = Duration::from_secs(60);

/// Lead context-window tracking held in memory per workstream, tagged with the lead's provider and model so switching
/// seats resets stale token counts cleanly.
#[derive(Clone)]
struct KeptContext {
    provider: ProviderId,
    model: String,
    usage: ContextUsage,
}

/// One serialized event broadcast to connected windows, with cheap metadata for per-socket step filtering.
#[derive(Clone, Debug)]
pub struct BroadcastEvent {
    pub line: Arc<String>,
    /// Present only for `"step"` events: `(workstream_id, run_id, handle)`.
    pub step: Option<(String, String, String)>,
}

impl Deref for BroadcastEvent {
    type Target = str;

    fn deref(&self) -> &str {
        self.line.as_str()
    }
}

impl AsRef<str> for BroadcastEvent {
    fn as_ref(&self) -> &str {
        self.line.as_str()
    }
}

/// Tracks which `(workstream_id, run_id, handle)` agent logs connected windows currently have open.
/// Lets `emit_step` skip JSON serialization and broadcast channel traffic when nobody is watching that log.
#[derive(Default)]
struct StepWatchers {
    /// Total active server connections registered via `register_step_watcher`.
    registered: usize,
    /// Connections that have not sent `steps.watch` yet (legacy wildcard listeners).
    wildcard: usize,
    /// Active refcounts per watched `(workstream_id, run_id, handle)`.
    targets: HashMap<(String, String, String), usize>,
}

/// RAII guard for one WebSocket connection's `steps.watch` subscription.
pub struct StepWatchGuard {
    watchers: Arc<Mutex<StepWatchers>>,
    current: Option<Vec<(String, String, String)>>,
}

impl StepWatchGuard {
    /// Updates this connection's watched step targets (`None` = wildcard, `Some(list)` = explicit filter).
    pub fn set(&mut self, next: Option<&[(String, String, String)]>) {
        let mut watchers = held(&self.watchers);
        match self.current.take() {
            None => watchers.wildcard = watchers.wildcard.saturating_sub(1),
            Some(old) => {
                for target in old {
                    if let Some(count) = watchers.targets.get_mut(&target) {
                        *count = count.saturating_sub(1);
                        if *count == 0 {
                            watchers.targets.remove(&target);
                        }
                    }
                }
            }
        }
        match next {
            None => {
                watchers.wildcard += 1;
                self.current = None;
            }
            Some(targets) => {
                let mut deduped = Vec::with_capacity(targets.len());
                for target in targets {
                    if !deduped.contains(target) {
                        *watchers.targets.entry(target.clone()).or_insert(0) += 1;
                        deduped.push(target.clone());
                    }
                }
                self.current = Some(deduped);
            }
        }
    }
}

impl Drop for StepWatchGuard {
    fn drop(&mut self) {
        let mut watchers = held(&self.watchers);
        watchers.registered = watchers.registered.saturating_sub(1);
        match self.current.take() {
            None => watchers.wildcard = watchers.wildcard.saturating_sub(1),
            Some(old) => {
                for target in old {
                    if let Some(count) = watchers.targets.get_mut(&target) {
                        *count = count.saturating_sub(1);
                        if *count == 0 {
                            watchers.targets.remove(&target);
                        }
                    }
                }
            }
        }
    }
}

pub struct Engine {
    /// The data folder: the one place Umbratic keeps anything.
    data_dir: PathBuf,
    data_display: String,
    home: String,
    store: Store,
    ask_shell: bool,
    /// Where the CLIs are looked for. Known once the engine has looked for them, which every request waits for.
    paths: tokio::sync::OnceCell<Paths>,
    providers: Mutex<Vec<Provider>>,
    /// CLIs that have ever signed in on this computer, persisted in SQLite `settings` so disconnected ones remain visible to reconnect.
    connected_providers: Mutex<HashSet<ProviderId>>,
    /// The newest version of each CLI, as its maker last said.
    newest: Mutex<HashMap<ProviderId, String>>,
    events: broadcast::Sender<BroadcastEvent>,
    /// Active `steps.watch` subscriptions across connected WebSocket windows.
    step_watchers: Arc<Mutex<StepWatchers>>,
    /// The run of each workstream whose team is at work.
    runs: Mutex<HashMap<String, Run>>,
    /// What each working agent is doing.
    activity: Mutex<Vec<Activity>>,
    /// An agent takes one turn at a time: its CLI session is one conversation.
    turns: Mutex<HashMap<Seat, Arc<tokio::sync::Mutex<()>>>>,
    jobs: Mutex<Jobs>,
    /// When each CLI was last asked for its limits, and whether an asking is waiting for its minute to pass.
    asked: Mutex<HashMap<ProviderId, (Option<Instant>, bool)>>,
    /// What each CLI last listed of its plugins, connectors and skills. In memory only, as the limits are: it is
    /// the CLI's to say again.
    extensions: Mutex<HashMap<ProviderId, Kept>>,
    /// Live context-window usage of each workstream's lead CLI session, kept in memory only.
    contexts: Mutex<HashMap<String, KeptContext>>,
    /// Most recently observed context window per `(provider, model)` reported directly by a CLI, so new turns and
    /// workstreams start with the true capacity instead of jumping between fallback and reported windows.
    observed_windows: Mutex<HashMap<(ProviderId, String), u64>>,
    /// One-shot compaction summary to prepend to the lead's next fresh session (used when a CLI compacts by handoff).
    handoffs: Mutex<HashMap<String, String>>,
    /// Last synchronized Playwright MCP state for CLIs without per-turn MCP flags (Antigravity, Grok).
    browser_synced: Mutex<HashMap<ProviderId, bool>>,
    /// Serializes Playwright MCP sync commands per CLI so rapid setting toggles apply in order.
    browser_sync_locks: Mutex<HashMap<ProviderId, Arc<tokio::sync::Mutex<()>>>>,
    /// Loopback MCP bridge port (`127.0.0.1`), started lazily on the first Direct-mode run.
    bridge_port: tokio::sync::OnceCell<u16>,
    /// Ephemeral bearer tokens active while a Direct-mode run executes, mapped to the run grant.
    bridge_grants: Mutex<HashMap<String, BridgeGrant>>,
    /// CLIs without per-turn MCP flags (Antigravity / Grok) that already synced `--mcp-bridge`.
    bridge_synced: Mutex<HashSet<ProviderId>>,
    /// Serializes `--mcp-bridge` connector registration per CLI without per-turn MCP flags.
    bridge_sync_locks: Mutex<HashMap<ProviderId, Arc<tokio::sync::Mutex<()>>>>,
    /// Serializes extension listings/refreshes per CLI so manual refreshes never collide with background preloads.
    extension_locks: Mutex<HashMap<ProviderId, Arc<tokio::sync::Mutex<()>>>>,
    /// Serializes `workstreams.setTeam` edits and pending-team application per workstream.
    team_locks: Mutex<HashMap<String, Arc<Mutex<()>>>>,
    /// Serializes worker->`team/` snapshots and merges per workstream (`merge_lock` -> `turns[(ws, lead)]`).
    merge_locks: Mutex<HashMap<String, Arc<tokio::sync::Mutex<()>>>>,
    /// Serializes lazy `reviewer/` worktree setup + review turns per workstream in `PerWorker` mode.
    reviewer_locks: Mutex<HashMap<String, Arc<tokio::sync::Mutex<()>>>>,
    /// Leaf locks per canonical repo root serializing `git worktree add/remove/prune`.
    repo_locks: Mutex<HashMap<PathBuf, Arc<tokio::sync::Mutex<()>>>>,
}

/// What a CLI last listed beyond its own tools, asked for behind the windows so that its page has it at once.
#[derive(Default)]
struct Kept {
    /// What its page shows, and every plugin its marketplaces offer, for a search to look through.
    listed: Option<extensions::Listed>,
    /// When `listed` was last populated.
    listed_at: Option<Instant>,
    /// When the CLI last brought its marketplaces up to date.
    refreshed: Option<Instant>,
    /// When a manual refresh was last triggered.
    manual_at: Option<Instant>,
    /// It is being asked again behind its page.
    asking: bool,
    /// Notified when an in-flight `asking` finishes so callers coalesce instead of spawning duplicate CLI scans.
    done: Arc<Notify>,
    /// How many changes were made to it. What was asked before the last of them is out of date.
    changes: u64,
}

/// Clears `asking` and wakes coalesced waiters even if an async extensions scan is cancelled or errors.
struct AskingGuard<'a> {
    extensions: &'a Mutex<HashMap<ProviderId, Kept>>,
    id: ProviderId,
    active: bool,
}

impl AskingGuard<'_> {
    fn finish<R>(mut self, update: impl FnOnce(&mut Kept) -> R) -> R {
        self.active = false;
        let mut map = held(self.extensions);
        let kept = map.entry(self.id).or_default();
        let out = update(kept);
        kept.asking = false;
        kept.done.notify_waiters();
        out
    }
}

impl Drop for AskingGuard<'_> {
    fn drop(&mut self) {
        if self.active {
            let mut map = held(self.extensions);
            let kept = map.entry(self.id).or_default();
            kept.asking = false;
            kept.done.notify_waiters();
        }
    }
}

/// What the engine is doing with each CLI: installing it, updating it, or waiting for its sign-in. One at a time.
#[derive(Default)]
struct Jobs {
    running: HashMap<ProviderId, JoinHandle<()>>,
    /// Stdin channels for active sign-in commands that ask for an authentication code.
    sign_in_inputs: HashMap<ProviderId, mpsc::UnboundedSender<String>>,
    /// How many jobs have started or ended for each CLI. A look at the CLIs that one started or ended during leaves
    /// that CLI as the job shows it.
    changes: HashMap<ProviderId, u64>,
}

impl Jobs {
    fn busy(&self, id: ProviderId) -> bool {
        self.running.get(&id).is_some_and(|job| !job.is_finished())
    }

    fn start(&mut self, id: ProviderId, job: JoinHandle<()>) {
        *self.changes.entry(id).or_default() += 1;
        self.running.insert(id, job);
    }

    fn end(&mut self, id: ProviderId) -> Option<JoinHandle<()>> {
        *self.changes.entry(id).or_default() += 1;
        self.sign_in_inputs.remove(&id);
        self.running.remove(&id)
    }
}

/// An agent of a workstream: the workstream's id and the agent's handle.
type Seat = (String, String);

struct Run {
    id: String,
    task: JoinHandle<()>,
    /// What the person wrote while the team was at work, for the lead's next turn: it wakes a lead that is waiting
    /// on workers, unless messages are queued.
    waiting: Vec<(String, Vec<MessageImage>)>,
    /// The lead's turn, while its CLI reads what the person writes as it goes.
    live: Option<Arc<Steering>>,
    /// What the person wrote that the lead read while its turn ran.
    steered: Vec<String>,
    /// What the person wrote to a Direct agent's subagent, by its handle, for the subagent's next turn. A handle is
    /// here only while its subagent can still read what is put under it.
    asked: HashMap<String, Vec<(String, Vec<MessageImage>)>>,
    /// Wakes the run loop immediately when the person sends a steering message while workers are running.
    steer: Arc<Notify>,
    /// Signals deterministic cancellation so Stop interrupts active turns and worker JoinSets promptly.
    cancel: Arc<Notify>,
    /// Team change requested while this run is in flight, applied once the run finishes or stops.
    pending_team: Option<TeamChoice>,
}

/// What a run knows from its start: a team changed meanwhile applies to the next one.
#[derive(Clone)]
struct Context {
    workstream_id: String,
    run_id: String,
    folder: PathBuf,
    team_cwd: PathBuf,
    worktree: Option<ActiveWorktree>,
    team: Vec<Agent>,
    team_mode: TeamMode,
    access: Access,
    browser: BrowserSettings,
    /// How often the reviewer may send a worker's result back before the lead gets it as it is.
    review_rounds: usize,
    review_cadence: ReviewCadence,
    landing_mode: LandingMode,
    copy_ignored: Vec<String>,
    want_worktrees: bool,
    auto_new_topic: bool,
    auto_new_topic_direct: bool,
    bring_chat_on_switch: bool,
    was_waiting_question: bool,
    session_boundary_seq: i64,
    user_msg_seq: i64,
    workstream_name: String,
    stored_branch: Option<String>,
    stored_base_branch: Option<String>,
    stored_base_commit: Option<String>,
    /// The person's `@`-mention handle so the lead can address them directly.
    person: String,
    /// Ephemeral `(port, token)` for Direct mode's `--mcp-bridge`; always `None` outside active Direct runs.
    bridge: Option<(u16, String)>,
}

#[derive(Clone)]
struct BridgeGrant {
    context: Arc<Context>,
    cancel: Arc<Notify>,
    subagent_seq: Arc<AtomicUsize>,
}

struct BridgeGrantGuard {
    engine: Arc<Engine>,
    token: String,
}

impl Drop for BridgeGrantGuard {
    fn drop(&mut self) {
        held(&self.engine.bridge_grants).remove(&self.token);
    }
}

impl Context {
    fn agent(&self, handle: &str) -> Option<&Agent> {
        self.team.iter().find(|agent| agent.handle == handle)
    }
}

enum LeadTurnResult {
    Cancelled,
    Error,
    Delegated(Vec<Task>),
    FinalAnswer(String),
}

type Answer<T = Value> = Result<T, String>;

fn held<T>(lock: &Mutex<T>) -> MutexGuard<'_, T> {
    lock.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
}

/// The CLIs that are signed in, each with the models it lists and the limits it reports: what an automatic team
/// can sit on.
fn connected(providers: &[Provider]) -> Vec<auto::Connected<'_>> {
    let signed_in = providers.iter().filter(|provider| provider.signed_in);
    signed_in.map(|provider| auto::Connected { id: provider.id, models: &provider.models, limits: &provider.limits }).collect()
}

fn given<T: DeserializeOwned>(params: &Value, key: &str) -> Answer<T> {
    serde_json::from_value(params[key].clone()).map_err(|_| format!("The request is missing `{key}`."))
}

fn named(params: &Value, what: &str) -> Answer<String> {
    let name: String = given(params, "name")?;
    let name = name.trim();
    if name.is_empty() {
        Err(format!("Give the {what} a name."))
    } else {
        Ok(name.chars().take(80).collect())
    }
}

fn answer<T: Serialize>(value: T) -> Answer {
    serde_json::to_value(value).map_err(|error| error.to_string())
}

impl Engine {
    /// Opens the data folder. `ask_shell` is for a start from an app, whose PATH is bare.
    pub fn start(data: &Path, ask_shell: bool) -> Answer<Arc<Engine>> {
        std::fs::create_dir_all(data).map_err(|error| format!("The data folder {} could not be made: {error}.", data.display()))?;
        only_mine(data);
        let store = Store::open(&data.join("umbratic.sqlite"))?;
        let cleaned = store.cleanup_orphans(data);
        if cleaned > 0 {
            crate::log_debug!("engine", "removed {cleaned} orphaned attachment/worktree folder(s) on startup");
        }
        let connected_providers: HashSet<ProviderId> = store
            .setting(CONNECTED_PROVIDERS)?
            .and_then(|raw| serde_json::from_str(&raw).ok())
            .unwrap_or_default();
        Ok(Arc::new(Engine {
            data_dir: data.to_path_buf(),
            data_display: data.display().to_string(),
            home: providers::home().display().to_string(),
            store,
            ask_shell,
            paths: tokio::sync::OnceCell::new(),
            providers: Mutex::new(Vec::new()),
            connected_providers: Mutex::new(connected_providers),
            newest: Mutex::default(),
            events: broadcast::channel(1024).0,
            step_watchers: Arc::new(Mutex::default()),
            runs: Mutex::default(),
            activity: Mutex::default(),
            turns: Mutex::default(),
            jobs: Mutex::default(),
            asked: Mutex::default(),
            extensions: Mutex::default(),
            contexts: Mutex::default(),
            observed_windows: Mutex::default(),
            handoffs: Mutex::default(),
            browser_synced: Mutex::default(),
            browser_sync_locks: Mutex::default(),
            bridge_port: tokio::sync::OnceCell::new(),
            bridge_grants: Mutex::default(),
            bridge_synced: Mutex::default(),
            bridge_sync_locks: Mutex::default(),
            extension_locks: Mutex::default(),
            team_locks: Mutex::default(),
            merge_locks: Mutex::default(),
            reviewer_locks: Mutex::default(),
            repo_locks: Mutex::default(),
        }))
    }

    /// Gracefully flushes SQLite WAL and runs `PRAGMA optimize` before process exit or update restart.
    pub fn shutdown(&self) {
        self.store.close_cleanly();
    }

    /// Gently preloads each CLI's extensions and looks for newer versions in the background without competing with
    /// initial app interactivity: staggers limit checks, waits briefly after launch, preloads local extension lists
    /// one CLI at a time, and runs marketplace updates later at low priority.
    pub async fn keep_looking_for_updates(self: Arc<Self>) {
        let paths = self.ready().await;
        // Stagger initial limit checks slightly so launching multiple CLI daemons does not spike CPU on frame 1.
        for (index, id) in ProviderId::ALL.into_iter().enumerate() {
            if index > 0 {
                tokio::time::sleep(Duration::from_millis(300)).await;
            }
            self.ask_limits(id);
        }
        // Let the window settle briefly before starting background extension preloading.
        tokio::time::sleep(Duration::from_secs(1)).await;
        let mut last_updates: Option<Instant> = None;
        let mut first_pass = true;
        loop {
            let look = self.settings().is_ok_and(|settings| settings.check_updates);
            // Pass 1 on startup reads each CLI's local list one at a time (without blocking on slow remote MCP
            // health checks) so every Connections page opens immediately right after startup.
            for id in ProviderId::ALL {
                self.renew_one(id, !first_pass && look).await;
                tokio::time::sleep(Duration::from_millis(if first_pass { 300 } else { 1500 })).await;
            }
            if look && last_updates.is_none_or(|when| when.elapsed() >= LOOK_FOR_UPDATES) {
                self.look_for_updates(paths).await;
                last_updates = Some(Instant::now());
            }
            if first_pass {
                first_pass = false;
                if look {
                    // Bring marketplaces up to date in a calm second pass after startup has settled.
                    tokio::time::sleep(Duration::from_secs(25)).await;
                    for id in ProviderId::ALL {
                        self.renew_one(id, true).await;
                        tokio::time::sleep(Duration::from_secs(3)).await;
                    }
                }
            }
            tokio::time::sleep(REFRESH_EVERY).await;
        }
    }

    /// Looks for the CLIs, once. It takes a moment, so the engine listens before it has looked, and what a
    /// window asks meanwhile waits here: the first snapshot it gets is a true one.
    pub async fn ready(&self) -> &Paths {
        let look = || async {
            let paths = Paths::resolve(self.ask_shell).await;
            self.look_for_providers(&paths).await;
            paths
        };
        self.paths.get_or_init(look).await
    }

    fn paths(&self) -> &Paths {
        self.paths.get().expect("every request waits for `ready`")
    }

    fn merge_lock(&self, ws_id: &str) -> Arc<tokio::sync::Mutex<()>> {
        held(&self.merge_locks).entry(ws_id.to_owned()).or_default().clone()
    }

    fn reviewer_lock(&self, ws_id: &str) -> Arc<tokio::sync::Mutex<()>> {
        held(&self.reviewer_locks).entry(ws_id.to_owned()).or_default().clone()
    }

    fn repo_lock(&self, path: &Path) -> Arc<tokio::sync::Mutex<()>> {
        let key = std::fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
        held(&self.repo_locks).entry(key).or_default().clone()
    }

    async fn repo_lock_for_folder(&self, paths: &Paths, folder: &Path) -> Arc<tokio::sync::Mutex<()>> {
        let root = if folder.is_dir() {
            paths
                .git(folder, &["rev-parse", "--show-toplevel"])
                .await
                .ok()
                .filter(|out| out.success)
                .map(|out| PathBuf::from(out.stdout.trim()))
                .filter(|path| path.is_dir())
        } else {
            None
        };
        self.repo_lock(root.as_deref().unwrap_or(folder))
    }

    pub fn events(&self) -> broadcast::Receiver<BroadcastEvent> {
        self.events.subscribe()
    }

    /// Registers a WebSocket connection so `emit_step` can skip JSON serialization & broadcast when no window watches a log.
    pub fn register_step_watcher(&self) -> StepWatchGuard {
        {
            let mut watchers = held(&self.step_watchers);
            watchers.registered += 1;
            watchers.wildcard += 1;
        }
        StepWatchGuard {
            watchers: Arc::clone(&self.step_watchers),
            current: None,
        }
    }

    fn emit_tagged<T: Serialize>(&self, event: &str, data: &T, step: Option<(String, String, String)>) {
        // Nobody listening is not an error: the windows may all be closed while a team works.
        if self.events.receiver_count() == 0 {
            return;
        }
        #[derive(Serialize)]
        struct Envelope<'a, T: Serialize> {
            event: &'a str,
            data: &'a T,
        }
        if let Ok(line) = serde_json::to_string(&Envelope { event, data }) {
            let _ = self.events.send(BroadcastEvent { line: Arc::new(line), step });
        }
    }

    fn emit<T: Serialize>(&self, event: &str, data: &T) {
        self.emit_tagged(event, data, None);
    }

    fn emit_step(&self, step: &crate::model::Step) {
        let receivers = self.events.receiver_count();
        if receivers == 0 {
            return;
        }
        let target = (step.workstream_id.clone(), step.run_id.clone(), step.handle.clone());
        {
            let watchers = held(&self.step_watchers);
            // If every active receiver is a registered WebSocket client (none are unregistered test subscribers),
            // skip JSON serialization and broadcast completely unless at least one window is watching this log.
            if receivers <= watchers.registered && watchers.wildcard == 0 && !watchers.targets.contains_key(&target) {
                return;
            }
        }
        self.emit_tagged("step", step, Some(target));
    }

    fn context_window(&self, provider: ProviderId, model: &str) -> u64 {
        if let Some(&observed) = held(&self.observed_windows).get(&(provider, model.to_owned())) {
            return observed;
        }
        let providers = held(&self.providers);
        let catalog = providers.iter().find(|known| known.id == provider).map(|known| known.models.as_slice()).unwrap_or_default();
        providers::context_window_for(provider, model, catalog)
    }

    fn remember_window(&self, provider: ProviderId, model: &str, window: u64) {
        if window > 0 {
            held(&self.observed_windows).insert((provider, model.to_owned()), window);
        }
    }

    fn emit_context(&self, workstream_id: &str, context: &ContextUsage) {
        #[derive(Serialize)]
        #[serde(rename_all = "camelCase")]
        struct ContextEvent<'a> {
            workstream_id: &'a str,
            context: &'a ContextUsage,
        }
        self.emit("context", &ContextEvent { workstream_id, context });
    }

    fn record_lead_usage(&self, workstream_id: &str, lead: &Agent, reported: TurnUsage) {
        if let Some(window) = reported.context_window.filter(|w| *w > 0) {
            self.remember_window(lead.provider, &lead.model, window);
        }
        let fallback_window = self.context_window(lead.provider, &lead.model);
        let updated = {
            let mut map = held(&self.contexts);
            let entry = map.entry(workstream_id.to_owned()).or_insert_with(|| KeptContext {
                provider: lead.provider,
                model: lead.model.clone(),
                usage: ContextUsage { used: 0, window: fallback_window, cached: 0, compacting: false, has_session: true },
            });
            if entry.provider != lead.provider {
                entry.provider = lead.provider;
                entry.model = lead.model.clone();
                entry.usage = ContextUsage { used: 0, window: fallback_window, cached: 0, compacting: false, has_session: true };
            } else if entry.model != lead.model {
                entry.model = lead.model.clone();
                entry.usage.window = fallback_window;
            }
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
            entry.usage.clone()
        };
        self.emit_context(workstream_id, &updated);
    }

    fn build_team(choice: &TeamChoice, connected_list: &[auto::Connected<'_>], max_workers: usize) -> Team {
        let seated = auto::seated(choice, connected_list, max_workers);
        let seated_agents = agents(&seated, providers::agent_name);
        let mode = choice.resolved_mode();
        let saved = (mode != TeamMode::Custom && choice.customized).then(|| SavedSeats {
            lead: choice.lead.clone(),
            workers: choice.workers.clone(),
            reviewer: choice.reviewer.clone(),
        });
        Team { agents: seated_agents, access: seated.access, auto: seated.auto, mode, saved }
    }

    #[allow(clippy::too_many_arguments)]
    fn build_workstream(
        stored: &crate::store::StoredWorkstream,
        data: &crate::store::SnapshotData,
        providers: &[Provider],
        connected_list: &[auto::Connected<'_>],
        working: bool,
        pending: Option<&TeamChoice>,
        handoffs: &HashMap<String, String>,
        contexts: &HashMap<String, KeptContext>,
        observed_windows: &HashMap<(ProviderId, String), u64>,
    ) -> Workstream {
        let team = Self::build_team(&stored.team, connected_list, data.settings.max_workers);
        let pending_team = pending.map(|choice| Self::build_team(choice, connected_list, data.settings.max_workers));
        let context = team.agents.first().map(|lead| {
            let catalog = providers.iter().find(|known| known.id == lead.provider).map(|known| known.models.as_slice()).unwrap_or_default();
            let fallback_window = observed_windows
                .get(&(lead.provider, lead.model.clone()))
                .copied()
                .unwrap_or_else(|| providers::context_window_for(lead.provider, &lead.model, catalog));
            // A Direct agent on another model than its sessions are for has none: its first message starts one.
            let away = stored.left_model.is_some();
            let has_session = !away
                && (data.lead_sessions.get(&stored.id).is_some_and(|set| set.contains(lead.provider.as_str())) || handoffs.contains_key(&stored.id));
            if let Some(kept) = contexts.get(&stored.id).filter(|_| !away) {
                if kept.provider == lead.provider {
                    let mut usage = kept.usage.clone();
                    if usage.window == 0 || kept.model != lead.model {
                        usage.window = fallback_window;
                    }
                    usage.has_session = has_session || usage.has_session;
                    return usage;
                }
            }
            ContextUsage { used: 0, window: fallback_window, cached: 0, compacting: false, has_session }
        });
        Workstream {
            working,
            team,
            pending_team,
            id: stored.id.clone(),
            folder_id: stored.folder_id.clone(),
            name: stored.name.clone(),
            unread: stored.unread,
            waiting: stored.waiting,
            replied_at: stored.replied_at,
            context,
            landing: stored.landing.clone(),
        }
    }

    fn single_workstream(&self, id: &str) -> Answer<Workstream> {
        let data = self.store.snapshot_data(SETTINGS, CURRENT)?;
        let stored = data.workstreams.iter().find(|ws| ws.id == id).ok_or_else(|| "That workstream no longer exists.".to_owned())?;
        let (working, pending) = {
            let runs = held(&self.runs);
            match runs.get(id) {
                Some(run) => (true, run.pending_team.clone()),
                None => (false, None),
            }
        };
        let providers = held(&self.providers).clone();
        let connected_list = connected(&providers);
        let handoffs = held(&self.handoffs);
        let contexts = held(&self.contexts);
        let observed_windows = held(&self.observed_windows);
        Ok(Self::build_workstream(stored, &data, &providers, &connected_list, working, pending.as_ref(), &handoffs, &contexts, &observed_windows))
    }

    fn snapshot(&self) -> Answer<Snapshot> {
        let mut data = self.store.snapshot_data(SETTINGS, CURRENT)?;
        // Guarantee every folder always has at least one workstream ("Default"), even for databases saved before this rule.
        let mut repaired = false;
        for folder in &data.folders {
            if !data.workstreams.iter().any(|workstream| workstream.folder_id == folder.id) {
                self.store.add_workstream(&folder.id, "Default", &self.first_team()?)?;
                repaired = true;
            }
        }
        if repaired {
            data = self.store.snapshot_data(SETTINGS, CURRENT)?;
        }
        let active: HashMap<String, Option<TeamChoice>> =
            held(&self.runs).iter().map(|(id, run)| (id.clone(), run.pending_team.clone())).collect();
        let providers = held(&self.providers).clone();
        let connected_list = connected(&providers);
        let handoffs = held(&self.handoffs);
        let contexts = held(&self.contexts);
        let observed_windows = held(&self.observed_windows);
        let workstreams: Vec<Workstream> = data
            .workstreams
            .iter()
            .map(|stored| {
                let entry = active.get(&stored.id);
                Self::build_workstream(
                    stored,
                    &data,
                    &providers,
                    &connected_list,
                    entry.is_some(),
                    entry.and_then(|pending| pending.as_ref()),
                    &handoffs,
                    &contexts,
                    &observed_windows,
                )
            })
            .collect();
        drop(observed_windows);
        drop(contexts);
        drop(handoffs);
        let current = data.current.as_ref().filter(|id| workstreams.iter().any(|workstream| &workstream.id == *id)).cloned();
        let drafts: std::collections::BTreeMap<String, String> = data
            .workstreams
            .iter()
            .filter_map(|ws| ws.draft.as_ref().filter(|text| !text.trim().is_empty()).map(|text| (ws.id.clone(), text.clone())))
            .collect();
        Ok(Snapshot {
            providers,
            folders: data.folders.clone(),
            workstreams,
            current,
            settings: data.settings.clone(),
            drafts,
            home: self.home.clone(),
            data: self.data_display.clone(),
            version: env!("CARGO_PKG_VERSION").to_owned(),
        })
    }

    fn settings(&self) -> Answer<Settings> {
        // Settings kept by a newer version that this one cannot read fall back to the shipped ones.
        self.store.cached_settings(SETTINGS)
    }

    /// The saved theme read straight from SQLite on startup so the native host paints the right surface on frame 0.
    pub fn initial_theme(&self) -> Theme {
        self.settings().map(|settings| settings.theme).unwrap_or_default()
    }

    /// Synchronizes Playwright MCP for a CLI without per-turn MCP flags (Antigravity / Grok) in serialized order.
    async fn sync_browser_provider(self: &Arc<Self>, id: ProviderId, enabled: bool) {
        if !matches!(id, ProviderId::Antigravity | ProviderId::Grok) {
            return;
        }
        let lock = held(&self.browser_sync_locks).entry(id).or_default().clone();
        let _guard = lock.lock().await;
        if held(&self.browser_synced).get(&id).copied() == Some(enabled) {
            return;
        }
        let paths = self.ready().await;
        match extensions::sync_browser(id, paths, enabled).await {
            Ok(changed) => {
                held(&self.browser_synced).insert(id, enabled);
                if changed {
                    let mut map = held(&self.extensions);
                    let kept = map.entry(id).or_default();
                    kept.changes += 1;
                    kept.listed = None;
                }
            }
            Err(_) => {
                // Leave `browser_synced` unrecorded so the next turn retries once the CLI is ready.
            }
        }
    }

    /// Ensures `--mcp-bridge` is registered as a connector for a CLI without per-turn MCP flags (Antigravity / Grok).
    async fn sync_bridge_provider(self: &Arc<Self>, id: ProviderId) {
        if !matches!(id, ProviderId::Antigravity | ProviderId::Grok) {
            return;
        }
        let lock = held(&self.bridge_sync_locks).entry(id).or_default().clone();
        let _guard = lock.lock().await;
        if held(&self.bridge_synced).contains(&id) {
            return;
        }
        let paths = self.ready().await;
        if let Ok(changed) = extensions::sync_umbratic_mcp(id, paths).await {
            held(&self.bridge_synced).insert(id);
            if changed {
                let mut map = held(&self.extensions);
                let kept = map.entry(id).or_default();
                kept.changes += 1;
                kept.listed = None;
            }
        }
    }

    /// Changes the settings the interface names and leaves the others as they are.
    fn set_settings(self: &Arc<Self>, changes: &Value) -> Answer<Settings> {
        let prev = self.settings()?;
        let mut merged = serde_json::to_value(&prev).map_err(|error| error.to_string())?;
        let (Some(kept), Some(changes)) = (merged.as_object_mut(), changes.as_object()) else {
            return Err("The request is missing the settings to change.".to_owned());
        };
        for (name, value) in changes {
            if let Some(kept) = kept.get_mut(name) {
                if name == "browser" {
                    if let (Some(dst), Some(src)) = (kept.as_object_mut(), value.as_object()) {
                        for (k, v) in src {
                            dst.insert(k.clone(), v.clone());
                        }
                        continue;
                    }
                }
                *kept = value.clone();
            }
        }
        let settings: Settings = serde_json::from_value(merged).map_err(|_| "Those settings cannot be kept.".to_owned())?;
        settings.check()?;
        self.store.set_settings(SETTINGS, &settings)?;
        if settings.worktrees != prev.worktrees {
            for ws in self.store.workstreams()? {
                if !held(&self.runs).contains_key(&ws.id) {
                    let _ = self.store.clear_sessions(&ws.id);
                    held(&self.handoffs).remove(&ws.id);
                    held(&self.contexts).remove(&ws.id);
                }
            }
            self.changed();
        } else if settings.max_workers != prev.max_workers {
            // Changing `max_workers` re-seats automatic teams across all workstreams.
            self.changed();
        } else {
            self.emit("settings", &settings);
        }
        if settings.browser.active_for(ProviderId::Claude) {
            let _ = providers::ensure_playwright_mcp_config(&self.data_dir);
        }
        for id in [ProviderId::Antigravity, ProviderId::Grok] {
            let want = settings.browser.active_for(id);
            if want != prev.browser.active_for(id) {
                let engine = self.clone();
                tokio::spawn(async move { engine.sync_browser_provider(id, want).await });
            }
        }
        Ok(settings)
    }

    fn validate_team_choice(team: &TeamChoice) -> Answer<()> {
        if team.resolved_mode() != TeamMode::Direct && (team.workers.is_empty() || team.workers.len() > Settings::MOST_WORKERS) {
            return Err(format!("A team has between 1 and {} workers.", Settings::MOST_WORKERS));
        }
        Ok(())
    }

    /// Resolves an incoming `TeamChoice` against `kept` (either the stored team or an already-queued pending team).
    fn resolve_team_choice(&self, kept: &TeamChoice, mut team: TeamChoice) -> Answer<TeamChoice> {
        let prev_mode = kept.resolved_mode();
        let next_mode = team.resolved_mode();
        let kept_repairable = kept.workers.is_empty() || prev_mode == TeamMode::Direct || (prev_mode == TeamMode::Auto && kept.customized);
        match (prev_mode, next_mode) {
            // Staying automatic: only access and the auto choices change; remembered custom seats stay untouched.
            (TeamMode::Auto, TeamMode::Auto) => {
                team = TeamChoice { access: team.access, mode: Some(TeamMode::Auto), auto: team.auto.or_else(|| kept.auto.clone()), ..kept.clone() };
            }
            // Switching Custom -> Auto: remember the custom seats (including legacy teams that predate `customized`).
            (TeamMode::Custom, TeamMode::Auto) => {
                team = TeamChoice { access: team.access, mode: Some(TeamMode::Auto), auto: Some(team.auto.unwrap_or_default()), customized: true, ..kept.clone() };
            }
            // Switching Direct -> Auto: use provided auto choices or remembered/default automatic configuration.
            (TeamMode::Direct, TeamMode::Auto) => {
                team = TeamChoice {
                    access: team.access,
                    mode: Some(TeamMode::Auto),
                    auto: Some(team.auto.unwrap_or_else(|| kept.auto.clone().unwrap_or_default())),
                    ..kept.clone()
                };
            }
            // Switching Auto -> Custom: restore previously customized seats, or start fresh from the active
            // automatic seats with a single worker on first use.
            (TeamMode::Auto, TeamMode::Custom) => {
                if kept.customized {
                    team = TeamChoice { access: team.access, mode: Some(TeamMode::Custom), auto: None, customized: true, ..kept.clone() };
                } else {
                    let mut seeded = self.seated(kept, 1);
                    seeded.workers.truncate(1);
                    team = TeamChoice { access: team.access, mode: Some(TeamMode::Custom), auto: None, customized: true, ..seeded };
                }
            }
            // Switching Direct -> Custom: restore previously customized seats, or seed 1 worker from auto choices.
            (TeamMode::Direct, TeamMode::Custom) => {
                if kept.customized {
                    team = TeamChoice { access: team.access, mode: Some(TeamMode::Custom), auto: None, customized: true, ..kept.clone() };
                } else {
                    let auto_basis = TeamChoice { mode: Some(TeamMode::Auto), auto: Some(kept.auto.clone().unwrap_or_default()), ..kept.clone() };
                    let mut seeded = self.seated(&auto_basis, 1);
                    seeded.workers.truncate(1);
                    team = TeamChoice { lead: kept.lead.clone(), access: team.access, mode: Some(TeamMode::Custom), auto: None, customized: true, ..seeded };
                }
            }
            // Editing Custom seats directly: keep the person's seats and mark as customized.
            (TeamMode::Custom, TeamMode::Custom) => {
                team.mode = Some(TeamMode::Custom);
                team.auto = None;
                team.customized = true;
            }
            // Switching Custom -> Direct: preserve saved custom seats while allowing lead/access updates.
            (TeamMode::Custom, TeamMode::Direct) => {
                team = TeamChoice { lead: team.lead, access: team.access, mode: Some(TeamMode::Direct), auto: None, customized: true, ..kept.clone() };
            }
            // Switching Auto -> Direct or updating Direct seat/access.
            (TeamMode::Auto | TeamMode::Direct, TeamMode::Direct) => {
                team = TeamChoice { lead: team.lead, access: team.access, mode: Some(TeamMode::Direct), auto: None, ..kept.clone() };
            }
        }
        // Automatic teams and restored legacy rows (including older Custom rows saved with `workers: []`)
        // must never block Access or mode edits; repair an empty worker list automatically outside Direct mode.
        if next_mode != TeamMode::Direct && (team.auto.is_some() || kept_repairable) {
            if team.workers.is_empty() {
                let fallback = self.seated(&team, 1).workers.into_iter().next().unwrap_or_else(|| team.lead.clone());
                team.workers.push(fallback);
            } else if team.workers.len() > Settings::MOST_WORKERS {
                team.workers.truncate(Settings::MOST_WORKERS);
            }
        }
        Self::validate_team_choice(&team)?;
        Ok(team)
    }

    fn commit_team_choice(&self, id: &str, stored: &crate::store::StoredWorkstream, team: &TeamChoice) -> Answer<()> {
        Self::validate_team_choice(team)?;
        let prev_mode = stored.team.resolved_mode();
        let next_mode = team.resolved_mode();
        self.store.set_team(id, team)?;
        if (prev_mode == TeamMode::Direct) != (next_mode == TeamMode::Direct) {
            self.store.clear_sessions(id)?;
            held(&self.handoffs).remove(id);
            held(&self.contexts).remove(id);
        } else if next_mode == TeamMode::Direct {
            // A Direct agent starts blank on another model, also one of the same CLI or one it was on before.
            // The sessions kept are dropped with the first message it gets there (`run`): until then they
            // stay those of the model it left, and put back on that one it goes on in them. Another effort
            // alone is no other model.
            let prev_model = self.seat_model(&stored.team.lead);
            let model = |(provider, model): (ProviderId, String)| format!("{}:{model}", provider.as_str());
            let now = model(self.seat_model(&team.lead));
            let left = stored.left_model.clone().unwrap_or_else(|| model(prev_model));
            self.store.set_left_model(id, (left != now).then_some(left.as_str()))?;
        }
        Ok(())
    }

    fn apply_pending_team(&self, id: &str, pending: TeamChoice) -> bool {
        let result = self.store.workstream(id).and_then(|stored| self.commit_team_choice(id, &stored, &pending));
        if let Err(error) = result {
            eprintln!("Umbratic: could not apply pending team for {id}: {error}");
            false
        } else {
            true
        }
    }

    /// Tells every window what there is now.
    fn changed(&self) {
        if let Ok(snapshot) = self.snapshot() {
            self.emit("snapshot", &snapshot);
        }
    }

    /// Pushes a lightweight single-workstream update instead of broadcasting the entire snapshot.
    fn changed_workstream(&self, id: &str) {
        if let Ok(workstream) = self.single_workstream(id) {
            self.emit("workstream", &workstream);
        }
    }

    /// A team as it works now: `auto.rs` seats an automatic one on the CLIs that are signed in.
    fn seated(&self, team: &TeamChoice, most: usize) -> TeamChoice {
        auto::seated(team, &connected(&held(&self.providers)), most)
    }

    /// The CLI and model a seat is on. A seat left on its CLI's default model is on the first one the CLI lists, as
    /// the interface shows it.
    fn seat_model(&self, seat: &crate::model::Seat) -> (ProviderId, String) {
        let model = if seat.model.is_empty() || seat.model == DEFAULT {
            let providers = held(&self.providers);
            let first = providers.iter().find(|provider| provider.id == seat.provider).and_then(|provider| provider.models.first());
            first.map_or_else(|| seat.model.clone(), |model| model.id.clone())
        } else {
            seat.model.clone()
        };
        (seat.provider, model)
    }

    /// Answers one request from the interface. `packages/app/src/protocol.ts` lists them.
    pub async fn call(self: &Arc<Self>, method: &str, params: &Value) -> Answer {
        // Pure local reads do not touch CLI paths or provider status, so answer them without waiting on CLI detection.
        match method {
            "browse" => return answer(browse(params["path"].as_str(), params["files"].as_bool() == Some(true))?),
            "files.read" => {
                let folder = self.store.folder(&given::<String>(params, "folderId")?)?;
                let path: String = given(params, "path")?;
                if let Some(ws_id) = params.get("workstreamId").and_then(Value::as_str) {
                    if worktrees::team_dir(&self.data_dir, ws_id).is_dir()
                        && self.settings().map(|settings| settings.worktrees).unwrap_or(true)
                        && self
                            .store
                            .snapshot_data(SETTINGS, CURRENT)
                            .ok()
                            .and_then(|snap| snap.workstreams.iter().find(|ws| ws.id == ws_id).map(|ws| ws.folder_id == folder.id && ws.team.resolved_mode() != TeamMode::Direct))
                            .unwrap_or_else(|| {
                                self.store.workstream(ws_id).is_ok_and(|ws| ws.folder_id == folder.id && ws.team.resolved_mode() != TeamMode::Direct)
                            })
                    {
                        let paths = self.ready().await;
                        if let Some(team_cwd) = worktrees::existing_team_cwd(paths, &self.data_dir, Path::new(&folder.path), ws_id).await {
                            if let Ok(view) = read_file(&team_cwd, &path) {
                                return answer(view);
                            }
                        }
                    }
                }
                return answer(read_file(Path::new(&folder.path), &path)?);
            }
            "skills.read" => {
                let path: String = given(params, "path")?;
                let allowed: Vec<String> = held(&self.extensions)
                    .values()
                    .filter_map(|kept| kept.listed.as_ref())
                    .flat_map(|listed| listed.shown.skills.iter().filter_map(|skill| skill.path.clone()))
                    .collect();
                let body = tokio::task::spawn_blocking(move || extensions::read_skill(&path, &allowed))
                    .await
                    .map_err(|_| "Skill reader stopped unexpectedly.".to_owned())??;
                return answer(body);
            }
            "steps" => {
                let limit = params["limit"].as_u64().map(|n| n as usize);
                let before_id = params["beforeId"].as_i64();
                return answer(self.store.steps_page(
                    &given::<String>(params, "workstreamId")?,
                    &given::<String>(params, "runId")?,
                    &given::<String>(params, "handle")?,
                    limit,
                    before_id,
                )?);
            }
            "steps.watch" => return Ok(Value::Null),
            "workstreams.open" => {
                let id: String = given(params, "id")?;
                let include_last = params["includeLast"].as_bool() != Some(false);
                let set_current = params["setCurrent"].as_bool() != Some(false);
                let opened = self.store.open_workstream(&id, CURRENT, include_last, set_current)?;
                if opened.unread_cleared && self.paths.initialized() {
                    self.changed_workstream(&id);
                }
                let activity: Vec<Activity> = held(&self.activity).iter().filter(|doing| doing.workstream_id == id).cloned().collect();
                return Ok(json!({"messages": opened.messages, "activity": activity, "last": opened.last}));
            }
            "workstreams.setDraft" => {
                let id: String = given(params, "id")?;
                let body: String = given(params, "body")?;
                let body = if body.len() > 262_144 { body.chars().take(65_536).collect::<String>() } else { body };
                self.store.set_draft(&id, &body)?;
                return Ok(Value::Null);
            }
            _ => {}
        }
        let paths = self.ready().await;
        match method {
            "snapshot" => answer(self.snapshot()?),
            "providers.refresh" => {
                // A CLI that is not found may be in a place a terminal has just added to the PATH.
                if held(&self.providers).iter().any(|provider| !provider.installed) {
                    paths.look_again().await;
                }
                self.look_for_providers(paths).await;
                if params["updates"].as_bool() == Some(true) {
                    self.look_for_updates(paths).await;
                }
                let snap = self.snapshot()?;
                self.emit("snapshot", &snap);
                answer(snap)
            }
            "providers.install" => self.tend(given(params, "provider")?, Busy::Installing).map(|()| Value::Null),
            "providers.update" => self.tend(given(params, "provider")?, Busy::Updating).map(|()| Value::Null),
            "providers.signIn" => self.sign_in(given(params, "provider")?).map(|()| Value::Null),
            "providers.signOut" => self.tend(given(params, "provider")?, Busy::SigningOut).map(|()| Value::Null),
            "providers.submitCode" => self.submit_code(given(params, "provider")?, &given::<String>(params, "code")?).map(|()| Value::Null),
            "providers.limits" => {
                self.ask_limits(given(params, "provider")?);
                Ok(Value::Null)
            }
            "providers.extensions" => {
                let provider: ProviderId = given(params, "provider")?;
                let refresh = params["refresh"].as_bool() == Some(true);
                let shown = if refresh { self.extensions_refresh(provider, paths).await? } else { self.extensions_cached(provider, paths).await? };
                answer(shown)
            }
            "providers.extend" => {
                let provider = given(params, "provider")?;
                let name: String = given(params, "name")?;
                let changed = extensions::change(provider, paths, given(params, "kind")?, given(params, "action")?, &name, params["target"].as_str()).await;
                held(&self.extensions).entry(provider).or_default().changes += 1;
                changed?;
                answer(self.list(provider, paths, true).await?)
            }
            "providers.plugins" => {
                let provider: ProviderId = given(params, "provider")?;
                let query: String = given(params, "query")?;
                let most: usize = given(params, "most")?;
                if held(&self.extensions).get(&provider).is_none_or(|kept| kept.listed.is_none()) {
                    self.extensions_cached(provider, paths).await?;
                }
                let kept = held(&self.extensions);
                answer(extensions::search(
                    kept.get(&provider).and_then(|kept| kept.listed.as_ref()).map(|listed| listed.plugins.as_slice()).unwrap_or_default(),
                    &query,
                    most,
                ))
            }
            "providers.cancel" => {
                let provider = given(params, "provider")?;
                let job = held(&self.jobs).end(provider);
                if let Some(job) = job {
                    // What the job started ends with it: its command is stopped as it is dropped.
                    job.abort();
                    let _ = job.await;
                }
                self.found(providers::detect(provider, paths).await);
                Ok(Value::Null)
            }
            "settings.set" => answer(self.set_settings(params)?),
            "folders.add" => {
                let path: String = given(params, "path")?;
                let place = Path::new(&path);
                if !place.is_absolute() || !place.is_dir() {
                    return Err(format!("{path} is not a folder on this computer."));
                }
                let name = match params["name"].as_str().map(str::trim) {
                    Some(name) if !name.is_empty() => name.to_owned(),
                    _ => place.file_name().map(|name| name.to_string_lossy().into_owned()).unwrap_or_else(|| path.clone()),
                };
                let folder = self.store.add_folder(&name, &path)?;
                self.store.add_workstream(&folder.id, "Default", &self.first_team()?)?;
                self.changed();
                answer(folder)
            }
            "folders.rename" => {
                self.store.rename_folder(&given::<String>(params, "id")?, &named(params, "folder")?)?;
                self.changed();
                Ok(Value::Null)
            }
            "folders.remove" => {
                let id: String = given(params, "id")?;
                let folder = self.store.folder(&id).ok();
                let removed: Vec<_> = self.store.workstreams()?.into_iter().filter(|workstream| workstream.folder_id == id).collect();
                for ws in &removed {
                    self.stop(&ws.id, false).await;
                    held(&self.contexts).remove(&ws.id);
                    held(&self.handoffs).remove(&ws.id);
                    held(&self.merge_locks).remove(&ws.id);
                    held(&self.reviewer_locks).remove(&ws.id);
                    held(&self.team_locks).remove(&ws.id);
                }
                if let Some(folder) = folder.as_ref().filter(|_| !removed.is_empty()) {
                    let folder_path = Path::new(&folder.path);
                    let repo_lock = self.repo_lock_for_folder(paths, folder_path).await;
                    let _repo = repo_lock.lock().await;
                    for ws in &removed {
                        worktrees::cleanup_workstream(paths, &self.data_dir, folder_path, &ws.id, ws.branch.as_deref(), ws.base_branch.as_deref()).await;
                    }
                }
                self.store.remove_folder(&id)?;
                self.changed();
                Ok(Value::Null)
            }
            "workstreams.create" => {
                let folder = self.store.folder(&given::<String>(params, "folderId")?)?;
                let team = match self.store.newest_team(&folder.id)? {
                    Some(team) => team,
                    None => self.first_team()?,
                };
                let id = self.store.add_workstream(&folder.id, &named(params, "workstream")?, &team)?;
                let snap = self.snapshot()?;
                self.emit("snapshot", &snap);
                let workstream =
                    snap.workstreams.into_iter().find(|workstream| workstream.id == id).ok_or_else(|| "That workstream no longer exists.".to_owned())?;
                answer(workstream)
            }
            "workstreams.rename" => {
                let id: String = given(params, "id")?;
                self.store.rename_workstream(&id, &named(params, "workstream")?)?;
                self.changed_workstream(&id);
                Ok(Value::Null)
            }
            "workstreams.remove" => {
                let id: String = given(params, "id")?;
                let removed = self.store.workstream(&id).ok();
                let folder = removed.as_ref().and_then(|ws| self.store.folder(&ws.folder_id).ok());
                self.stop(&id, false).await;
                held(&self.contexts).remove(&id);
                held(&self.handoffs).remove(&id);
                held(&self.merge_locks).remove(&id);
                held(&self.reviewer_locks).remove(&id);
                held(&self.team_locks).remove(&id);
                if let (Some(ws), Some(folder)) = (&removed, &folder) {
                    let folder_path = Path::new(&folder.path);
                    let repo_lock = self.repo_lock_for_folder(paths, folder_path).await;
                    let _repo = repo_lock.lock().await;
                    worktrees::cleanup_workstream(paths, &self.data_dir, folder_path, &id, ws.branch.as_deref(), ws.base_branch.as_deref()).await;
                }
                self.store.remove_workstream(&id)?;
                // Always keep at least one workstream in a folder: if the last one was removed, recreate "Default".
                if let Some(removed) = removed {
                    let remaining = self.store.workstreams()?.into_iter().any(|item| item.folder_id == removed.folder_id);
                    if !remaining && self.store.folder(&removed.folder_id).is_ok() {
                        let fallback_id = self.store.add_workstream(&removed.folder_id, "Default", &self.first_team()?)?;
                        let _ = self.store.set_setting(CURRENT, &fallback_id);
                    }
                }
                self.changed();
                Ok(Value::Null)
            }
            "workstreams.setTeam" => {
                let id: String = given(params, "id")?;
                let lock = held(&self.team_locks).entry(id.clone()).or_default().clone();
                let _edit = held(&lock);
                let incoming: TeamChoice = given(params, "team")?;
                let stored = self.store.workstream(&id)?;
                let active_pending = held(&self.runs).get(&id).map(|run| run.pending_team.clone());
                match active_pending {
                    Some(existing) => {
                        let resolved = self.resolve_team_choice(existing.as_ref().unwrap_or(&stored.team), incoming)?;
                        if let Some(run) = held(&self.runs).get_mut(&id) {
                            run.pending_team = Some(resolved);
                        }
                    }
                    None => {
                        let resolved = self.resolve_team_choice(&stored.team, incoming)?;
                        self.commit_team_choice(&id, &stored, &resolved)?;
                    }
                }
                drop(_edit);
                let workstream = self.single_workstream(&id)?;
                self.emit("workstream", &workstream);
                answer(workstream)
            }
            "workstreams.land" => {
                let id: String = given(params, "id")?;
                let action: LandingAction = given(params, "action")?;
                answer(self.land_workstream(&id, action, paths).await?)
            }
            "workstreams.read" => {
                let id: String = given(params, "id")?;
                self.store.mark_read(&id)?;
                self.changed_workstream(&id);
                Ok(Value::Null)
            }
            "workstreams.compact" => answer(self.compact_workstream(&given::<String>(params, "id")?, paths).await?),
            "workstreams.newSession" => answer(self.new_session(&given::<String>(params, "id")?)?),
            "send" => {
                let images: Vec<ImageAttachment> = match params.get("images") {
                    Some(value) if !value.is_null() => serde_json::from_value(value.clone()).map_err(|_| "That `images` value is not the right shape.".to_owned())?,
                    _ => Vec::new(),
                };
                answer(self.send(&given::<String>(params, "workstreamId")?, &given::<String>(params, "body")?, &images)?)
            }
            "images.read" => answer(self.store.read_image(&given::<String>(params, "path")?)?),
            "stop" => {
                self.stop(&given::<String>(params, "workstreamId")?, true).await;
                Ok(Value::Null)
            }
            _ => Err(format!("The engine does not know `{method}`.")),
        }
    }

    // ---- The CLIs

    /// Fetches plugins and skills first while running connector health probes concurrently; if connectors finish
    /// within `CONNECTORS_GRACE`, returns everything together, otherwise returns plugins/skills immediately and
    /// streams connectors into the cache and UI as soon as the probe completes.
    async fn fetch_extensions_fast(self: &Arc<Self>, id: ProviderId, paths: &Paths, refresh: bool, changes: u64) -> Answer<extensions::Listed> {
        let engine_for_conn = self.clone();
        let mut conn_task = tokio::spawn(async move { extensions::list_connectors(id, engine_for_conn.paths()).await });
        let mut listed = extensions::list_plugins_and_skills(id, paths, refresh).await?;
        if let Ok(joined) = tokio::time::timeout(CONNECTORS_GRACE, &mut conn_task).await {
            if let Ok(Ok((connectors, connectors_error))) = joined {
                listed.shown.connectors = connectors;
                listed.shown.connectors_error = connectors_error;
            }
            return Ok(listed);
        }
        // Preserve previously known connectors while the slow MCP health check completes in the background.
        if let Some(prev) = held(&self.extensions).get(&id).and_then(|kept| kept.listed.as_ref()) {
            listed.shown.connectors = prev.shown.connectors.clone();
            listed.shown.connectors_error = prev.shown.connectors_error.clone();
        }
        let engine = self.clone();
        tokio::spawn(async move {
            let Ok(Ok((connectors, connectors_error))) = conn_task.await else { return };
            let updated = {
                let mut map = held(&engine.extensions);
                let Some(kept) = map.get_mut(&id) else { return };
                if kept.changes != changes {
                    return;
                }
                let Some(listed) = kept.listed.as_mut() else { return };
                if listed.shown.connectors == connectors && listed.shown.connectors_error == connectors_error {
                    return;
                }
                listed.shown.connectors = connectors;
                listed.shown.connectors_error = connectors_error;
                listed.shown.clone()
            };
            engine.emit("extensions", &updated);
        });
        Ok(listed)
    }

    /// Returns cached extensions immediately when fresh, coalesces onto an in-flight startup preload,
    /// or lists once while holding `asking = true` so concurrent callers never spawn duplicate CLI scans.
    async fn extensions_cached(self: &Arc<Self>, id: ProviderId, paths: &Paths) -> Answer<Extensions> {
        enum Action {
            Cached(Extensions, bool),
            Wait(Arc<Notify>),
            Fetch(u64),
        }

        loop {
            let action = {
                let mut map = held(&self.extensions);
                let kept = map.entry(id).or_default();
                if let Some(listed) = &kept.listed {
                    let ttl = if listed.shown.plugins_error.is_some() { ERROR_RETRY_EVERY } else { REFRESH_EVERY };
                    let stale = kept.listed_at.is_none_or(|when| when.elapsed() >= ttl);
                    Action::Cached(listed.shown.clone(), stale)
                } else if kept.asking {
                    Action::Wait(kept.done.clone())
                } else {
                    kept.asking = true;
                    Action::Fetch(kept.changes)
                }
            };
            match action {
                Action::Cached(shown, stale) => {
                    if stale {
                        self.renew(id, false);
                    }
                    return Ok(shown);
                }
                Action::Wait(done) => {
                    let notified = done.notified();
                    tokio::pin!(notified);
                    notified.as_mut().enable();
                    let still_waiting = held(&self.extensions).get(&id).is_some_and(|kept| kept.listed.is_none() && kept.asking);
                    if still_waiting {
                        notified.await;
                    }
                }
                Action::Fetch(changes) => {
                    let guard = AskingGuard { extensions: &self.extensions, id, active: true };
                    let lock = held(&self.extension_locks).entry(id).or_default().clone();
                    let _scan = lock.lock().await;
                    let result = self.fetch_extensions_fast(id, paths, false, changes).await;
                    let now = Instant::now();
                    return match result {
                        Ok(listed) => guard.finish(|kept| {
                            let shown = listed.shown.clone();
                            if kept.changes == changes {
                                kept.listed = Some(listed);
                                kept.listed_at = Some(now);
                                Ok(shown)
                            } else if let Some(newer) = &kept.listed {
                                Ok(newer.shown.clone())
                            } else {
                                Ok(shown)
                            }
                        }),
                        Err(error) => {
                            guard.finish(|_| {});
                            Err(error)
                        }
                    };
                }
            }
        }
    }

    /// Refreshes a CLI's extensions (updating marketplaces), throttled by `REFRESH_COOLDOWN` when cached data exists.
    async fn extensions_refresh(&self, id: ProviderId, paths: &Paths) -> Answer<Extensions> {
        let (changes, claim_asking) = {
            let mut map = held(&self.extensions);
            let kept = map.entry(id).or_default();
            if kept.manual_at.is_some_and(|when| when.elapsed() < REFRESH_COOLDOWN) {
                if let Some(listed) = &kept.listed {
                    return Ok(listed.shown.clone());
                }
            }
            kept.manual_at = Some(Instant::now());
            kept.changes += 1;
            let claim = !std::mem::replace(&mut kept.asking, true);
            (kept.changes, claim)
        };
        let guard = claim_asking.then(|| AskingGuard { extensions: &self.extensions, id, active: true });
        let lock = held(&self.extension_locks).entry(id).or_default().clone();
        let _scan = lock.lock().await;
        let result = extensions::list(id, paths, true).await;
        let now = Instant::now();
        match result {
            Ok(listed) => {
                let mut shown = listed.shown.clone();
                let mut emitted = false;
                let update = |kept: &mut Kept| {
                    if listed.shown.plugins_error.is_none() {
                        kept.refreshed = Some(now);
                    }
                    if kept.changes == changes {
                        // Never replace a previously valid plugin catalogue with an empty timeout error.
                        let keep_prev = listed.shown.plugins_error.is_some()
                            && listed.plugins.is_empty()
                            && kept.listed.as_ref().is_some_and(|prev| prev.shown.plugins_error.is_none() && !prev.plugins.is_empty());
                        if keep_prev {
                            if let Some(prev) = kept.listed.as_ref() {
                                shown = prev.shown.clone();
                            }
                        } else {
                            kept.listed = Some(listed);
                            kept.listed_at = Some(now);
                            emitted = true;
                        }
                    }
                };
                if let Some(guard) = guard {
                    guard.finish(update);
                } else {
                    let mut map = held(&self.extensions);
                    let kept = map.entry(id).or_default();
                    update(kept);
                    if emitted {
                        kept.done.notify_waiters();
                    }
                }
                if emitted {
                    self.emit("extensions", &shown);
                }
                Ok(shown)
            }
            Err(error) => {
                if let Some(guard) = guard {
                    guard.finish(|_| {});
                }
                Err(error)
            }
        }
    }

    /// Asks a CLI now for its plugins, connectors and skills as it has them, and answers with what is kept of it
    /// then: what it lists after a change, and otherwise, for a page that nothing was listed for yet, what was
    /// listed behind it meanwhile, if anything was.
    async fn list(&self, id: ProviderId, paths: &Paths, changed: bool) -> Answer<Extensions> {
        let lock = held(&self.extension_locks).entry(id).or_default().clone();
        let _scan = lock.lock().await;
        let listed = extensions::list(id, paths, false).await?;
        let now = Instant::now();
        let mut kept = held(&self.extensions);
        let kept = kept.entry(id).or_default();
        if changed || kept.listed.is_none() {
            kept.listed = Some(listed);
            kept.listed_at = Some(now);
        }
        Ok(kept.listed.as_ref().expect("just inserted").shown.clone())
    }

    /// Spawns a single background refresh for `id` when serving a stale cache entry.
    fn renew(self: &Arc<Self>, id: ProviderId, refresh: bool) {
        let engine = self.clone();
        tokio::spawn(async move {
            engine.renew_one(id, refresh).await;
        });
    }

    /// Asks one CLI behind the windows sequentially, one asking at a time, and emits an `extensions` event.
    /// With `refresh`, the CLI first brings its marketplaces up to date when it last did at least `REFRESH_EVERY`
    /// ago. What it lists is dropped when a change was made meanwhile: that change was listed after it.
    async fn renew_one(self: &Arc<Self>, id: ProviderId, refresh: bool) {
        if !held(&self.providers).iter().any(|known| known.id == id && known.installed) {
            return;
        }
        let (refresh, changes) = {
            let mut kept = held(&self.extensions);
            let kept = kept.entry(id).or_default();
            let had_error = kept.listed.as_ref().is_some_and(|listed| listed.shown.plugins_error.is_some());
            let ttl = if had_error { ERROR_RETRY_EVERY } else { REFRESH_EVERY };
            if !refresh && kept.listed.is_some() && kept.listed_at.is_some_and(|when| when.elapsed() < ttl) {
                return;
            }
            if refresh && !had_error && kept.refreshed.is_some_and(|when| when.elapsed() < REFRESH_EVERY) {
                return;
            }
            if std::mem::replace(&mut kept.asking, true) {
                return;
            }
            (refresh && kept.refreshed.is_none_or(|when| when.elapsed() >= REFRESH_EVERY), kept.changes)
        };
        let guard = AskingGuard { extensions: &self.extensions, id, active: true };
        let lock = held(&self.extension_locks).entry(id).or_default().clone();
        let _scan = lock.lock().await;
        let listed = if refresh {
            extensions::list(id, self.paths(), true).await
        } else {
            self.fetch_extensions_fast(id, self.paths(), false, changes).await
        };
        let now = Instant::now();
        guard.finish(|kept| {
            let Ok(listed) = listed else { return };
            if refresh && listed.shown.plugins_error.is_none() {
                kept.refreshed = Some(now);
            }
            if kept.changes == changes {
                let keep_prev = listed.shown.plugins_error.is_some()
                    && listed.plugins.is_empty()
                    && kept.listed.as_ref().is_some_and(|prev| prev.shown.plugins_error.is_none() && !prev.plugins.is_empty());
                if !keep_prev {
                    self.emit("extensions", &listed.shown);
                    kept.listed = Some(listed);
                    kept.listed_at = Some(now);
                }
            }
        });
    }

    /// The team a folder's first workstream starts with.
    fn first_team(&self) -> Answer<TeamChoice> {
        let access = self.settings()?.access;
        Ok(auto::first(&connected(&held(&self.providers)), access))
    }

    /// Records any currently signed-in CLIs in SQLite (at most once per CLI) and stamps `was_connected` on each provider.
    fn sync_connected_history(&self, providers: &mut [Provider]) {
        let to_save = {
            let mut set = held(&self.connected_providers);
            let mut added = false;
            for provider in providers.iter_mut() {
                if provider.signed_in && set.insert(provider.id) {
                    added = true;
                }
                provider.was_connected = provider.signed_in || set.contains(&provider.id);
            }
            if added {
                let mut list: Vec<ProviderId> = set.iter().copied().collect();
                list.sort_by_key(|id| id.as_str());
                serde_json::to_string(&list).ok()
            } else {
                None
            }
        };
        if let Some(serialized) = to_save {
            let _ = self.store.set_setting(CONNECTED_PROVIDERS, &serialized);
        }
    }

    async fn look_for_providers(&self, paths: &Paths) {
        let changes = held(&self.jobs).changes.clone();
        let found = join_all(ProviderId::ALL.map(|id| providers::detect(id, paths))).await;
        let jobs = held(&self.jobs);
        let newest = held(&self.newest);
        let mut known = held(&self.providers);
        let mut next: Vec<Provider> = found
            .into_iter()
            .map(|mut found| {
                if let Some(before) = known.iter().find(|before| before.id == found.id) {
                    // A job at work on the CLI, or one that started or ended while it was looked at, shows what it found.
                    if jobs.busy(found.id) || jobs.changes.get(&found.id) != changes.get(&found.id) {
                        return before.clone();
                    }
                    // What went wrong stays said while nothing it was about has changed.
                    if (before.installed, before.signed_in, &before.version) == (found.installed, found.signed_in, &found.version) {
                        found.error = before.error.clone();
                    }
                    if found.signed_in {
                        found.limits = before.limits.clone();
                        found.account = before.account.clone();
                    }
                }
                found.newer = newer(&found, &newest);
                found
            })
            .collect();
        self.sync_connected_history(&mut next);
        *known = next;
    }

    /// Asks each installed CLI's maker for its newest version, and shows which CLIs are behind.
    async fn look_for_updates(&self, paths: &Paths) {
        let installed: Vec<ProviderId> = held(&self.providers).iter().filter(|provider| provider.installed).map(|provider| provider.id).collect();
        let said = join_all(installed.iter().map(|id| providers::newest(*id, paths))).await;
        {
            let mut newest = held(&self.newest);
            newest.extend(installed.into_iter().zip(said).filter_map(|(id, version)| Some((id, version?))));
            for known in held(&self.providers).iter_mut() {
                known.newer = newer(known, &newest);
            }
        }
        self.changed();
    }

    /// Replaces what is known of one CLI and tells the windows.
    fn found(&self, mut provider: Provider) {
        provider.newer = newer(&provider, &held(&self.newest));
        self.sync_connected_history(std::slice::from_mut(&mut provider));
        self.provider(provider.id, |known| {
            if provider.signed_in {
                provider.limits = std::mem::take(&mut known.limits);
                provider.account = known.account.take();
            }
            *known = provider;
        });
    }

    /// Keeps what a CLI said of its limits, shortest window first, and shows it. An answer to the asking is `whole`;
    /// a turn says only the windows that moved, which join the ones known. A CLI that is signed out by now has none.
    fn limits(&self, id: ProviderId, mut limits: Vec<Limit>, whole: bool) {
        let Some(known) = held(&self.providers).iter().find(|known| known.id == id && known.signed_in).map(|known| known.limits.clone()) else { return };
        if !whole {
            limits.extend(
                known
                    .iter()
                    .filter(|kept| limits.iter().all(|said| (said.minutes, said.label.as_deref()) != (kept.minutes, kept.label.as_deref())))
                    .cloned()
                    .collect::<Vec<_>>(),
            );
        }
        limits.sort_by(|a, b| (a.label.is_some(), a.minutes, a.label.as_deref()).cmp(&(b.label.is_some(), b.minutes, b.label.as_deref())));
        if known != limits {
            self.provider(id, |known| known.limits = limits);
        }
    }

    /// Asks a CLI for its account and its limits, at most once a minute: an asking that comes sooner waits for the
    /// minute to pass, so what shows is never older than that after a turn.
    fn ask_limits(self: &Arc<Self>, id: ProviderId) {
        if !providers::tells_limits(id) || !held(&self.providers).iter().any(|known| known.id == id && known.signed_in) {
            return;
        }
        let wait = {
            let mut asked = held(&self.asked);
            let (last, waiting) = asked.entry(id).or_default();
            if std::mem::replace(waiting, true) {
                return;
            }
            last.map_or(Duration::ZERO, |last| ASK_LIMITS.saturating_sub(last.elapsed()))
        };
        let engine = self.clone();
        tokio::spawn(async move {
            tokio::time::sleep(wait).await;
            held(&engine.asked).insert(id, (Some(Instant::now()), false));
            let (account, limits) = providers::account(id, engine.paths()).await;
            let mut changed = false;
            {
                let mut providers = held(&engine.providers);
                if let Some(known) = providers.iter_mut().find(|known| known.id == id && known.signed_in) {
                    if let Some(mut next_limits) = limits {
                        next_limits.sort_by(|a, b| (a.label.is_some(), a.minutes, a.label.as_deref()).cmp(&(b.label.is_some(), b.minutes, b.label.as_deref())));
                        if known.limits != next_limits {
                            known.limits = next_limits;
                            changed = true;
                        }
                    }
                    // A CLI that could not say this time is still signed in as it last said.
                    if account.is_some() && known.account != account {
                        known.account = account;
                        changed = true;
                    }
                }
            }
            if changed {
                engine.changed();
            }
        });
    }

    fn provider(&self, id: ProviderId, change: impl FnOnce(&mut Provider)) {
        if let Some(known) = held(&self.providers).iter_mut().find(|known| known.id == id) {
            change(known);
        }
        self.changed();
    }

    /// Installs a CLI, brings it up to date or signs it out, then looks at it again. How it went shows on the CLI
    /// itself.
    fn tend(self: &Arc<Self>, id: ProviderId, busy: Busy) -> Answer<()> {
        let mut jobs = held(&self.jobs);
        if jobs.busy(id) {
            return Err(STILL_BUSY.to_owned());
        }
        self.provider(id, |known| {
            (known.busy, known.link, known.needs_code, known.sign_in_code, known.error) = (Some(busy), None, false, None, None);
        });
        let engine = self.clone();
        let job = tokio::spawn(async move {
            let paths = engine.paths();
            let done = match busy {
                Busy::Installing => providers::install(id, paths).await,
                Busy::SigningOut => providers::sign_out(id, paths).await,
                _ => providers::update(id, paths).await,
            };
            // An installer may have put the CLI in a place it has just added to the person's PATH.
            paths.look_again().await;
            let mut found = providers::detect(id, paths).await;
            found.error = match done {
                Err(why) => Some(why),
                Ok(()) if !found.installed => Some(format!("The installer ended, but `{}` is still not on this computer.", found.cli)),
                Ok(()) if busy == Busy::SigningOut && found.signed_in => Some(format!("{} says it is still signed in.", found.name)),
                Ok(()) => None,
            };
            // Whoever signs in next is asked for at once, not when a minute has passed.
            if busy == Busy::SigningOut {
                held(&engine.asked).remove(&id);
            }
            held(&engine.jobs).end(id);
            engine.found(found);
        });
        jobs.start(id, job);
        Ok(())
    }

    /// Starts the CLI's own sign-in, which opens the browser, and waits for it to take.
    fn sign_in(self: &Arc<Self>, id: ProviderId) -> Answer<()> {
        // Held until the job is in the list, so the job cannot end before it is there.
        let mut jobs = held(&self.jobs);
        if jobs.busy(id) {
            return Err(STILL_BUSY.to_owned());
        }
        let known = held(&self.providers).iter().find(|known| known.id == id).cloned().ok_or("Umbratic does not know that CLI.")?;
        let (Some(arguments), Some(program)) = (providers::sign_in_arguments(id), self.paths().find(&known.cli)) else {
            return Err(format!("Run `{}` in a terminal to sign in to {}.", known.sign_in, known.name));
        };
        let was_signed_in = known.signed_in;
        let mut child = self.paths().spawn(&program, arguments).map_err(|error| format!("{} could not be started: {error}.", known.name))?;
        let mut stdin = child.stdin.take();
        let (code_tx, mut code_rx) = mpsc::unbounded_channel::<String>();
        self.provider(id, |known| {
            (known.busy, known.link, known.needs_code, known.sign_in_code, known.error) = (Some(Busy::SigningIn), None, false, None, None);
        });
        let engine = self.clone();
        let sign_in = tokio::spawn(async move {
            let (found, mut signals) = mpsc::unbounded_channel();
            watch_sign_in(child.stdout.take(), found.clone());
            watch_sign_in(child.stderr.take(), found);
            let started = Instant::now();
            let mut signals_open = true;
            let mut codes_open = true;
            // Device-code / interactive flows and Grok Build must run until the login process itself exits after browser
            // confirmation; polling `signed_in` early would mistake stale credentials on disk for completion and kill
            // the sign-in process before the person finishes confirming the code.
            let allow_early_poll = id != ProviderId::Grok && !was_signed_in;
            let mut saw_code = false;
            let mut child_status: Option<std::process::ExitStatus> = None;
            loop {
                tokio::select! {
                    exited = child.wait() => {
                        child_status = exited.ok();
                        break;
                    }
                    signal = signals.recv(), if signals_open => match signal {
                        Some(SignInSignal::Link(link)) => engine.provider(id, |known| known.link = Some(link)),
                        Some(SignInSignal::DeviceCode(code)) => {
                            saw_code = true;
                            engine.provider(id, |known| {
                                known.sign_in_code = Some(code);
                                known.needs_code = false;
                            });
                        }
                        Some(SignInSignal::NeedsCode) => {
                            saw_code = true;
                            engine.provider(id, |known| {
                                if known.sign_in_code.is_none() {
                                    known.needs_code = true;
                                }
                            });
                        }
                        None => signals_open = false,
                    },
                    code = code_rx.recv(), if codes_open => match code {
                        Some(code) => {
                            if let Some(input) = stdin.as_mut() {
                                let _ = input.write_all(format!("{code}\n").as_bytes()).await;
                                let _ = input.flush().await;
                            }
                        }
                        None => codes_open = false,
                    },
                    _ = tokio::time::sleep(Duration::from_secs(3)) => {
                        if started.elapsed() > Duration::from_secs(600) {
                            break;
                        }
                        if allow_early_poll && !saw_code && providers::signed_in(id, engine.paths()).await {
                            break;
                        }
                    }
                }
            }
            drop(stdin);
            drop(child);
            let mut found = providers::detect(id, engine.paths()).await;
            let failed_exit = child_status.is_some_and(|status| !status.success());
            if failed_exit && (!was_signed_in || id == ProviderId::Grok || saw_code) {
                if id == ProviderId::Grok && !was_signed_in {
                    found.signed_in = false;
                }
                found.error = Some(format!("The sign-in did not finish. Try again, or run `{}` in a terminal.", found.sign_in));
            } else if !found.signed_in {
                found.error = Some(format!("The sign-in did not finish. Try again, or run `{}` in a terminal.", found.sign_in));
            }
            held(&engine.jobs).end(id);
            engine.found(found);
            engine.ask_limits(id);
        });
        jobs.sign_in_inputs.insert(id, code_tx);
        jobs.start(id, sign_in);
        Ok(())
    }

    /// Forwards an authentication code copied from the browser to a sign-in command's stdin without logging or storing it.
    fn submit_code(&self, id: ProviderId, code: &str) -> Answer<()> {
        let code = code.trim();
        if code.is_empty() {
            return Err("Paste the code from your browser.".to_owned());
        }
        let sender = held(&self.jobs).sign_in_inputs.get(&id).cloned().ok_or_else(|| "That sign-in is no longer waiting for a code.".to_owned())?;
        sender.send(code.to_owned()).map_err(|_| "That sign-in is no longer waiting for a code.".to_owned())
    }

    // ---- A run

    /// The person writes in a workstream.
    fn send(self: &Arc<Self>, workstream_id: &str, body: &str, attachments: &[ImageAttachment]) -> Answer<Message> {
        let body = body.trim();
        if body.is_empty() && attachments.is_empty() {
            return Err("There is nothing to send.".to_owned());
        }
        let stored = self.store.workstream(workstream_id)?;
        let folder = self.store.folder(&stored.folder_id)?;
        let settings = self.settings()?;
        let images = self.store.save_images(workstream_id, attachments)?;

        let mut runs = held(&self.runs);
        let message = match runs.get_mut(workstream_id) {
            // The team is at work. What opens with the handle of a subagent at work is for that subagent's next turn.
            // Anything else is the lead's: its CLI reads it as its turn runs if it can, a lead waiting on teammates
            // is woken by it, and otherwise it is what the lead reads next. With messages queued it is always next.
            Some(run) => {
                let mut draft = written(workstream_id, &run.id, body, images.clone());
                let subagent = team::addressed(body).filter(|handle| run.asked.contains_key(handle));
                if let Some(handle) = &subagent {
                    draft.to = vec![handle.clone()];
                }
                let message = self.store.post(draft)?;
                match subagent.and_then(|handle| run.asked.get_mut(&handle)) {
                    Some(inbox) => inbox.push((body.to_owned(), images)),
                    None => {
                        let queued = settings.queue_messages;
                        // A Direct agent reads `/context` with the chat's summary, which only its next turn brings.
                        let summarized = stored.team.resolved_mode() == TeamMode::Direct && handoff::after_context_command(body).is_some();
                        let read = !queued
                            && !summarized
                            && run.live.as_ref().is_some_and(|live| live.write(&team::followup_prompt(&[body.to_owned()]), body, &images));
                        if !read {
                            run.waiting.push((body.to_owned(), images));
                            if !queued {
                                run.steer.notify_one();
                            }
                        }
                    }
                }
                message
            }
            None => {
                let run_id = random_id(8);
                let message = self.store.post(written(workstream_id, &run_id, body, images.clone()))?;
                let context = self.context(stored, PathBuf::from(folder.path), &settings, run_id.clone(), message.seq);
                let steer = Arc::new(Notify::new());
                let cancel = Arc::new(Notify::new());
                let task = tokio::spawn(self.clone().run(context, body.to_owned(), images, steer.clone(), cancel.clone()));
                runs.insert(
                    workstream_id.to_owned(),
                    Run { id: run_id, task, waiting: Vec::new(), live: None, steered: Vec::new(), asked: HashMap::new(), steer, cancel, pending_team: None },
                );
                message
            }
        };
        drop(runs);
        self.emit("message", &message);
        self.changed();
        Ok(message)
    }

    /// What a run knows from its start: the team as it is now, and the settings it works by.
    fn context(&self, stored: crate::store::StoredWorkstream, folder_path: PathBuf, settings: &Settings, run_id: String, user_msg_seq: i64) -> Arc<Context> {
        let team = agents(&self.seated(&stored.team, settings.max_workers), providers::agent_name);
        Arc::new(Context {
            workstream_id: stored.id,
            run_id,
            team_cwd: folder_path.clone(),
            folder: folder_path,
            worktree: None,
            team,
            team_mode: stored.team.resolved_mode(),
            access: stored.team.access,
            browser: settings.browser.clone(),
            review_rounds: settings.review_rounds,
            review_cadence: settings.review_cadence,
            landing_mode: settings.landing_mode,
            copy_ignored: settings.copy_ignored.clone(),
            // A Direct agent works in the folder itself, and does there what git it is asked for.
            want_worktrees: settings.worktrees && stored.team.resolved_mode() != TeamMode::Direct,
            auto_new_topic: settings.auto_new_topic,
            auto_new_topic_direct: settings.auto_new_topic_direct,
            bring_chat_on_switch: settings.bring_chat_on_switch,
            was_waiting_question: stored.waiting == Some(Waiting::Question),
            session_boundary_seq: stored.session_boundary_seq,
            user_msg_seq,
            workstream_name: stored.name,
            stored_branch: stored.branch,
            stored_base_branch: stored.base_branch,
            stored_base_commit: stored.base_commit,
            person: team::user_handle(&settings.user_name),
            bridge: None,
        })
    }

    /// Goes on with what the person wrote meanwhile as the team they chose while the last one worked. It is the
    /// same run, with its seats, mode and access read anew. `land` puts up what the team before changed, as a run
    /// that ended there would.
    fn restart(
        self: Arc<Self>,
        before: Arc<Context>,
        waiting: Vec<(String, Vec<MessageImage>)>,
        land: bool,
        steer: Arc<Notify>,
        cancel: Arc<Notify>,
    ) -> Pin<Box<dyn Future<Output = ()> + Send>> {
        Box::pin(async move {
            let workstream_id = &before.workstream_id;
            held(&self.bridge_grants).retain(|_, grant| &grant.context.workstream_id != workstream_id);
            if let (true, Some(wt)) = (land, &before.worktree) {
                self.finalize_run_landing(&before, wt).await;
            }
            let context = (|| -> Answer<Arc<Context>> {
                let stored = self.store.workstream(workstream_id)?;
                let folder = self.store.folder(&stored.folder_id)?;
                let settings = self.settings()?;
                // This part of the run starts at the first message of those it has not answered.
                let written = self.store.messages(workstream_id)?.into_iter().rev().filter(|message| message.from == USER).nth(waiting.len().saturating_sub(1));
                let user_msg_seq = written.map_or(before.user_msg_seq, |message| message.seq);
                Ok(self.context(stored, PathBuf::from(folder.path), &settings, before.run_id.clone(), user_msg_seq))
            })();
            match context {
                Ok(context) => {
                    self.changed();
                    let (bodies, images) = split_waiting(waiting);
                    self.clone().run(context, bodies.join("\n\n"), images, steer, cancel).await;
                }
                Err(error) => {
                    self.say_with_snapshot(&before, LEAD, &[USER], MessageKind::Error, true, &error, None, false);
                    let _ = self.finish(workstream_id);
                    self.changed();
                }
            }
        })
    }

    /// Stops a workstream's team. `say` leaves a line in the chat where the work was cut off.
    async fn stop(&self, workstream_id: &str, say: bool) {
        let (mut run, lead_author) = {
            let edit_lock = held(&self.team_locks).entry(workstream_id.to_owned()).or_default().clone();
            let _edit = held(&edit_lock);
            let Some(mut run) = held(&self.runs).remove(workstream_id) else { return };
            let lead_author = if say {
                self.store
                    .workstream(workstream_id)
                    .ok()
                    .map(|stored| Author::from(&agents(&self.seated(&stored.team, 1), providers::agent_name).remove(0)))
            } else {
                None
            };
            if let Some(pending) = run.pending_team.take() {
                self.apply_pending_team(workstream_id, pending);
            }
            (run, lead_author)
        };
        run.cancel.notify_waiters();
        held(&self.bridge_grants).retain(|_, grant| grant.context.workstream_id != workstream_id);
        run.task.abort();
        // Its turns end as it is dropped: each CLI is stopped and its agent shown as idle. Bound the wait so Stop
        // can never hang the interface even if a subprocess takes a moment to unwind.
        let _ = tokio::time::timeout(Duration::from_secs(3), &mut run.task).await;
        let cleared: Vec<Activity> = {
            let mut activity = held(&self.activity);
            let mut removed = Vec::new();
            activity.retain(|item| {
                if item.workstream_id == workstream_id {
                    removed.push(Activity {
                        workstream_id: item.workstream_id.clone(),
                        handle: item.handle.clone(),
                        working: false,
                        note: String::new(),
                        author: None,
                    });
                    false
                } else {
                    true
                }
            });
            removed
        };
        for idle in cleared {
            self.emit("activity", &idle);
        }
        if let Some(author) = lead_author {
            let draft = Draft {
                workstream_id,
                run_id: &run.id,
                from: LEAD,
                to: vec![USER.to_owned()],
                kind: MessageKind::Error,
                main: true,
                body: team::STOPPED,
                images: Vec::new(),
                verdict: None,
                author: Some(author),
            };
            if let Ok(message) = self.store.post(draft) {
                self.emit("message", &message);
            }
        }
        self.changed();
    }

    /// Takes any messages the person wrote while the team was at work without ending the run. Queued, they stay
    /// where they are until the run has its answer.
    fn take_waiting(&self, workstream_id: &str) -> Vec<(String, Vec<MessageImage>)> {
        if self.queues() {
            return Vec::new();
        }
        held(&self.runs).get_mut(workstream_id).map(|run| std::mem::take(&mut run.waiting)).unwrap_or_default()
    }

    /// What the person wrote that the lead read while its turn ran, as it joins the request the work is checked against.
    fn steered(&self, workstream_id: &str) -> String {
        let read = held(&self.runs).get_mut(workstream_id).map(|run| std::mem::take(&mut run.steered)).unwrap_or_default();
        if read.is_empty() {
            String::new()
        } else {
            format!("\n\nFollow-up:\n{}", read.join("\n\n"))
        }
    }

    /// Whether what the person writes while the team works waits for the run's answer.
    fn queues(&self) -> bool {
        self.settings().is_ok_and(|settings| settings.queue_messages)
    }

    /// Ends a run, unless the person wrote meanwhile: then that is what the lead reads next. A team the person chose
    /// while it worked is the team from here on. `true` says there is such a team and more to read, so the run has to
    /// go on as that team (`restart`).
    fn finish(&self, workstream_id: &str) -> (Vec<(String, Vec<MessageImage>)>, bool) {
        let edit_lock = held(&self.team_locks).entry(workstream_id.to_owned()).or_default().clone();
        let _edit = held(&edit_lock);
        let (waiting, pending, finished) = {
            let mut runs = held(&self.runs);
            let (waiting, pending) =
                runs.get_mut(workstream_id).map(|run| (std::mem::take(&mut run.waiting), run.pending_team.take())).unwrap_or_default();
            let finished = if waiting.is_empty() { runs.remove(workstream_id) } else { None };
            (waiting, pending, finished)
        };
        if waiting.is_empty() {
            held(&self.bridge_grants).retain(|_, grant| grant.context.workstream_id != workstream_id);
            let keep_run = finished.as_ref().map(|run| run.id.as_str());
            let _ = self.store.prune_steps(workstream_id, keep_run, 4_000);
        }
        let changed = pending.is_some_and(|team| self.apply_pending_team(workstream_id, team));
        let restart = changed && !waiting.is_empty();
        (waiting, restart)
    }

    /// What the person wrote to a subagent since it last looked. With nothing there it stops listening: what is
    /// written to it from then on is the lead's to read.
    fn asked(&self, workstream_id: &str, run_id: &str, handle: &str) -> Vec<(String, Vec<MessageImage>)> {
        let mut runs = held(&self.runs);
        let Some(run) = runs.get_mut(workstream_id).filter(|run| run.id == run_id) else { return Vec::new() };
        match run.asked.get_mut(handle) {
            Some(inbox) if !inbox.is_empty() => std::mem::take(inbox),
            _ => {
                run.asked.remove(handle);
                Vec::new()
            }
        }
    }

    fn has_waiting(&self, workstream_id: &str) -> bool {
        held(&self.runs).get(workstream_id).is_some_and(|run| !run.waiting.is_empty())
    }

    async fn finalize_run_landing(&self, context: &Context, wt: &ActiveWorktree) {
        let changed = worktrees::diff_since(self.paths(), &wt.team_dir, &wt.run_base_commit).await.ok().flatten().is_some();
        if !changed {
            return;
        }
        let Ok(summary) =
            worktrees::landing_summary(self.paths(), &wt.repo_root, &wt.branch, &wt.base_branch, &wt.base_commit, &context.run_id).await
        else {
            return;
        };
        let Some(landing) = summary else {
            let _ = self.store.set_workstream_landing(&context.workstream_id, None);
            return;
        };
        let final_landing = match context.landing_mode {
            LandingMode::Ask => landing,
            LandingMode::ApplyLocal | LandingMode::ApplyAndPush => {
                let merge_lock = self.merge_lock(&context.workstream_id);
                let _merge = merge_lock.lock().await;
                let repo_lock = self.repo_lock(&wt.repo_root);
                let _repo = repo_lock.lock().await;
                match worktrees::apply_to_base(
                    self.paths(),
                    &wt.repo_root,
                    &wt.team_dir,
                    &context.workstream_name,
                    &landing.branch,
                    &landing.base_branch,
                    &context.copy_ignored,
                    landing.clone(),
                )
                .await
                {
                    Ok(applied) => {
                        if context.landing_mode == LandingMode::ApplyAndPush
                            && applied.status == LandingStatus::AppliedLocal
                            && applied.remote_label.is_some()
                        {
                            let refspec = format!("refs/heads/{}", applied.base_branch);
                            let base_branch = applied.base_branch.clone();
                            worktrees::push_branch_to_remote(
                                self.paths(),
                                &wt.repo_root,
                                &base_branch,
                                &refspec,
                                &base_branch,
                                false,
                                applied.clone(),
                            )
                            .await
                            .unwrap_or(applied)
                        } else {
                            applied
                        }
                    }
                    Err(error) => Landing { status: LandingStatus::Conflict, error: Some(error), ..landing },
                }
            }
        };
        let _ = self.store.set_workstream_landing(&context.workstream_id, Some(&final_landing));
    }

    async fn land_workstream(self: &Arc<Self>, id: &str, action: LandingAction, paths: &Paths) -> Answer<Workstream> {
        if held(&self.runs).contains_key(id) {
            return Err("Wait for the team to finish before applying changes.".to_owned());
        }
        let stored = self.store.workstream(id)?;
        let folder = self.store.folder(&stored.folder_id)?;
        let settings = self.settings()?;
        let folder_path = PathBuf::from(&folder.path);
        let team_dir = worktrees::team_dir(&self.data_dir, id);
        let repo_root = worktrees::inspect_repo(paths, &folder_path).await?.map(|info| info.root).unwrap_or_else(|| folder_path.clone());

        let resolved = match stored.landing {
            Some(landing) => Some(landing),
            None => match (stored.branch.as_deref(), stored.base_branch.as_deref(), stored.base_commit.as_deref()) {
                (Some(branch), Some(base_branch), Some(base_commit)) => {
                    let now = worktrees::folder_branch(paths, &repo_root).await;
                    worktrees::landing_summary(paths, &repo_root, branch, now.as_deref().unwrap_or(base_branch), base_commit, "").await?
                }
                _ => None,
            },
        };
        let Some(mut landing) = resolved else {
            return Err("There are no changes to apply for this workstream.".to_owned());
        };

        let prep: Answer<Option<(Vec<String>, String)>> = {
            let merge_lock = self.merge_lock(id);
            let _merge = merge_lock.lock().await;
            if held(&self.runs).contains_key(id) {
                return Err("Wait for the team to finish before applying changes.".to_owned());
            }
            let repo_lock = self.repo_lock(&repo_root);
            let _repo = repo_lock.lock().await;

            match action {
                LandingAction::Keep => {
                    landing.status = if landing.status == LandingStatus::PushBlocked {
                        LandingStatus::AppliedLocal
                    } else {
                        LandingStatus::KeptSeparate
                    };
                    landing.error = None;
                    Ok(None)
                }
                LandingAction::Apply => {
                    let branch = landing.branch.clone();
                    let base_branch = landing.base_branch.clone();
                    landing =
                        worktrees::apply_to_base(paths, &repo_root, &team_dir, &stored.name, &branch, &base_branch, &settings.copy_ignored, landing).await?;
                    Ok(None)
                }
                LandingAction::Push => {
                    let base_branch = landing.base_branch.clone();
                    let refspec = format!("refs/heads/{base_branch}");
                    landing = worktrees::push_branch_to_remote(paths, &repo_root, &base_branch, &refspec, &base_branch, false, landing).await?;
                    Ok(None)
                }
                LandingAction::ApplyAndPush => {
                    let branch = landing.branch.clone();
                    let base_branch = landing.base_branch.clone();
                    let applied =
                        worktrees::apply_to_base(paths, &repo_root, &team_dir, &stored.name, &branch, &base_branch, &settings.copy_ignored, landing).await?;
                    if applied.status == LandingStatus::AppliedLocal && applied.remote_label.is_some() {
                        let refspec = format!("refs/heads/{base_branch}");
                        landing = worktrees::push_branch_to_remote(paths, &repo_root, &base_branch, &refspec, &base_branch, false, applied).await?;
                    } else {
                        landing = applied;
                    }
                    Ok(None)
                }
                LandingAction::PushBranch => {
                    if team_dir.is_dir() && paths.git(&team_dir, &["rev-parse", "--is-inside-work-tree"]).await.is_ok_and(|out| out.success) {
                        worktrees::snapshot_seat(paths, &team_dir, None, "umbratic: final edits", &settings.copy_ignored).await?;
                    }
                    let branch = landing.branch.clone();
                    let base_branch = landing.base_branch.clone();
                    let refspec = format!("refs/heads/{branch}:refs/heads/{branch}");
                    landing = worktrees::push_branch_to_remote(paths, &repo_root, &base_branch, &refspec, &branch, true, landing).await?;
                    Ok(None)
                }
                LandingAction::ResolveConflicts => {
                    // A folder that has moved to another branch is asked about again, before anything of the
                    // branch the card named is merged into the team's work.
                    if let Some(asked) = worktrees::moved(paths, &repo_root, &landing).await {
                        landing = asked;
                        Ok(None)
                    } else {
                        match worktrees::prepare_conflict_resolution(paths, &team_dir, &repo_root, &landing.base_branch, &settings.copy_ignored).await? {
                            worktrees::ConflictPrep::Clean => {
                                let branch = landing.branch.clone();
                                let base_branch = landing.base_branch.clone();
                                landing = worktrees::apply_to_base(
                                    paths,
                                    &repo_root,
                                    &team_dir,
                                    &stored.name,
                                    &branch,
                                    &base_branch,
                                    &settings.copy_ignored,
                                    landing,
                                )
                                .await?;
                                Ok(None)
                            }
                            worktrees::ConflictPrep::NeedsTeam { files } => Ok(Some((files, landing.base_branch.clone()))),
                        }
                    }
                }
            }
        };

        if let Some((files, base_branch)) = prep? {
            self.store.set_workstream_landing(id, None)?;
            self.changed_workstream(id);
            let list = files.join(", ");
            let prompt = format!(
                "Applying our changes to `{base_branch}` hit merge conflicts in: {list}.\n\n\
                 `{base_branch}` has already been merged into this workspace with conflict markers in place. \
                 Resolve every conflict cleanly in your workspace, verify tests or checks pass, and do not switch branches."
            );
            let _ = self.send(id, &prompt, &[])?;
            return self.single_workstream(id);
        }

        // The branch of the folder the changes are for is kept with them: it may be another than the last run's.
        if stored.base_branch.as_deref() != Some(landing.base_branch.as_str()) {
            self.store.set_workstream_git(id, &landing.branch, &landing.base_branch, stored.base_commit.as_deref().unwrap_or_default())?;
        }
        self.store.set_workstream_landing(id, Some(&landing))?;
        let workstream = self.single_workstream(id)?;
        self.emit("workstream", &workstream);
        Ok(workstream)
    }

    /// Snapshots uncommitted changes made directly by `@lead` in `team/` under `merge_lock` -> `turns[(ws_id, lead)]`.
    async fn snapshot_team(&self, context: &Context) -> Answer<()> {
        let Some(wt) = &context.worktree else {
            return Ok(());
        };
        let merge_lock = self.merge_lock(&context.workstream_id);
        let _merge = merge_lock.lock().await;
        let lead_turn = held(&self.turns).entry((context.workstream_id.clone(), LEAD.to_owned())).or_default().clone();
        let _lead = lead_turn.lock().await;
        worktrees::snapshot_seat(self.paths(), &wt.team_dir, None, "umbratic: lead edits", &context.copy_ignored)
            .await
            .map(|_| ())
    }

    /// Decides whether the upcoming run starts fresh on a topic reset or carries bounded cross-provider context. A team
    /// whose lead changed CLI carries it on its own. A Direct agent carries it only when `asked` with `/context`, or
    /// into a session it starts with `bring_chat_on_switch` on.
    async fn prepare_run_session(&self, context: &Context, prompt: &str, has_images: bool, asked: bool) -> Option<(String, bool)> {
        let prev_seq = context.user_msg_seq.saturating_sub(1);
        let boundary = context.session_boundary_seq;
        let prior_messages = self.store.main_messages_between(&context.workstream_id, boundary, prev_seq, 24).unwrap_or_default();
        if prior_messages.is_empty() {
            return None;
        }
        let lead = &context.team[0];
        let current_session = self.store.session_info(&context.workstream_id, LEAD, lead.provider).ok().flatten();
        let last_lead_msg = prior_messages.iter().rev().find(|msg| msg.from == LEAD);
        let prev_provider = last_lead_msg.and_then(|msg| msg.author.as_ref().map(|author| author.provider));
        let has_compaction_handoff = held(&self.handoffs).contains_key(&context.workstream_id);
        let direct = context.team_mode == TeamMode::Direct;
        let starts_session = current_session.is_none() && !has_compaction_handoff;
        let switched_provider = !direct && (prev_provider.is_some_and(|p| p != lead.provider) || starts_session);
        let auto_topic_enabled = if direct { context.auto_new_topic_direct } else { context.auto_new_topic };
        let should_check_topic = !context.was_waiting_question && !asked && (auto_topic_enabled || switched_provider);
        if should_check_topic {
            let changed_files = if let Some(wt) = &context.worktree {
                worktrees::branch_changed_files(self.paths(), &wt.repo_root, &wt.branch, &wt.base_branch, &wt.base_commit).await
            } else {
                Vec::new()
            };
            if handoff::check_topic_continuity(prompt, has_images, &prior_messages, &changed_files) == TopicDecision::NewTopic {
                if auto_topic_enabled {
                    let _ = self.store.clear_sessions(&context.workstream_id);
                    held(&self.handoffs).remove(&context.workstream_id);
                } else {
                    let _ = self.store.set_session(&context.workstream_id, LEAD, lead.provider, None, "");
                }
                let _ = self.store.clear_handoff(&context.workstream_id);
                let _ = self.store.set_session_boundary(&context.workstream_id, prev_seq);
                let usage = ContextUsage {
                    used: 0,
                    window: self.context_window(lead.provider, &lead.model),
                    cached: 0,
                    compacting: false,
                    has_session: false,
                };
                held(&self.contexts).insert(
                    context.workstream_id.clone(),
                    KeptContext { provider: lead.provider, model: lead.model.clone(), usage: usage.clone() },
                );
                self.emit_context(&context.workstream_id, &usage);
                return None;
            }
        }
        if direct {
            let bring = asked || (context.bring_chat_on_switch && starts_session);
            return if bring { self.chat_summary(context, context.user_msg_seq).await.map(|summary| (summary, false)) } else { None };
        }
        if has_compaction_handoff && prev_provider == Some(lead.provider) {
            return None;
        }
        let diff_stat = if let Some(wt) = &context.worktree {
            worktrees::branch_diff_stat(self.paths(), &wt.repo_root, &wt.branch, &wt.base_branch, &wt.base_commit).await
        } else {
            None
        };
        if let Some(info) = current_session {
            let latest_lead_seq = last_lead_msg.map(|msg| msg.seq).unwrap_or(0);
            if latest_lead_seq > info.last_seq && prev_provider.is_some_and(|p| p != lead.provider) {
                let delta_after = info.last_seq.max(boundary);
                let delta_msgs = self.store.main_messages_between(&context.workstream_id, delta_after, prev_seq, 24).unwrap_or_default();
                let delta = handoff::build_delta_handoff(&delta_msgs, diff_stat.as_deref());
                return (!delta.is_empty()).then_some((delta, true));
            }
            return None;
        }
        let cached = self.store.handoff(&context.workstream_id).ok().flatten();
        let summary = match cached {
            Some(cached) if cached.up_to_seq == prev_seq && cached.up_to_seq > boundary => cached.summary,
            Some(cached) if cached.up_to_seq > boundary && cached.up_to_seq < prev_seq => {
                let delta = self
                    .store
                    .main_messages_between(&context.workstream_id, cached.up_to_seq, prev_seq, 24)
                    .unwrap_or_default();
                let built = handoff::build_bounded_handoff(Some(&cached.summary), &delta, diff_stat.as_deref());
                if !built.is_empty() {
                    let _ = self.store.set_handoff(
                        &context.workstream_id,
                        prev_seq,
                        &built,
                        prev_provider.unwrap_or(lead.provider),
                    );
                }
                built
            }
            _ => {
                let built = handoff::build_bounded_handoff(None, &prior_messages, diff_stat.as_deref());
                if !built.is_empty() {
                    let _ = self.store.set_handoff(
                        &context.workstream_id,
                        prev_seq,
                        &built,
                        prev_provider.unwrap_or(lead.provider),
                    );
                }
                built
            }
        };
        (!summary.is_empty()).then_some((summary, false))
    }

    /// The summary of the chat a Direct agent's session never saw: up to where the session began, or with no session
    /// yet, up to the agent's last reply before `up_to_seq`. `None` when the session has seen all of the chat.
    async fn chat_summary(&self, context: &Context, up_to_seq: i64) -> Option<String> {
        let id = &context.workstream_id;
        let boundary = self.store.workstream(id).ok()?.session_boundary_seq;
        let end = match self.store.session_info(id, LEAD, context.team[0].provider).ok()? {
            Some(session) => session.since_seq,
            None => self.store.last_reply_seq(id, up_to_seq).ok()?,
        };
        let messages = self.store.main_messages_between(id, boundary, end, 24).unwrap_or_default();
        if messages.is_empty() {
            return None;
        }
        let diff_stat = if let Some(wt) = &context.worktree {
            worktrees::branch_diff_stat(self.paths(), &wt.repo_root, &wt.branch, &wt.base_branch, &wt.base_commit).await
        } else {
            None
        };
        let summary = handoff::build_bounded_handoff(None, &messages, diff_stat.as_deref());
        (!summary.is_empty()).then_some(summary)
    }

    /// What the person wrote while the team worked, as the lead reads it next. A Direct agent reads a message that
    /// opens with `/context` without the command, and with the chat's summary.
    async fn followup(&self, context: &Context, bodies: &[String]) -> (String, Option<(String, bool)>) {
        if context.team_mode != TeamMode::Direct || !bodies.iter().any(|body| handoff::after_context_command(body).is_some()) {
            return (team::followup_prompt(bodies), None);
        }
        let summary = self.chat_summary(context, self.store.newest(&context.workstream_id).unwrap_or(0)).await;
        let said: Vec<String> =
            bodies.iter().map(|body| handoff::after_context_command(body).unwrap_or(body).to_owned()).filter(|body| !body.is_empty()).collect();
        match (said.is_empty(), summary) {
            // With no chat to bring and nothing after the command, the message stays as it was written.
            (true, None) => (team::followup_prompt(bodies), None),
            (true, Some(summary)) => (String::new(), Some((summary, false))),
            (false, summary) => (team::followup_prompt(&said), summary.map(|summary| (summary, false))),
        }
    }

    /// Runs one lead turn, returning delegated tasks, a proposed final answer (not yet posted), `Error`, or `Cancelled`.
    async fn lead_turn(
        self: &Arc<Self>,
        context: &Arc<Context>,
        prompt: &str,
        images: &[MessageImage],
        handoff: Option<(&str, bool)>,
        rounds: usize,
        cancel: &Notify,
    ) -> LeadTurnResult {
        let result = tokio::select! {
            biased;
            _ = cancel.notified() => return LeadTurnResult::Cancelled,
            result = self.turn(context, &context.team[0], prompt, images, handoff) => result,
        };
        match result {
            Ok(reply) => {
                let tasks = if context.team_mode == TeamMode::Direct || rounds >= team::DELEGATION_ROUNDS {
                    Vec::new()
                } else {
                    team::delegation(&reply, &context.team, LEAD)
                };
                if tasks.is_empty() {
                    LeadTurnResult::FinalAnswer(reply)
                } else {
                    // With tasks, what comes before them is for the person immediately while workers work.
                    let said = team::opening(&reply, &context.team, LEAD);
                    if !said.is_empty() {
                        self.say_with_snapshot(context, LEAD, &[USER], MessageKind::Message, true, &said, None, true);
                    }
                    LeadTurnResult::Delegated(tasks)
                }
            }
            Err(error) => {
                self.say_with_snapshot(context, LEAD, &[USER], MessageKind::Error, true, &error, None, false);
                LeadTurnResult::Error
            }
        }
    }

    async fn run(self: Arc<Self>, context: Arc<Context>, request: String, mut images: Vec<MessageImage>, steer: Arc<Notify>, cancel: Arc<Notify>) {
        // Ensure the active run entry is always cleared if this task exits or unwinds unexpectedly,
        // so the workstream can never stay permanently locked as `working: true`.
        struct RunGuard {
            engine: Arc<Engine>,
            workstream_id: String,
            run_id: String,
        }
        impl Drop for RunGuard {
            fn drop(&mut self) {
                let edit_lock = held(&self.engine.team_locks).entry(self.workstream_id.clone()).or_default().clone();
                let _edit = held(&edit_lock);
                let removed = {
                    let mut runs = held(&self.engine.runs);
                    if runs.get(&self.workstream_id).is_some_and(|run| run.id == self.run_id) {
                        runs.remove(&self.workstream_id)
                    } else {
                        None
                    }
                };
                if let Some(mut run) = removed {
                    if let Some(pending) = run.pending_team.take() {
                        self.engine.apply_pending_team(&self.workstream_id, pending);
                    }
                    drop(_edit);
                    self.engine.changed();
                }
            }
        }
        let _run_guard = RunGuard { engine: self.clone(), workstream_id: context.workstream_id.clone(), run_id: context.run_id.clone() };

        let context = if context.want_worktrees {
            let repo_lock = self.repo_lock_for_folder(self.paths(), &context.folder).await;
            let ensured = {
                let _repo = repo_lock.lock().await;
                worktrees::ensure_team_worktree(
                    self.paths(),
                    &self.store,
                    &self.data_dir,
                    &context.folder,
                    &context.workstream_id,
                    &context.workstream_name,
                    context.stored_branch.as_deref(),
                    context.stored_base_branch.as_deref(),
                    context.stored_base_commit.as_deref(),
                    context.access,
                    &context.copy_ignored,
                )
                .await
            };
            match ensured {
                Ok(Some(wt)) => Arc::new(Context {
                    team_cwd: wt.team_cwd(),
                    worktree: Some(wt),
                    ..(*context).clone()
                }),
                Ok(None) => context,
                Err(error) => {
                    self.say_with_snapshot(&context, LEAD, &[USER], MessageKind::Error, true, &error, None, false);
                    let _ = self.finish(&context.workstream_id);
                    self.changed();
                    return;
                }
            }
        } else {
            context
        };

        let mut _bridge_guard: Option<BridgeGrantGuard> = None;
        let context = if context.team_mode == TeamMode::Direct {
            match self.ensure_bridge_listener().await {
                Ok(port) => {
                    let token = crate::link::fresh_token();
                    let next = Arc::new(Context {
                        bridge: Some((port, token.clone())),
                        ..(*context).clone()
                    });
                    held(&self.bridge_grants).insert(
                        token.clone(),
                        BridgeGrant {
                            context: next.clone(),
                            cancel: cancel.clone(),
                            subagent_seq: Arc::new(std::sync::atomic::AtomicUsize::new(0)),
                        },
                    );
                    _bridge_guard = Some(BridgeGrantGuard { engine: self.clone(), token });
                    next
                }
                Err(error) => {
                    self.say_with_snapshot(&context, LEAD, &[USER], MessageKind::Error, true, &error, None, false);
                    let _ = self.finish(&context.workstream_id);
                    self.changed();
                    return;
                }
            }
        } else {
            context
        };

        // A Direct agent put on another model than its sessions are for starts blank with this message.
        if context.team_mode == TeamMode::Direct && self.store.workstream(&context.workstream_id).is_ok_and(|kept| kept.left_model.is_some()) {
            let _ = self.store.clear_sessions(&context.workstream_id);
            held(&self.handoffs).remove(&context.workstream_id);
            held(&self.contexts).remove(&context.workstream_id);
        }
        // A Direct agent reads a message that opens with `/context` without the command, and with the chat's summary.
        let said = if context.team_mode == TeamMode::Direct { handoff::after_context_command(&request) } else { None };
        let mut run_handoff = self.prepare_run_session(&context, said.unwrap_or(&request), !images.is_empty(), said.is_some()).await;
        // With no chat to bring and nothing after the command, the message stays as it was written.
        let request = match said {
            Some(said) if run_handoff.is_some() || !said.is_empty() || !images.is_empty() => said.to_owned(),
            _ => request,
        };
        let has_reviewer = context.team.iter().any(|agent| agent.role == Role::Reviewer);
        let mut run_base_commit: Option<String> = context.worktree.as_ref().map(|wt| wt.run_base_commit.clone());
        let mut direct_baseline: Option<FolderBaseline> =
            if context.worktree.is_none() && context.review_cadence == ReviewCadence::Completion && has_reviewer && context.access != Access::Read {
                Some(worktrees::capture_direct_baseline(self.paths(), &context.folder).await)
            } else {
                None
            };
        let mut original_request = request.clone();
        let mut completion_reviews = 0usize;
        let mut prompt = request;
        let mut rounds = 0;

        loop {
            let lead_images = std::mem::take(&mut images);
            let turn_handoff = run_handoff.take();
            let turned = self
                .lead_turn(
                    &context,
                    &prompt,
                    &lead_images,
                    turn_handoff.as_ref().map(|(text, is_delta)| (text.as_str(), *is_delta)),
                    rounds,
                    &cancel,
                )
                .await;
            original_request.push_str(&self.steered(&context.workstream_id));
            let tasks = match turned {
                LeadTurnResult::Cancelled => return,
                LeadTurnResult::Delegated(tasks) => tasks,
                LeadTurnResult::Error => {
                    let waiting = match self.finish(&context.workstream_id) {
                        (waiting, _) if waiting.is_empty() => return self.changed(),
                        (waiting, true) => return self.clone().restart(context.clone(), waiting, false, steer.clone(), cancel.clone()).await,
                        (waiting, false) => waiting,
                    };
                    self.changed();
                    let (bodies, next_images) = split_waiting(waiting);
                    original_request = bodies.join("\n\n");
                    if let Some(wt) = &context.worktree {
                        if let Ok(out) = self.paths().git(&wt.team_dir, &["rev-parse", "--verify", "HEAD"]).await {
                            if out.success {
                                run_base_commit = Some(out.stdout.trim().to_owned());
                            }
                        }
                    } else if context.review_cadence == ReviewCadence::Completion && has_reviewer && context.access != Access::Read {
                        direct_baseline = Some(worktrees::capture_direct_baseline(self.paths(), &context.folder).await);
                    }
                    let (next_prompt, next_handoff) = self.followup(&context, &bodies).await;
                    run_handoff = next_handoff;
                    (prompt, images, rounds, completion_reviews) = (next_prompt, next_images, 0, 0);
                    continue;
                }
                LeadTurnResult::FinalAnswer(answer) => {
                    let _ = self.snapshot_team(&context).await;
                    if context.team_mode != TeamMode::Direct
                        && context.review_cadence == ReviewCadence::Completion
                        && completion_reviews < context.review_rounds
                        && team::waiting(MessageKind::Message, &answer).is_none()
                    {
                        if let Some(reviewer) = context.team.iter().find(|agent| agent.role == Role::Reviewer) {
                            let diff = if let (Some(wt), Some(base)) = (&context.worktree, run_base_commit.as_deref()) {
                                worktrees::diff_since(self.paths(), &wt.team_dir, base).await.ok().flatten()
                            } else if let Some(baseline) = direct_baseline.as_ref() {
                                worktrees::direct_changes_since(self.paths(), &context.folder, baseline).await.ok().flatten()
                            } else {
                                None
                            };
                            if let Some(diff) = diff {
                                completion_reviews += 1;
                                let review_prompt =
                                    team::completion_review_prompt(&original_request, &answer, &diff.stat, &diff.diff, completion_reviews);
                                let rev_result = tokio::select! {
                                    biased;
                                    _ = cancel.notified() => return,
                                    res = self.turn_in(&context, &context.team_cwd, reviewer, &review_prompt, &[], None) => res,
                                };
                                match rev_result {
                                    Ok(review) => {
                                        let verdict = team::verdict(&review);
                                        self.say(&context, &reviewer.handle, &[LEAD], MessageKind::Review, false, &review, Some(verdict));
                                        if verdict == Verdict::Fail && completion_reviews < context.review_rounds {
                                            let mut next_prompt = team::completion_rework_prompt(&review, &context.person);
                                            let waiting = self.take_waiting(&context.workstream_id);
                                            if !waiting.is_empty() {
                                                let (bodies, next_images) = split_waiting(waiting);
                                                next_prompt = format!("{next_prompt}\n\n{}", team::followup_prompt(&bodies));
                                                images = next_images;
                                            }
                                            (prompt, rounds) = (next_prompt, 0);
                                            continue;
                                        }
                                    }
                                    Err(error) => {
                                        self.say(&context, &reviewer.handle, &[LEAD], MessageKind::Error, false, &error, None);
                                    }
                                }
                            }
                        }
                    }
                    let answer_waits = team::waiting(MessageKind::Message, &answer).is_some();
                    if !answer.is_empty() {
                        // When the lead gives its final answer, let `self.changed()` right after `finish` emit one
                        // snapshot with `working: false` instead of broadcasting `working: true` then `false`.
                        self.say_with_snapshot(&context, LEAD, &[USER], MessageKind::Message, true, &answer, None, false);
                    }
                    if !answer_waits && !self.has_waiting(&context.workstream_id) {
                        if let Some(wt) = &context.worktree {
                            self.finalize_run_landing(&context, wt).await;
                        }
                    }
                    let waiting = match self.finish(&context.workstream_id) {
                        (waiting, _) if waiting.is_empty() => return self.changed(),
                        (waiting, true) => return self.clone().restart(context.clone(), waiting, !answer_waits, steer.clone(), cancel.clone()).await,
                        (waiting, false) => waiting,
                    };
                    self.changed();
                    let (bodies, next_images) = split_waiting(waiting);
                    original_request = bodies.join("\n\n");
                    if let Some(wt) = &context.worktree {
                        if let Ok(out) = self.paths().git(&wt.team_dir, &["rev-parse", "--verify", "HEAD"]).await {
                            if out.success {
                                run_base_commit = Some(out.stdout.trim().to_owned());
                            }
                        }
                    } else if context.review_cadence == ReviewCadence::Completion && has_reviewer && context.access != Access::Read {
                        direct_baseline = Some(worktrees::capture_direct_baseline(self.paths(), &context.folder).await);
                    }
                    let (next_prompt, next_handoff) = self.followup(&context, &bodies).await;
                    run_handoff = next_handoff;
                    (prompt, images, rounds, completion_reviews) = (next_prompt, next_images, 0, 0);
                    continue;
                }
            };
            let _ = self.snapshot_team(&context).await;
            rounds += 1;
            let mut in_flight: JoinSet<Outcome> = JoinSet::new();
            let mut active_handles: Vec<String> = Vec::new();
            let mut completed: Vec<Outcome> = Vec::new();
            let spawn_tasks = |tasks: Vec<Task>, in_flight: &mut JoinSet<Outcome>, active_handles: &mut Vec<String>| {
                for task in tasks {
                    if context.agent(&task.to).is_some() {
                        self.say(&context, LEAD, &[task.to.as_str()], MessageKind::Task, false, &task.body, None);
                    }
                    active_handles.push(task.to.clone());
                    let engine = self.clone();
                    let ctx = context.clone();
                    in_flight.spawn(async move { engine.task(&ctx, task).await });
                }
            };
            spawn_tasks(tasks, &mut in_flight, &mut active_handles);

            // Wait for workers to finish, while waking the lead immediately if the person sends a steering message.
            while !in_flight.is_empty() {
                // Check if a steering message arrived while the lead was mid-turn before entering select.
                let arrived = self.take_waiting(&context.workstream_id);
                if !arrived.is_empty() {
                    let (bodies, steer_images) = split_waiting(arrived);
                    original_request.push_str(&format!("\n\nFollow-up:\n{}", bodies.join("\n\n")));
                    let mut finished_now = std::mem::take(&mut completed);
                    finished_now.sort_by_key(|o| context.team.iter().position(|a| a.handle == o.handle));
                    let still = unique_in_team_order(&active_handles, &context.team);
                    let steer_prompt = team::steering_prompt(&still, &finished_now, &bodies, rounds >= team::DELEGATION_ROUNDS, &context.person);
                    let turned = self.lead_turn(&context, &steer_prompt, &steer_images, None, rounds, &cancel).await;
                    original_request.push_str(&self.steered(&context.workstream_id));
                    match turned {
                        LeadTurnResult::Cancelled => {
                            in_flight.shutdown().await;
                            return;
                        }
                        LeadTurnResult::Error => self.changed(),
                        LeadTurnResult::FinalAnswer(reply) => {
                            if !reply.is_empty() {
                                self.say_with_snapshot(&context, LEAD, &[USER], MessageKind::Message, true, &reply, None, true);
                            } else {
                                self.changed();
                            }
                        }
                        LeadTurnResult::Delegated(steer_tasks) => {
                            let _ = self.snapshot_team(&context).await;
                            rounds += 1;
                            spawn_tasks(steer_tasks, &mut in_flight, &mut active_handles);
                        }
                    }
                    continue;
                }
                tokio::select! {
                    biased;
                    _ = cancel.notified() => {
                        in_flight.shutdown().await;
                        return;
                    }
                    Some(joined) = in_flight.join_next() => {
                        if let Ok(outcome) = joined {
                            if let Some(pos) = active_handles.iter().position(|handle| handle == &outcome.handle) {
                                active_handles.remove(pos);
                            }
                            completed.push(outcome);
                        }
                    }
                    _ = steer.notified() => {}
                }
            }

            if completed.is_empty() {
                let waiting = match self.finish(&context.workstream_id) {
                    (waiting, _) if waiting.is_empty() => return self.changed(),
                    (waiting, true) => return self.clone().restart(context.clone(), waiting, false, steer.clone(), cancel.clone()).await,
                    (waiting, false) => waiting,
                };
                let (bodies, next_images) = split_waiting(waiting);
                original_request = bodies.join("\n\n");
                if let Some(wt) = &context.worktree {
                    if let Ok(out) = self.paths().git(&wt.team_dir, &["rev-parse", "--verify", "HEAD"]).await {
                        if out.success {
                            run_base_commit = Some(out.stdout.trim().to_owned());
                        }
                    }
                } else if context.review_cadence == ReviewCadence::Completion && has_reviewer && context.access != Access::Read {
                    direct_baseline = Some(worktrees::capture_direct_baseline(self.paths(), &context.folder).await);
                }
                (prompt, images, rounds, completion_reviews) = (team::followup_prompt(&bodies), next_images, 0, 0);
                continue;
            }
            completed.sort_by_key(|o| context.team.iter().position(|a| a.handle == o.handle));
            prompt = team::results_prompt(&completed, rounds >= team::DELEGATION_ROUNDS, &context.person);
            let waiting = self.take_waiting(&context.workstream_id);
            if !waiting.is_empty() {
                let (bodies, next_images) = split_waiting(waiting);
                original_request.push_str(&format!("\n\nFollow-up:\n{}", bodies.join("\n\n")));
                prompt = format!("{prompt}\n\n{}", team::followup_prompt(&bodies));
                images = next_images;
            }
        }
    }

    /// One task of the lead's from start to end: each worker executes in an isolated worktree (`worker-N/`), runs an
    /// optional per-worker review in lazy `reviewer/` when `ReviewCadence::PerWorker` is active, and merges back into `team/`.
    async fn task(self: &Arc<Self>, context: &Context, task: Task) -> Outcome {
        let from = LEAD;
        let handle = task.to.clone();
        let Some(agent) = context.agent(&handle) else {
            return Outcome { handle, report: Err("That teammate is not on the team.".to_owned()), checked: Checked::NotAsked };
        };
        let (seat_dir, cwd) = if agent.role == Role::Worker {
            if let Some(wt) = &context.worktree {
                let repo_lock = self.repo_lock(&wt.repo_root);
                let prepared = {
                    let _repo = repo_lock.lock().await;
                    worktrees::prepare_worker_worktree(
                        self.paths(),
                        &self.store,
                        &self.data_dir,
                        &wt.repo_root,
                        &wt.rel_prefix,
                        &context.workstream_id,
                        &handle,
                        &wt.branch,
                        &context.copy_ignored,
                    )
                    .await
                };
                match prepared {
                    Ok(dir) => {
                        let seat_cwd = wt.seat_cwd(&dir);
                        (Some(dir), seat_cwd)
                    }
                    Err(error) => {
                        self.say(context, &handle, &[from], MessageKind::Error, false, &error, None);
                        return Outcome { handle, report: Err(error), checked: Checked::NotAsked };
                    }
                }
            } else {
                (None, context.team_cwd.clone())
            }
        } else {
            (None, context.team_cwd.clone())
        };

        let per_worker_reviewer = context
            .team
            .iter()
            .find(|other| other.role == Role::Reviewer)
            .filter(|_| agent.role == Role::Worker && context.review_cadence == ReviewCadence::PerWorker);

        let mut prompt = team::task_prompt(&task.body);
        let mut round = 1;
        let mut sent_back: Option<String> = None;

        let (mut final_report, checked, reported_to_reviewer) = loop {
            let report = match self.turn_in(context, &cwd, agent, &prompt, &[], None).await {
                Ok(report) => report,
                Err(error) => {
                    self.say(context, &handle, &[from], MessageKind::Error, false, &error, None);
                    return Outcome { handle, report: Err(error), checked: Checked::NotAsked };
                }
            };
            // A worker asking the lead a question goes straight back to the lead without going through the reviewer or merging.
            if agent.role == Role::Worker && team::asks_lead(&report) {
                if seat_dir.is_some() {
                    let _ = self.store.set_seat_state(&context.workstream_id, &handle, SeatState::Dirty, None);
                }
                self.say(context, &handle, &[from], MessageKind::Report, false, &report, None);
                return Outcome { handle, report: Ok(report), checked: Checked::AskedLead };
            }
            // A worker who says the task itself has to change goes straight back to the lead (carrying the prior review).
            if agent.role == Role::Worker && team::blocked(&report) && per_worker_reviewer.is_some() {
                if seat_dir.is_some() {
                    let _ = self.store.set_seat_state(&context.workstream_id, &handle, SeatState::Dirty, None);
                }
                self.say(context, &handle, &[from], MessageKind::Report, false, &report, None);
                let checked = match sent_back.take() {
                    Some(review) => Checked::Reviewed(Verdict::Fail, review, round - 1),
                    None => Checked::NotAsked,
                };
                return Outcome { handle, report: Ok(report), checked };
            }
            let Some(reviewer) = per_worker_reviewer else {
                break (report, Checked::NotAsked, false);
            };
            self.say(context, &handle, &[reviewer.handle.as_str()], MessageKind::Report, false, &report, None);
            let rev_result = if let (Some(wt), Some(w_dir)) = (&context.worktree, &seat_dir) {
                let worker_ref = worktrees::seat_ref(&context.workstream_id, &handle);
                if let Err(error) = worktrees::snapshot_seat(
                    self.paths(),
                    w_dir,
                    Some(&worker_ref),
                    &format!("umbratic: {handle} work"),
                    &context.copy_ignored,
                )
                .await
                {
                    let _ = self.store.set_seat_state(&context.workstream_id, &handle, SeatState::Dirty, None);
                    self.say(context, &reviewer.handle, &[handle.as_str()], MessageKind::Error, false, &error, None);
                    return Outcome { handle, report: Ok(report), checked: Checked::Unavailable };
                }
                let reviewer_lock = self.reviewer_lock(&context.workstream_id);
                let _reviewer_guard = reviewer_lock.lock().await;
                let rev_dir = {
                    let repo_lock = self.repo_lock(&wt.repo_root);
                    let _repo = repo_lock.lock().await;
                    worktrees::prepare_reviewer_worktree(
                        self.paths(),
                        &self.data_dir,
                        &wt.repo_root,
                        &wt.rel_prefix,
                        &context.workstream_id,
                        &worker_ref,
                        &context.copy_ignored,
                    )
                    .await
                };
                match rev_dir {
                    Ok(dir) => {
                        let rev_cwd = wt.seat_cwd(&dir);
                        self.turn_in(context, &rev_cwd, reviewer, &team::review_prompt(&handle, &task.body, &report, round), &[], None).await
                    }
                    Err(error) => Err(error),
                }
            } else {
                self.turn_in(context, &context.team_cwd, reviewer, &team::review_prompt(&handle, &task.body, &report, round), &[], None).await
            };
            let review = match rev_result {
                Ok(review) => review,
                Err(error) => {
                    if seat_dir.is_some() {
                        let _ = self.store.set_seat_state(&context.workstream_id, &handle, SeatState::Dirty, None);
                    }
                    self.say(context, &reviewer.handle, &[handle.as_str()], MessageKind::Error, false, &error, None);
                    return Outcome { handle, report: Ok(report), checked: Checked::Unavailable };
                }
            };
            let verdict = team::verdict(&review);
            self.say(context, &reviewer.handle, &[handle.as_str()], MessageKind::Review, false, &review, Some(verdict));
            if verdict == Verdict::Pass {
                break (report, Checked::Reviewed(Verdict::Pass, review, round), true);
            }
            if round >= context.review_rounds {
                if seat_dir.is_some() {
                    let _ = self.store.set_seat_state(&context.workstream_id, &handle, SeatState::Dirty, None);
                }
                return Outcome { handle, report: Ok(report), checked: Checked::Reviewed(Verdict::Fail, review, round) };
            }
            if seat_dir.is_some() {
                let _ = self.store.set_seat_state(&context.workstream_id, &handle, SeatState::Dirty, None);
            }
            prompt = team::rework_prompt(&review);
            sent_back = Some(review);
            round += 1;
        };

        if let (Some(wt), Some(w_dir)) = (&context.worktree, &seat_dir) {
            let worker_ref = worktrees::seat_ref(&context.workstream_id, &handle);
            let snapshot_msg = format!("umbratic: {handle} work");
            let snap_res = worktrees::snapshot_seat(self.paths(), w_dir, Some(&worker_ref), &snapshot_msg, &context.copy_ignored).await;
            if let Err(err) = snap_res {
                let _ = self.store.set_seat_state(&context.workstream_id, &handle, SeatState::Dirty, None);
                final_report.push_str(&format!("\n\n[Note: Umbratic could not snapshot changes from {handle}: {err}]"));
            } else {
                for attempt in 0..=2 {
                    let merge_res = {
                        let merge_lock = self.merge_lock(&context.workstream_id);
                        let _merge = merge_lock.lock().await;
                        let lead_turn = held(&self.turns).entry((context.workstream_id.clone(), LEAD.to_owned())).or_default().clone();
                        let _lead = lead_turn.lock().await;
                        worktrees::merge_worker_into_team(
                            self.paths(),
                            &wt.team_dir,
                            w_dir,
                            &wt.branch,
                            &handle,
                            &worker_ref,
                            &context.copy_ignored,
                        )
                        .await
                    };
                    match merge_res {
                        Ok(MergeOutcome::NoChanges) => {
                            let _ = self.store.set_seat_state(&context.workstream_id, &handle, SeatState::Clean, None);
                            break;
                        }
                        Ok(MergeOutcome::Merged { head }) => {
                            let _ = self.store.set_seat_state(&context.workstream_id, &handle, SeatState::Clean, Some(&head));
                            break;
                        }
                        Ok(MergeOutcome::Conflict { files }) => {
                            let _ = self.store.set_seat_state(&context.workstream_id, &handle, SeatState::Dirty, None);
                            if attempt < 2 {
                                let conflict_prompt = team::conflict_prompt(&files);
                                match self.turn_in(context, &cwd, agent, &conflict_prompt, &[], None).await {
                                    Ok(resolution) => {
                                        if !resolution.trim().is_empty() {
                                            final_report = format!("{final_report}\n\n{resolution}");
                                        }
                                        if let Err(err) = worktrees::snapshot_seat(
                                            self.paths(),
                                            w_dir,
                                            Some(&worker_ref),
                                            "umbratic: resolve conflict",
                                            &context.copy_ignored,
                                        )
                                        .await
                                        {
                                            final_report.push_str(&format!("\n\n[Note: Umbratic could not snapshot conflict resolution: {err}]"));
                                            break;
                                        }
                                        continue;
                                    }
                                    Err(err) => {
                                        final_report.push_str(&format!("\n\n[Note: Merge conflicts in {} could not be resolved: {err}]", files.join(", ")));
                                        break;
                                    }
                                }
                            } else {
                                final_report.push_str(&format!(
                                    "\n\n[Note: Merge conflicts in {} remain unresolved after retries and were kept in {handle}'s workspace.]",
                                    files.join(", ")
                                ));
                                break;
                            }
                        }
                        Err(err) => {
                            let _ = self.store.set_seat_state(&context.workstream_id, &handle, SeatState::Dirty, None);
                            final_report.push_str(&format!("\n\n[Note: Could not integrate changes from {handle}: {err}]"));
                            break;
                        }
                    }
                }
            }
        }
        if !reported_to_reviewer {
            self.say(context, &handle, &[from], MessageKind::Report, false, &final_report, None);
        }
        Outcome { handle, report: Ok(final_report), checked }
    }

    /// Compacts the lead's saved CLI session for a workstream and updates live context usage.
    async fn compact_workstream(self: &Arc<Self>, id: &str, paths: &Paths) -> Answer<ContextUsage> {
        if held(&self.runs).contains_key(id) {
            return Err("Wait for the team to finish before compacting.".to_owned());
        }
        let stored = self.store.workstream(id)?;
        let folder = self.store.folder(&stored.folder_id)?;
        let settings = self.settings()?;
        let team_agents = agents(&self.seated(&stored.team, settings.max_workers), providers::agent_name);
        let lead = team_agents[0].clone();
        let Some((session, _)) = self.store.session(id, LEAD, lead.provider)?.filter(|_| stored.left_model.is_none()) else {
            return Err("There is no active lead session to compact yet.".to_owned());
        };

        let fallback_window = self.context_window(lead.provider, &lead.model);
        let starting = {
            let mut map = held(&self.contexts);
            let entry = map.entry(id.to_owned()).or_insert_with(|| KeptContext {
                provider: lead.provider,
                model: lead.model.clone(),
                usage: ContextUsage { used: 0, window: fallback_window, cached: 0, compacting: false, has_session: true },
            });
            if entry.usage.compacting {
                return Err("The lead session is already compacting.".to_owned());
            }
            if entry.provider != lead.provider {
                entry.provider = lead.provider;
                entry.model = lead.model.clone();
                entry.usage = ContextUsage { used: 0, window: fallback_window, cached: 0, compacting: false, has_session: true };
            } else if entry.usage.window == 0 {
                entry.usage.window = fallback_window;
            }
            entry.usage.compacting = true;
            entry.usage.has_session = true;
            entry.usage.clone()
        };
        self.emit_context(id, &starting);

        struct CompactingGuard<'a> {
            engine: &'a Engine,
            workstream_id: String,
            active: bool,
        }
        impl Drop for CompactingGuard<'_> {
            fn drop(&mut self) {
                if !self.active {
                    return;
                }
                let updated = {
                    let mut map = held(&self.engine.contexts);
                    map.get_mut(&self.workstream_id).map(|entry| {
                        entry.usage.compacting = false;
                        entry.usage.clone()
                    })
                };
                if let Some(usage) = updated {
                    self.engine.emit_context(&self.workstream_id, &usage);
                }
            }
        }
        let mut guard = CompactingGuard { engine: self, workstream_id: id.to_owned(), active: true };

        let one_at_a_time = held(&self.turns).entry((id.to_owned(), LEAD.to_owned())).or_default().clone();
        let _turn = one_at_a_time.lock().await;
        if held(&self.runs).contains_key(id) {
            return Err("Wait for the team to finish before compacting.".to_owned());
        }
        let takes = |provider: &Provider| {
            provider.id == lead.provider && crate::model::listed(&provider.models, &lead.model).is_some_and(|model| model.efforts.contains(&lead.effort))
        };
        let effort = if held(&self.providers).iter().any(takes) { lead.effort.as_str() } else { DEFAULT };
        let compact_cwd = if settings.worktrees && stored.team.resolved_mode() != TeamMode::Direct {
            worktrees::existing_team_cwd(paths, &self.data_dir, Path::new(&folder.path), id)
                .await
                .unwrap_or_else(|| PathBuf::from(&folder.path))
        } else {
            PathBuf::from(&folder.path)
        };
        let reply = providers::compact(paths, lead.provider, &lead.model, effort, stored.team.access, &compact_cwd, &session).await?;

        let roster = team::roster(&lead, &team_agents, settings.review_cadence);
        if let Some(handoff) = reply.handoff {
            self.store.set_session(id, LEAD, lead.provider, None, "")?;
            held(&self.handoffs).insert(id.to_owned(), handoff);
        } else if let Some(new_session) = reply.session.as_deref() {
            let last_seq = self.store.newest(id)?;
            self.store.set_session_with_seq(id, LEAD, lead.provider, Some(new_session), &roster, last_seq)?;
        }

        let has_session = self.store.has_session(id, LEAD, lead.provider).unwrap_or(false) || held(&self.handoffs).contains_key(id);
        guard.active = false;
        let updated = {
            let mut map = held(&self.contexts);
            let entry = map.entry(id.to_owned()).or_insert_with(|| KeptContext {
                provider: lead.provider,
                model: lead.model.clone(),
                usage: ContextUsage { used: 0, window: fallback_window, cached: 0, compacting: false, has_session },
            });
            entry.usage.compacting = false;
            entry.usage.has_session = has_session;
            if let Some(usage) = reply.usage {
                entry.usage.used = usage.context_tokens;
                entry.usage.cached = usage.cached_tokens;
                if let Some(window) = usage.context_window.filter(|w| *w > 0) {
                    entry.usage.window = window;
                }
            } else {
                entry.usage.used = 0;
                entry.usage.cached = 0;
            }
            entry.usage.clone()
        };
        self.emit_context(id, &updated);
        Ok(updated)
    }

    /// Clears every agent's saved CLI session in a workstream so the next turn starts cleanly with an empty context.
    fn new_session(&self, id: &str) -> Answer<ContextUsage> {
        if held(&self.runs).contains_key(id) {
            return Err("Stop the team before starting a new session.".to_owned());
        }
        if held(&self.contexts).get(id).is_some_and(|entry| entry.usage.compacting) {
            return Err("Wait for compaction to finish before starting a new session.".to_owned());
        }
        let stored = self.store.workstream(id)?;
        let settings = self.settings()?;
        let lead = agents(&self.seated(&stored.team, settings.max_workers), providers::agent_name).remove(0);
        self.store.clear_sessions(id)?;
        self.store.clear_handoff(id)?;
        self.store.set_session_boundary(id, self.store.newest(id)?)?;
        held(&self.handoffs).remove(id);
        let usage = ContextUsage { used: 0, window: self.context_window(lead.provider, &lead.model), cached: 0, compacting: false, has_session: false };
        held(&self.contexts).insert(id.to_owned(), KeptContext { provider: lead.provider, model: lead.model, usage: usage.clone() });
        self.emit_context(id, &usage);
        Ok(usage)
    }

    /// One turn of one agent inside the workstream's `team/` folder (or project folder when non-isolated).
    async fn turn(self: &Arc<Self>, context: &Context, agent: &Agent, prompt: &str, images: &[MessageImage], handoff: Option<(&str, bool)>) -> Answer<String> {
        self.turn_in(context, &context.team_cwd, agent, prompt, images, handoff).await
    }

    /// One turn of one agent in `cwd`: its CLI continues the agent's session, or starts one with the agent's brief.
    async fn turn_in(
        self: &Arc<Self>,
        context: &Context,
        cwd: &Path,
        agent: &Agent,
        prompt: &str,
        images: &[MessageImage],
        handoff: Option<(&str, bool)>,
    ) -> Answer<String> {
        let key = (context.workstream_id.clone(), agent.handle.clone());
        let one_at_a_time = held(&self.turns).entry(key).or_default().clone();
        let _turn = one_at_a_time.lock().await;
        let _working = Working::start(self, &context.workstream_id, &agent.handle);
        // The lead's CLI may read what the person writes while this turn runs.
        let live = (agent.handle == LEAD && Steering::takes(agent.provider)).then(|| Live::start(self, context));
        let steering = live.as_ref().map(|live| live.steering.as_ref());
        let (session, told) =
            self.store.session(&context.workstream_id, &agent.handle, agent.provider)?.map_or((None, None), |(session, told)| (Some(session), told));
        // If a prior compaction produced a handoff summary for the lead, fold it into the first turn of the fresh session.
        let pending_handoff = if agent.handle == LEAD && session.is_none() {
            held(&self.handoffs).remove(&context.workstream_id)
        } else {
            None
        };
        let prompt_with_handoff = if let Some(summary) = pending_handoff.as_deref() {
            Some(format!("Summary of earlier session:\n{summary}\n\n{prompt}"))
        } else {
            handoff.map(|(summary, is_delta)| handoff::format_handoff_prompt(summary, prompt, is_delta))
        };
        let prompt = prompt_with_handoff.as_deref().unwrap_or(prompt);
        // A session that goes on after its team changed, or from before what it was told was kept, hears the team
        // as it is now, once: its brief named the team as it was.
        let roster = team::roster(agent, &context.team, context.review_cadence);
        let retold = (!roster.is_empty() && told.as_deref() != Some(roster.as_str())).then(|| format!("{roster}\n\n{prompt}"));
        let retold = retold.as_deref();
        // An effort the seat's model does not take, because the model was changed since, is left to the model.
        let takes = |provider: &Provider| {
            provider.id == agent.provider && crate::model::listed(&provider.models, &agent.model).is_some_and(|model| model.efforts.contains(&agent.effort))
        };
        let effort = if held(&self.providers).iter().any(takes) { agent.effort.as_str() } else { DEFAULT };
        let told = AtomicBool::new(false);
        let told = &told;
        // What the agent does in this turn goes in its log after the message that is the newest now, all of it
        // together, whatever else arrives while it works.
        let after = self.store.newest(&context.workstream_id)?;
        let browser = context.browser.active_for(agent.provider);
        let bridge_env = if agent.handle == LEAD && context.team_mode == TeamMode::Direct {
            context.bridge.as_ref().map(|(port, token)| providers::BridgeEnv { port: *port, token: token.as_str() })
        } else {
            None
        };
        let browser_mcp_config = if agent.provider == ProviderId::Claude {
            providers::ensure_claude_mcp_config(&self.data_dir, browser, bridge_env.is_some())?
        } else {
            None
        };
        if matches!(agent.provider, ProviderId::Antigravity | ProviderId::Grok) {
            let synced = held(&self.browser_synced).get(&agent.provider).copied().unwrap_or(false);
            if browser != synced {
                self.sync_browser_provider(agent.provider, browser).await;
            }
            if bridge_env.is_some() {
                self.sync_bridge_provider(agent.provider).await;
            }
        }
        let connected_providers: Vec<&'static str> = if context.team_mode == TeamMode::Direct {
            held(&self.providers)
                .iter()
                .filter(|provider| provider.installed && provider.signed_in)
                .map(|provider| provider.id.as_str())
                .collect()
        } else {
            Vec::new()
        };
        let browser_mcp_ref = browser_mcp_config.as_deref();
        let connected_slice = connected_providers.as_slice();
        let attempt = |session: Option<String>| async move {
            let briefed;
            let prompt = match session {
                Some(_) => retold.unwrap_or(prompt),
                None => {
                    let brief_text = if context.team_mode == TeamMode::Direct {
                        team::direct_brief(&cwd.display().to_string(), &context.person, connected_slice)
                    } else {
                        team::brief(agent, &context.team, &cwd.display().to_string(), &context.person, context.review_cadence, context.worktree.is_some())
                    };
                    briefed = format!("{brief_text}\n\n{prompt}");
                    &briefed
                }
            };
            let turn = Turn {
                provider: agent.provider,
                model: &agent.model,
                effort,
                access: context.access,
                folder: cwd,
                session: session.as_deref(),
                prompt,
                images,
                browser,
                browser_mcp_config: browser_mcp_ref,
                bridge: bridge_env,
                live: steering,
                teammates: agent.handle == LEAD && context.team_mode != TeamMode::Direct && context.team.iter().any(|other| other.role == Role::Worker),
            };
            let heard = |heard| match heard {
                Heard::Doing(note) => self.doing(&context.workstream_id, &agent.handle, Some(note)),
                Heard::Did(batch) => {
                    // What a team's lead writes to the person as it works is a message in the chat, there as it is
                    // written, and no step of the lead's log. A Direct agent's work is in the chat already.
                    let to_person = |did: &providers::Did| {
                        agent.handle == LEAD
                            && context.team_mode != TeamMode::Direct
                            && did.kind == crate::model::StepKind::Text
                            && team::to_person(&did.body, &context.person)
                    };
                    let (said, batch): (Vec<_>, Vec<_>) = batch.into_iter().partition(to_person);
                    for said in &said {
                        self.say(context, LEAD, &[USER], MessageKind::Message, true, &said.body, None);
                    }
                    // A workstream removed while its team worked has nowhere to keep this.
                    if let Ok(steps) = self.store.add_steps_batch(&context.workstream_id, &context.run_id, &agent.handle, after, batch) {
                        for step in &steps {
                            self.emit_step(step);
                        }
                    }
                }
                Heard::Limits(limits) => {
                    told.store(true, Ordering::Relaxed);
                    self.limits(agent.provider, limits, false);
                }
                Heard::Usage(usage) => {
                    if agent.handle == LEAD {
                        self.record_lead_usage(&context.workstream_id, agent, usage);
                    }
                }
            };
            providers::run(self.paths(), turn, heard).await
        };
        let mut began = session.is_none();
        let reply = match attempt(session.clone()).await {
            // A session the CLI no longer has cannot be continued: the agent starts a new one. If that fails too,
            // the first failure is the one to report.
            Err(error) if session.is_some() => {
                began = true;
                attempt(None).await.map_err(|_| error)
            }
            reply => reply,
        };
        // A CLI that did not say its limits as the turn went is asked for them.
        if !told.load(Ordering::Relaxed) {
            self.ask_limits(agent.provider);
        }
        let reply = match reply {
            Ok(reply) => reply,
            Err(error) => {
                if let Some(summary) = pending_handoff {
                    held(&self.handoffs).insert(context.workstream_id.clone(), summary);
                }
                if providers::is_auth_error(&error) {
                    let engine = self.clone();
                    let provider_id = agent.provider;
                    tokio::spawn(async move {
                        if held(&engine.jobs).busy(provider_id) {
                            return;
                        }
                        let found = providers::detect(provider_id, engine.paths()).await;
                        if !held(&engine.jobs).busy(provider_id) {
                            engine.found(found);
                        }
                    });
                }
                return Err(error);
            }
        };
        let last_seq = self.store.newest(&context.workstream_id).unwrap_or(0);
        self.store.set_session_with_seq(&context.workstream_id, &agent.handle, agent.provider, reply.session.as_deref(), &roster, last_seq)?;
        // Where the lead's session began is kept: the chat before it is what `/context` brings.
        if agent.handle == LEAD && began && reply.session.is_some() {
            let since = self.store.last_reply_seq(&context.workstream_id, after).unwrap_or(0);
            let _ = self.store.set_session_since(&context.workstream_id, LEAD, agent.provider, since);
        }
        if agent.handle == LEAD && reply.session.is_some() {
            let fallback_window = self.context_window(agent.provider, &agent.model);
            let updated = {
                let mut map = held(&self.contexts);
                let entry = map.entry(context.workstream_id.clone()).or_insert_with(|| KeptContext {
                    provider: agent.provider,
                    model: agent.model.clone(),
                    usage: ContextUsage { used: 0, window: fallback_window, cached: 0, compacting: false, has_session: false },
                });
                if !entry.usage.has_session {
                    entry.usage.has_session = true;
                    Some(entry.usage.clone())
                } else {
                    None
                }
            };
            if let Some(usage) = updated {
                self.emit_context(&context.workstream_id, &usage);
            }
        }
        Ok(reply.text)
    }

    /// Shows what an agent is doing, or with no note that it is done.
    fn doing(&self, workstream_id: &str, handle: &str, note: Option<String>) {
        self.doing_as(workstream_id, handle, note, None);
    }

    /// Shows what an agent is doing and, for one without a seat on the team, who it is. Once said, who it is stays
    /// with what it does next.
    fn doing_as(&self, workstream_id: &str, handle: &str, note: Option<String>, author: Option<Author>) {
        let mut now =
            Activity { workstream_id: workstream_id.to_owned(), handle: handle.to_owned(), working: note.is_some(), note: note.unwrap_or_default(), author };
        {
            let mut activity = held(&self.activity);
            if let Some(at) = activity.iter().position(|doing| doing.workstream_id == now.workstream_id && doing.handle == now.handle) {
                if now.working && activity[at].note == now.note {
                    return;
                }
                let before = activity.remove(at);
                now.author = now.author.or(before.author);
            }
            if now.working {
                activity.push(now.clone());
            }
        }
        self.emit("activity", &now);
    }

    /// Keeps a message and shows it. A reply to the person also changes the workstream's unread count.
    #[allow(clippy::too_many_arguments)]
    fn say(&self, context: &Context, from: &str, to: &[&str], kind: MessageKind, main: bool, body: &str, verdict: Option<Verdict>) {
        self.say_with_snapshot(context, from, to, kind, main, body, verdict, true);
    }

    #[allow(clippy::too_many_arguments)]
    fn say_with_snapshot(
        &self,
        context: &Context,
        from: &str,
        to: &[&str],
        kind: MessageKind,
        main: bool,
        body: &str,
        verdict: Option<Verdict>,
        broadcast_snapshot: bool,
    ) {
        let draft = Draft {
            workstream_id: &context.workstream_id,
            run_id: &context.run_id,
            from,
            to: to.iter().map(|handle| (*handle).to_owned()).collect(),
            kind,
            main,
            body,
            images: Vec::new(),
            verdict,
            author: context.agent(from).map(Author::from),
        };
        // A workstream removed while its team worked has nowhere to keep this.
        if let Ok(message) = self.store.post(draft) {
            if main && from == LEAD {
                if let Some(lead) = context.team.first() {
                    let _ = self.store.touch_session_last_seq(&context.workstream_id, LEAD, lead.provider, message.seq);
                }
            }
            self.emit("message", &message);
            if main && broadcast_snapshot {
                self.changed();
            }
        }
    }

    fn post_internal_message(
        &self,
        context: &Context,
        from: &str,
        to: &[&str],
        kind: MessageKind,
        body: &str,
        author: Option<Author>,
    ) {
        let draft = Draft {
            workstream_id: &context.workstream_id,
            run_id: &context.run_id,
            from,
            to: to.iter().map(|handle| (*handle).to_owned()).collect(),
            kind,
            main: false,
            body,
            images: Vec::new(),
            verdict: None,
            author,
        };
        if let Ok(message) = self.store.post(draft) {
            self.emit("message", &message);
        }
    }

    /// Starts the internal `127.0.0.1` loopback listener for `--mcp-bridge` connections once on demand.
    async fn ensure_bridge_listener(self: &Arc<Self>) -> Result<u16, String> {
        self.bridge_port
            .get_or_try_init(|| async {
                let listener = tokio::net::TcpListener::bind(("127.0.0.1", 0))
                    .await
                    .map_err(|error| format!("Could not start internal MCP bridge listener: {error}."))?;
                let port = listener
                    .local_addr()
                    .map_err(|error| format!("Could not inspect internal MCP bridge port: {error}."))?
                    .port();
                let weak = Arc::downgrade(self);
                tokio::spawn(async move {
                    loop {
                        let Ok((stream, _)) = listener.accept().await else { break };
                        let _ = stream.set_nodelay(true);
                        let Some(engine) = weak.upgrade() else { break };
                        tokio::spawn(async move {
                            engine.handle_bridge_connection(stream).await;
                        });
                    }
                });
                Ok(port)
            })
            .await
            .copied()
    }

    async fn read_bridge_line<R: AsyncRead + Unpin>(reader: &mut tokio::io::BufReader<R>, limit: usize) -> Result<Option<String>, String> {
        let mut buf = Vec::new();
        loop {
            let available = reader
                .fill_buf()
                .await
                .map_err(|error| format!("Bridge read failed: {error}."))?;
            if available.is_empty() {
                if buf.is_empty() {
                    return Ok(None);
                }
                break;
            }
            let newline = available.iter().position(|&byte| byte == b'\n');
            let take = newline.map(|idx| idx + 1).unwrap_or(available.len());
            if buf.len() + take > limit {
                return Err(format!("Bridge request exceeds {limit} byte limit."));
            }
            buf.extend_from_slice(&available[..take]);
            reader.consume(take);
            if newline.is_some() {
                break;
            }
        }
        String::from_utf8(buf)
            .map(|text| Some(text.trim_end_matches(['\r', '\n']).to_owned()))
            .map_err(|error| format!("Bridge request is not valid UTF-8: {error}."))
    }

    async fn handle_bridge_connection(self: Arc<Self>, stream: tokio::net::TcpStream) {
        const MAX_BRIDGE_LINE: usize = 2 * 1024 * 1024;
        const IDLE_TIMEOUT: Duration = Duration::from_secs(120);
        let (read_half, mut write_half) = stream.into_split();
        let mut reader = tokio::io::BufReader::new(read_half);
        let mut handled_any = false;
        loop {
            let timeout = if handled_any { IDLE_TIMEOUT } else { Duration::from_secs(10) };
            let line = match tokio::time::timeout(timeout, Self::read_bridge_line(&mut reader, MAX_BRIDGE_LINE)).await {
                Ok(Ok(Some(line))) => line,
                Ok(Ok(None)) => return,
                Ok(Err(error)) => {
                    let _ = Self::write_bridge_reply(&mut write_half, &crate::mcp::BridgeResponse { ok: false, text: error }).await;
                    return;
                }
                Err(_) => {
                    if !handled_any {
                        let _ = Self::write_bridge_reply(
                            &mut write_half,
                            &crate::mcp::BridgeResponse {
                                ok: false,
                                text: "Timed out waiting for bridge request.".to_owned(),
                            },
                        )
                        .await;
                    }
                    return;
                }
            };
            handled_any = true;

            let request: crate::mcp::BridgeRequest = match serde_json::from_str(&line) {
                Ok(request) => request,
                Err(error) => {
                    let _ = Self::write_bridge_reply(
                        &mut write_half,
                        &crate::mcp::BridgeResponse {
                            ok: false,
                            text: format!("Invalid bridge request: {error}."),
                        },
                    )
                    .await;
                    return;
                }
            };

            let presented_token = match &request {
                crate::mcp::BridgeRequest::ListProviders { token } | crate::mcp::BridgeRequest::SpawnAgents { token, .. } => token.as_str(),
            };
            let grant = {
                let grants = held(&self.bridge_grants);
                grants
                    .iter()
                    .find(|(secret, _)| crate::mcp::ct_eq(secret.as_bytes(), presented_token.as_bytes()))
                    .map(|(_, grant)| grant.clone())
            };

            let response = match grant {
                None => crate::mcp::BridgeResponse {
                    ok: false,
                    text: "Umbratic subagent bridge token is invalid or the Direct session has already ended.".to_owned(),
                },
                Some(grant) => match request {
                    crate::mcp::BridgeRequest::ListProviders { .. } => self.bridge_list_providers(),
                    crate::mcp::BridgeRequest::SpawnAgents { agents, .. } => self.bridge_spawn_agents(grant, agents).await,
                },
            };
            if Self::write_bridge_reply(&mut write_half, &response).await.is_err() {
                return;
            }
        }
    }

    async fn write_bridge_reply<W: tokio::io::AsyncWrite + Unpin>(
        writer: &mut W,
        response: &crate::mcp::BridgeResponse,
    ) -> Result<(), String> {
        let mut line = serde_json::to_string(response).map_err(|error| error.to_string())?;
        line.push('\n');
        writer.write_all(line.as_bytes()).await.map_err(|error| error.to_string())?;
        writer.flush().await.map_err(|error| error.to_string())
    }

    fn bridge_list_providers(&self) -> crate::mcp::BridgeResponse {
        let providers = held(&self.providers).clone();
        let summary: Vec<Value> = providers
            .iter()
            .map(|provider| {
                let models: Vec<Value> = provider
                    .models
                    .iter()
                    .map(|model| json!({ "id": model.id, "label": model.label }))
                    .collect();
                let default_model = provider.models.first().map(|model| model.id.as_str()).unwrap_or(DEFAULT);
                json!({
                    "id": provider.id.as_str(),
                    "name": provider.name,
                    "installed": provider.installed,
                    "signedIn": provider.signed_in,
                    "connected": provider.installed && provider.signed_in,
                    "defaultModel": default_model,
                    "models": models,
                })
            })
            .collect();
        let lines: Vec<String> = providers
            .iter()
            .map(|provider| {
                let status = if provider.installed && provider.signed_in {
                    "connected"
                } else if provider.installed {
                    "installed, not signed in"
                } else {
                    "not installed"
                };
                let model_list = if provider.models.is_empty() {
                    DEFAULT.to_owned()
                } else {
                    provider.models.iter().take(6).map(|model| model.id.as_str()).collect::<Vec<_>>().join(", ")
                };
                format!("- {} ({}): {} — models: {}", provider.id.as_str(), provider.name, status, model_list)
            })
            .collect();
        let text = format!("{}\n\n{}", lines.join("\n"), serde_json::to_string_pretty(&summary).unwrap_or_default());
        crate::mcp::BridgeResponse { ok: true, text }
    }

    fn resolve_provider_id(name: &str) -> Option<ProviderId> {
        match name.trim().to_ascii_lowercase().as_str() {
            "claude" | "claude code" => Some(ProviderId::Claude),
            "codex" | "openai" => Some(ProviderId::Codex),
            "antigravity" | "agy" => Some(ProviderId::Antigravity),
            "grok" | "grok build" => Some(ProviderId::Grok),
            _ => None,
        }
    }

    async fn bridge_spawn_agents(
        self: &Arc<Self>,
        grant: BridgeGrant,
        specs: Vec<crate::mcp::SpawnAgentSpec>,
    ) -> crate::mcp::BridgeResponse {
        if specs.is_empty() {
            return crate::mcp::BridgeResponse {
                ok: false,
                text: "`agents` must contain at least one subagent.".to_owned(),
            };
        }
        if specs.len() > crate::mcp::MAX_AGENTS_PER_CALL {
            return crate::mcp::BridgeResponse {
                ok: false,
                text: format!("At most {} subagents can be spawned per call.", crate::mcp::MAX_AGENTS_PER_CALL),
            };
        }

        let context = grant.context.clone();
        let Some(lead_agent) = context.team.first().cloned() else {
            return crate::mcp::BridgeResponse {
                ok: false,
                text: "Direct session is missing its lead seat.".to_owned(),
            };
        };
        let lead_author = Some(Author::from(&lead_agent));
        let providers = held(&self.providers).clone();

        let mut planned: Vec<(Agent, crate::mcp::SpawnAgentSpec)> = Vec::with_capacity(specs.len());
        for spec in specs {
            if spec.prompt.trim().is_empty() {
                return crate::mcp::BridgeResponse {
                    ok: false,
                    text: "Every subagent must include a non-empty `prompt`.".to_owned(),
                };
            }
            let provider_id = match spec.provider.as_deref().map(str::trim).filter(|name| !name.is_empty()) {
                Some(name) => match Self::resolve_provider_id(name) {
                    Some(id) => id,
                    None => {
                        return crate::mcp::BridgeResponse {
                            ok: false,
                            text: format!("Unknown provider `{name}`. Available providers: claude, codex, antigravity, grok."),
                        };
                    }
                },
                None => lead_agent.provider,
            };
            let Some(provider_info) = providers.iter().find(|provider| provider.id == provider_id) else {
                return crate::mcp::BridgeResponse {
                    ok: false,
                    text: format!("Provider `{}` is unavailable.", provider_id.as_str()),
                };
            };
            if !provider_info.installed {
                return crate::mcp::BridgeResponse {
                    ok: false,
                    text: format!("{} is not installed on this computer.", provider_info.name),
                };
            }
            if !provider_info.signed_in {
                return crate::mcp::BridgeResponse {
                    ok: false,
                    text: format!("{} is not signed in. Reconnect it in Connections first.", provider_info.name),
                };
            }

            let num = grant.subagent_seq.fetch_add(1, std::sync::atomic::Ordering::SeqCst) + 1;
            let handle = format!("subagent-{num}");
            let model = spec
                .model
                .as_deref()
                .map(str::trim)
                .filter(|model| !model.is_empty() && *model != DEFAULT)
                .unwrap_or(DEFAULT)
                .to_owned();
            let agent = Agent {
                handle,
                role: Role::Worker,
                name: provider_info.name.clone(),
                provider: provider_id,
                model,
                effort: DEFAULT.to_owned(),
            };
            planned.push((agent, spec));
        }

        let runs = planned
            .into_iter()
            .map(|(agent, spec)| self.clone().run_mcp_subagent(context.clone(), lead_author.clone(), agent, spec, grant.cancel.clone()));
        let results = join_all(runs).await;
        let ok = results.iter().any(|item| item.succeeded);
        let text = results
            .into_iter()
            .map(|item| item.summary)
            .collect::<Vec<_>>()
            .join("\n\n---\n\n");
        crate::mcp::BridgeResponse { ok, text }
    }

    /// One turn of a subagent, with what it does kept in its log. It ends when the run is stopped.
    async fn subagent_turn(&self, context: &Context, agent: &Agent, turn: Turn<'_>, cancel: &Notify) -> Answer<providers::Reply> {
        let after = self.store.newest(&context.workstream_id).unwrap_or(0);
        tokio::select! {
            biased;
            _ = cancel.notified() => Err("Stopped before finishing.".to_owned()),
            outcome = providers::run(self.paths(), turn, |heard| match heard {
                Heard::Doing(note) => self.doing(&context.workstream_id, &agent.handle, Some(note)),
                Heard::Did(batch) => {
                    if let Ok(steps) = self.store.add_steps_batch(&context.workstream_id, &context.run_id, &agent.handle, after, batch) {
                        for step in &steps {
                            self.emit_step(step);
                        }
                    }
                }
                Heard::Limits(limits) => self.limits(agent.provider, limits, false),
                Heard::Usage(_) => {}
            }) => outcome,
        }
    }

    async fn run_mcp_subagent(
        self: Arc<Self>,
        context: Arc<Context>,
        lead_author: Option<Author>,
        agent: Agent,
        spec: crate::mcp::SpawnAgentSpec,
        cancel: Arc<Notify>,
    ) -> SubagentOutcome {
        struct DoingGuard<'a> {
            engine: &'a Engine,
            ws_id: &'a str,
            handle: &'a str,
        }
        impl Drop for DoingGuard<'_> {
            fn drop(&mut self) {
                self.engine.doing(self.ws_id, self.handle, None);
            }
        }
        /// Where the person can write to the subagent, for as long as it works. What it has not read when it ends
        /// is the lead's to read.
        struct AskedGuard<'a> {
            engine: &'a Engine,
            ws_id: &'a str,
            run_id: &'a str,
            handle: &'a str,
        }
        impl Drop for AskedGuard<'_> {
            fn drop(&mut self) {
                let mut runs = held(&self.engine.runs);
                let Some(run) = runs.get_mut(self.ws_id).filter(|run| run.id == self.run_id) else { return };
                let unread = run.asked.remove(self.handle).unwrap_or_default();
                if !unread.is_empty() {
                    run.waiting.extend(unread);
                    run.steer.notify_one();
                }
            }
        }

        let label = spec
            .label
            .as_deref()
            .map(str::trim)
            .filter(|label| !label.is_empty())
            .map(str::to_owned);
        let task_body = match &label {
            Some(label) => format!("{label}: {}", spec.prompt),
            None => spec.prompt.clone(),
        };
        self.post_internal_message(&context, LEAD, &[&agent.handle], MessageKind::Task, &task_body, lead_author);

        let _doing_guard = DoingGuard {
            engine: &self,
            ws_id: &context.workstream_id,
            handle: &agent.handle,
        };
        // It can be written to from before it is shown at work, so whoever sees it working can already write to it.
        if let Some(run) = held(&self.runs).get_mut(&context.workstream_id).filter(|run| run.id == context.run_id) {
            run.asked.insert(agent.handle.clone(), Vec::new());
        }
        let _asked_guard = AskedGuard {
            engine: &self,
            ws_id: &context.workstream_id,
            run_id: &context.run_id,
            handle: &agent.handle,
        };
        let starting_note = label.as_ref().map(|label| format!("Working on {label}…")).unwrap_or_default();
        self.doing_as(&context.workstream_id, &agent.handle, Some(starting_note), Some(Author::from(&agent)));

        let access = if spec.read_only { Access::Read } else { context.access };
        // It works where the agent that started it does: in the folder itself.
        let cwd = &context.team_cwd;
        let brief = team::subagent_brief(&agent.handle, &cwd.display().to_string(), spec.read_only);
        let full_prompt = format!("{brief}\n\n{}", spec.prompt);
        let browser = context.browser.active_for(agent.provider);
        let claude_mcp = if browser && agent.provider == ProviderId::Claude {
            match providers::ensure_claude_mcp_config(&self.data_dir, true, false) {
                Ok(cfg) => cfg,
                Err(error) => {
                    self.post_internal_message(&context, &agent.handle, &[LEAD], MessageKind::Error, &error, Some(Author::from(&agent)));
                    return SubagentOutcome::err(&agent, label.as_deref(), &error);
                }
            }
        } else {
            None
        };
        if matches!(agent.provider, ProviderId::Antigravity | ProviderId::Grok) {
            let synced = held(&self.browser_synced).get(&agent.provider).copied().unwrap_or(false);
            if browser != synced {
                self.sync_browser_provider(agent.provider, browser).await;
            }
        }

        // Its first turn. Those after it differ only in the session they continue and what they are told.
        let first = Turn {
            provider: agent.provider,
            model: &agent.model,
            effort: &agent.effort,
            access,
            folder: cwd,
            session: None,
            prompt: &full_prompt,
            images: &[],
            browser,
            browser_mcp_config: claude_mcp.as_deref(),
            bridge: None,
            live: None,
            teammates: false,
        };
        if !held(&self.runs).contains_key(&context.workstream_id) {
            let error = "Stopped before finishing.".to_owned();
            self.post_internal_message(&context, &agent.handle, &[LEAD], MessageKind::Error, &error, Some(Author::from(&agent)));
            return SubagentOutcome::err(&agent, label.as_deref(), &error);
        }
        let reply = self.subagent_turn(&context, &agent, first, &cancel).await;

        let reply = match reply {
            Ok(reply) => reply,
            Err(error) => {
                if providers::is_auth_error(&error) {
                    let engine = self.clone();
                    let provider_id = agent.provider;
                    tokio::spawn(async move {
                        if held(&engine.jobs).busy(provider_id) {
                            return;
                        }
                        let found = providers::detect(provider_id, engine.paths()).await;
                        if !held(&engine.jobs).busy(provider_id) {
                            engine.found(found);
                        }
                    });
                }
                self.post_internal_message(&context, &agent.handle, &[LEAD], MessageKind::Error, &error, Some(Author::from(&agent)));
                return SubagentOutcome::err(&agent, label.as_deref(), &error);
            }
        };

        let mut final_report = reply.text;
        let mut sub_session = reply.session;

        // What the person wrote to it meanwhile is its next turn, in the same session, until there is no more: its
        // report to the lead says what was asked of it and what it did about it.
        loop {
            let written = self.asked(&context.workstream_id, &context.run_id, &agent.handle);
            if written.is_empty() {
                break;
            }
            let (bodies, images) = split_waiting(written);
            let asked = bodies.join("\n\n");
            let prompt = team::subagent_followup_prompt(&bodies);
            let next = Turn { session: sub_session.as_deref(), prompt: &prompt, images: &images, ..first };
            match self.subagent_turn(&context, &agent, next, &cancel).await {
                Ok(reply) => {
                    sub_session = reply.session.or(sub_session);
                    final_report.push_str(&format!("\n\n[Note: the person wrote to {} while it worked: {asked}]\n\n{}", agent.handle, reply.text));
                }
                Err(error) => {
                    final_report.push_str(&format!("\n\n[Note: the person wrote to {} while it worked, which it could not act on ({error}): {asked}]", agent.handle));
                    break;
                }
            }
        }

        self.post_internal_message(
            &context,
            &agent.handle,
            &[LEAD],
            MessageKind::Report,
            &final_report,
            Some(Author::from(&agent)),
        );
        SubagentOutcome::ok(&agent, label.as_deref(), &final_report)
    }
}

struct SubagentOutcome {
    succeeded: bool,
    summary: String,
}

impl SubagentOutcome {
    fn ok(agent: &Agent, label: Option<&str>, report: &str) -> Self {
        let heading = match label {
            Some(label) => format!("### {} ({} · {}) [ok]", agent.handle, agent.provider.as_str(), label),
            None => format!("### {} ({}) [ok]", agent.handle, agent.provider.as_str()),
        };
        Self {
            succeeded: true,
            summary: format!("{heading}\n{report}"),
        }
    }

    fn err(agent: &Agent, label: Option<&str>, error: &str) -> Self {
        let heading = match label {
            Some(label) => format!("### {} ({} · {}) [error]", agent.handle, agent.provider.as_str(), label),
            None => format!("### {} ({}) [error]", agent.handle, agent.provider.as_str()),
        };
        Self {
            succeeded: false,
            summary: format!("{heading}\n{error}"),
        }
    }
}

/// The newer version of a CLI, when its maker's newest is later than the one installed.
fn newer(provider: &Provider, newest: &HashMap<ProviderId, String>) -> Option<String> {
    let (installed, newest) = (provider.version.as_ref()?, newest.get(&provider.id)?);
    // A version the CLI printed without a number in it cannot be compared.
    providers::version_in(installed)?;
    providers::later(newest, installed).then(|| newest.clone())
}

/// What the person wrote, ready to be kept. It is the lead they write to.
fn written<'a>(workstream_id: &'a str, run_id: &'a str, body: &'a str, images: Vec<MessageImage>) -> Draft<'a> {
    Draft { workstream_id, run_id, from: USER, to: vec![LEAD.to_owned()], kind: MessageKind::Message, main: true, body, images, verdict: None, author: None }
}

fn unique_in_team_order(handles: &[String], team: &[Agent]) -> Vec<String> {
    let mut out = Vec::new();
    for agent in team {
        if handles.iter().any(|handle| handle == &agent.handle) && !out.contains(&agent.handle) {
            out.push(agent.handle.clone());
        }
    }
    for handle in handles {
        if !out.contains(handle) {
            out.push(handle.clone());
        }
    }
    out
}

fn split_waiting(waiting: Vec<(String, Vec<MessageImage>)>) -> (Vec<String>, Vec<MessageImage>) {
    let mut bodies = Vec::with_capacity(waiting.len());
    let mut images = Vec::new();
    for (body, mut imgs) in waiting {
        if !body.is_empty() {
            bodies.push(body);
        }
        images.append(&mut imgs);
    }
    if bodies.is_empty() && !images.is_empty() {
        bodies.push("See attached image(s).".to_owned());
    }
    (bodies, images)
}

/// An agent shown as working for as long as its turn lasts, however the turn ends.
/// The lead's turn while its CLI reads what the person writes as it goes. When the turn is over, what was written
/// and never read is what the lead reads next.
struct Live<'a> {
    engine: &'a Engine,
    workstream_id: &'a str,
    run_id: &'a str,
    steering: Arc<Steering>,
}

impl<'a> Live<'a> {
    fn start(engine: &'a Engine, context: &'a Context) -> Self {
        let steering = Arc::new(Steering::default());
        if let Some(run) = held(&engine.runs).get_mut(&context.workstream_id).filter(|run| run.id == context.run_id) {
            run.live = Some(steering.clone());
        }
        Live { engine, workstream_id: &context.workstream_id, run_id: &context.run_id, steering }
    }
}

impl Drop for Live<'_> {
    fn drop(&mut self) {
        let (unread, read) = self.steering.end();
        let mut runs = held(&self.engine.runs);
        let Some(run) = runs.get_mut(self.workstream_id).filter(|run| run.id == self.run_id) else { return };
        run.live = None;
        run.steered.extend(read);
        if !unread.is_empty() {
            run.waiting.splice(0..0, unread);
        }
    }
}

struct Working<'a> {
    engine: &'a Engine,
    workstream_id: &'a str,
    handle: &'a str,
}

impl<'a> Working<'a> {
    fn start(engine: &'a Engine, workstream_id: &'a str, handle: &'a str) -> Working<'a> {
        engine.doing(workstream_id, handle, Some("Starting".to_owned()));
        Working { engine, workstream_id, handle }
    }
}

impl Drop for Working<'_> {
    fn drop(&mut self) {
        self.engine.doing(self.workstream_id, self.handle, None);
    }
}

/// Closes the data folder to the computer's other accounts.
fn only_mine(folder: &Path) {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = std::fs::set_permissions(folder, std::fs::Permissions::from_mode(0o700));
    }
    #[cfg(not(unix))]
    let _ = folder;
}

#[derive(Debug, PartialEq, Eq)]
enum SignInSignal {
    Link(String),
    DeviceCode(String),
    NeedsCode,
}

const CODE_CUES: &[&str] = &[
    "user code",
    "device code",
    "verification code",
    "one-time code",
    "confirm code",
    "enter code",
    "enter the code",
    "shows this code",
    "code:",
];

fn trim_link(word: &str) -> &str {
    word.trim_end_matches(['.', ',', ')', ']', '>', '\'', '"'])
}

fn strip_code_framing(text: &str) -> &str {
    text.trim().trim_matches(|ch: char| {
        ch.is_whitespace() || matches!(ch, '│' | '┃' | '|' | '─' | '•' | '>' | '"' | '\'' | '`' | '*' | '[' | ']' | '(' | ')' | ':' | ',' | '.' | ';')
    })
}

fn is_device_code_value(value: &str) -> bool {
    (4..=20).contains(&value.len())
        && value.bytes().all(|b| b.is_ascii_uppercase() || b.is_ascii_digit() || b == b'-')
        && value.bytes().next().is_some_and(|b| b.is_ascii_alphanumeric())
        && value.bytes().last().is_some_and(|b| b.is_ascii_alphanumeric())
        && !value.contains("--")
}

fn is_hyphenated_device_code(token: &str, strict: bool) -> bool {
    let mut count = 0usize;
    for part in token.split('-') {
        count += 1;
        let valid_len = if strict { (4..=5).contains(&part.len()) } else { (3..=6).contains(&part.len()) };
        if !valid_len || !part.bytes().all(|b| b.is_ascii_uppercase() || b.is_ascii_digit()) {
            return false;
        }
    }
    (2..=3).contains(&count) && (strict || token.len() >= 7)
}

fn is_labelled_device_code(token: &str) -> bool {
    is_hyphenated_device_code(token, false)
        || ((6..=12).contains(&token.len())
            && token.bytes().all(|b| b.is_ascii_uppercase() || b.is_ascii_digit())
            && token.bytes().any(|b| b.is_ascii_digit()))
}

fn user_code_from_link(link: &str) -> Option<String> {
    let query = link.split_once('?')?.1.split('#').next().unwrap_or("");
    for pair in query.split('&') {
        let Some((key, value)) = pair.split_once('=') else { continue };
        if key.eq_ignore_ascii_case("user_code") && is_device_code_value(value) {
            return Some(value.to_owned());
        }
    }
    None
}

fn device_code_from_line(clean: &str) -> Option<String> {
    for word in clean.split_whitespace() {
        if word.starts_with("https://") {
            if let Some(code) = user_code_from_link(trim_link(word)) {
                return Some(code);
            }
        }
    }
    let trimmed = strip_code_framing(clean);
    if is_hyphenated_device_code(trimmed, true) {
        return Some(trimmed.to_owned());
    }
    let lower = clean.to_ascii_lowercase();
    for cue in CODE_CUES {
        if let Some(index) = lower.find(cue) {
            for word in clean[index + cue.len()..].split_whitespace() {
                let candidate = strip_code_framing(word);
                if is_labelled_device_code(candidate) {
                    return Some(candidate.to_owned());
                }
            }
        }
    }
    None
}

fn asks_for_code(line: &str) -> bool {
    let lower = line.to_ascii_lowercase();
    lower.contains("paste code")
        || lower.contains("paste the code")
        || lower.contains("enter code")
        || lower.contains("enter the code")
        || lower.contains("authentication code")
        || lower.contains("verification code")
}

fn scan_sign_in_line(clean: &str, out: &mut Vec<SignInSignal>, include_link: bool) {
    if include_link {
        if let Some(link) = clean.split_whitespace().find(|word| word.starts_with("https://")) {
            out.push(SignInSignal::Link(trim_link(link).to_owned()));
        }
    }
    if let Some(code) = device_code_from_line(clean) {
        out.push(SignInSignal::DeviceCode(code));
    } else if asks_for_code(clean) {
        out.push(SignInSignal::NeedsCode);
    }
}

fn sign_in_signals(buffer: &mut String, eof: bool) -> Vec<SignInSignal> {
    let mut out = Vec::new();
    while let Some(pos) = buffer.find(['\n', '\r']) {
        let line = buffer[..pos].to_owned();
        buffer.drain(..=pos);
        let clean = strip_ansi(&line);
        scan_sign_in_line(&clean, &mut out, true);
    }
    if !buffer.is_empty() {
        let clean = strip_ansi(buffer);
        scan_sign_in_line(&clean, &mut out, eof);
        if eof {
            buffer.clear();
        }
    }
    out
}

/// Reads chunks of sign-in output so sign-in URLs, device verification codes, and interactive code prompts are seen.
fn watch_sign_in(output: Option<impl AsyncRead + Unpin + Send + 'static>, found: mpsc::UnboundedSender<SignInSignal>) {
    let Some(mut output) = output else { return };
    tokio::spawn(async move {
        let mut chunk = [0u8; 1024];
        let mut buffer = String::new();
        let mut last_link: Option<String> = None;
        let mut last_code: Option<String> = None;
        let mut sent_code = false;
        let mut emit = |signals: Vec<SignInSignal>| {
            for signal in signals {
                match signal {
                    SignInSignal::Link(link) if last_link.as_deref() != Some(link.as_str()) => {
                        last_link = Some(link.clone());
                        let _ = found.send(SignInSignal::Link(link));
                    }
                    SignInSignal::DeviceCode(code) if last_code.as_deref() != Some(code.as_str()) => {
                        last_code = Some(code.clone());
                        let _ = found.send(SignInSignal::DeviceCode(code));
                    }
                    SignInSignal::NeedsCode if !sent_code && last_code.is_none() => {
                        sent_code = true;
                        let _ = found.send(SignInSignal::NeedsCode);
                    }
                    _ => {}
                }
            }
        };
        loop {
            match output.read(&mut chunk).await {
                Ok(0) | Err(_) => {
                    emit(sign_in_signals(&mut buffer, true));
                    break;
                }
                Ok(count) => {
                    buffer.push_str(&String::from_utf8_lossy(&chunk[..count]));
                    emit(sign_in_signals(&mut buffer, false));
                }
            }
        }
    });
}

/// Lists a directory for the folder browser: folders first, by name, without hidden entries.
fn browse(path: Option<&str>, files: bool) -> Answer<Browse> {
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
    Ok(Browse { path: place.display().to_string(), parent: place.parent().map(|parent| parent.display().to_string()), entries })
}

const MAX_FILE_BYTES: usize = 512 * 1024;
const MAX_SEARCH_ENTRIES: usize = 5000;
const MAX_SEARCH_DEPTH: usize = 10;
const SKIP_DIRS: &[&str] = &[".git", "node_modules", "target", "dist", "build", ".next", ".venv", "__pycache__", "vendor"];

/// Strips trailing `:line`, `:line:col`, or `#L12-L20` references from a file mention while keeping Windows drive letters.
fn strip_line_suffix(raw: &str) -> &str {
    let trimmed = raw.trim();
    if let Some(hash) = trimmed.rfind('#') {
        let frag = &trimmed[hash + 1..];
        if let Some(rest) = frag.strip_prefix('L').or_else(|| frag.strip_prefix('l')) {
            let valid = rest.split_once('-').map_or_else(
                || !rest.is_empty() && rest.bytes().all(|b| b.is_ascii_digit()),
                |(a, b)| {
                    let b = b.strip_prefix('L').or_else(|| b.strip_prefix('l')).unwrap_or(b);
                    !a.is_empty() && !b.is_empty() && a.bytes().all(|c| c.is_ascii_digit()) && b.bytes().all(|c| c.is_ascii_digit())
                },
            );
            if valid && hash > 0 {
                return &trimmed[..hash];
            }
        }
    }
    let mut base = trimmed;
    for _ in 0..2 {
        let Some((head, tail)) = base.rsplit_once(':') else { break };
        if head.len() > 1 && !tail.is_empty() && tail.bytes().all(|b| b.is_ascii_digit()) {
            base = head;
        } else {
            break;
        }
    }
    base
}

/// Joins a relative forward/backslash path onto `root` using OS path components.
fn join_normalized(root: &Path, rel: &str) -> PathBuf {
    let mut out = root.to_path_buf();
    for segment in rel.split(['/', '\\']) {
        if segment.is_empty() || segment == "." {
            continue;
        }
        out.push(segment);
    }
    out
}

/// Bounded breadth-first search inside `root` for a file matching a bare filename or relative path suffix (e.g. `App.tsx`).
fn find_in_workspace(root: &Path, normalized: &str) -> Option<PathBuf> {
    let target_name = normalized.rsplit('/').next().unwrap_or(normalized);
    let multi_segment = normalized.contains('/');
    let suffix = multi_segment.then(|| format!("/{normalized}"));
    let suffix_lower = suffix.as_ref().map(|s| s.to_ascii_lowercase());
    let mut queue: VecDeque<(PathBuf, String, usize)> = VecDeque::from([(root.to_path_buf(), String::new(), 0)]);
    let mut visited = 0usize;
    let mut fallback: Option<PathBuf> = None;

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
            if file_type.is_dir() {
                if depth < MAX_SEARCH_DEPTH && !SKIP_DIRS.contains(&name.as_ref()) {
                    let rel = if rel_dir.is_empty() { name.into_owned() } else { format!("{rel_dir}/{name}") };
                    queue.push_back((entry.path(), rel, depth + 1));
                }
            } else if file_type.is_file() {
                // Skip non-matching filenames before allocating relative paths or lowercasing.
                if !name.eq_ignore_ascii_case(target_name) {
                    continue;
                }
                if !multi_segment {
                    if name == target_name {
                        return Some(entry.path());
                    }
                    if fallback.is_none() {
                        fallback = Some(entry.path());
                    }
                    continue;
                }
                let candidate = if rel_dir.is_empty() { format!("/{name}") } else { format!("/{rel_dir}/{name}") };
                if suffix.as_ref().is_some_and(|s| candidate.ends_with(s)) {
                    return Some(entry.path());
                }
                if fallback.is_none() && suffix_lower.as_ref().is_some_and(|s| candidate.to_ascii_lowercase().ends_with(s)) {
                    fallback = Some(entry.path());
                }
            }
        }
    }
    fallback
}

/// Reads a workspace file for the in-app file viewer, rejecting paths outside `root` and capping size cleanly.
fn read_file(root: &Path, reference: &str) -> Answer<FileView> {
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
            // Also try stripping a leading folder-name prefix (e.g. `Umbratic/README.md`) or locating by basename/suffix.
            let root_name = canonical_root.file_name().map(|name| name.to_string_lossy().into_owned()).unwrap_or_default();
            let without_root = stripped.strip_prefix(&format!("{root_name}/")).map(|rest| join_normalized(&canonical_root, rest));
            if let Some(found) = without_root.filter(|path| path.exists()) {
                found
            } else if !stripped.split('/').any(|part| part == "..") {
                find_in_workspace(&canonical_root, stripped).unwrap_or(direct)
            } else {
                direct
            }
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

    let size = metadata.len();
    let mut handle = std::fs::File::open(&canonical_file).map_err(|_| format!("{cleaned} could not be opened."))?;
    let mut bytes = Vec::with_capacity((size as usize).min(MAX_FILE_BYTES + 1));
    handle.by_ref().take((MAX_FILE_BYTES + 1) as u64).read_to_end(&mut bytes).map_err(|_| format!("{cleaned} could not be read."))?;

    let relative_path = canonical_file
        .strip_prefix(&canonical_root)
        .map(|rel| rel.components().map(|c| c.as_os_str().to_string_lossy()).collect::<Vec<_>>().join("/"))
        .unwrap_or_else(|_| cleaned.to_owned());
    let name = canonical_file.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_else(|| relative_path.clone());
    let full_path = canonical_file.display().to_string();

    let binary = bytes[..bytes.len().min(8192)].contains(&0);
    if binary {
        return Ok(FileView { path: full_path, relative_path, name, content: String::new(), lines: 0, truncated: false, binary: true, size });
    }

    let truncated = bytes.len() > MAX_FILE_BYTES;
    if truncated {
        bytes.truncate(MAX_FILE_BYTES);
    }
    // Single-pass CR/CRLF normalization only when `\r` is present; otherwise take UTF-8 ownership with zero copies.
    if bytes.contains(&b'\r') {
        let mut out = Vec::with_capacity(bytes.len());
        let mut i = 0;
        while i < bytes.len() {
            if bytes[i] == b'\r' {
                out.push(b'\n');
                if i + 1 < bytes.len() && bytes[i + 1] == b'\n' {
                    i += 2;
                } else {
                    i += 1;
                }
            } else {
                out.push(bytes[i]);
                i += 1;
            }
        }
        bytes = out;
    }
    let content = match String::from_utf8(bytes) {
        Ok(text) => text,
        Err(err) => String::from_utf8_lossy(err.as_bytes()).into_owned(),
    };
    let lines = if content.is_empty() { 0 } else { content.as_bytes().iter().filter(|&&b| b == b'\n').count() + 1 };
    Ok(FileView { path: full_path, relative_path, name, content, lines, truncated, binary: false, size })
}

#[cfg(test)]
mod tests {
    use std::time::{Duration, Instant};

    use serde_json::{json, Value};

    use super::{held, read_file, sign_in_signals, strip_line_suffix, Engine, Kept, SignInSignal, MAX_FILE_BYTES};
    use crate::model::{Access, Extensions, ProviderId, Skill, TeamChoice, DEFAULT};
    use crate::providers::extensions;
    use crate::store::random_id;

    #[test]
    fn sign_in_detects_link_and_prompt_without_newline() {
        let mut buffer = String::from(
            "Opening browser to sign in...\nIf the browser didn't open, visit:\n\x1b[4mhttps://claude.ai/oauth/authorize?code=1\x1b[0m\nPaste code here if prompted > ",
        );
        let signals = sign_in_signals(&mut buffer, false);
        assert_eq!(signals, vec![SignInSignal::Link("https://claude.ai/oauth/authorize?code=1".to_owned()), SignInSignal::NeedsCode]);
    }

    #[test]
    fn sign_in_detects_device_verification_codes_without_prompting_for_paste() {
        let mut grok = String::from(
            "Open this URL in your browser to approve:\nhttps://accounts.x.ai/device?user_code=S9EB-SX49\nMake sure your browser shows this code.\n  \x1b[1mS9EB-SX49\x1b[0m\n",
        );
        assert_eq!(
            sign_in_signals(&mut grok, false),
            vec![
                SignInSignal::Link("https://accounts.x.ai/device?user_code=S9EB-SX49".to_owned()),
                SignInSignal::DeviceCode("S9EB-SX49".to_owned()),
                SignInSignal::DeviceCode("S9EB-SX49".to_owned()),
            ]
        );

        let mut labelled = String::from("Enter the code: ABCD-1234\nVerification code: 482910\n");
        assert_eq!(
            sign_in_signals(&mut labelled, false),
            vec![SignInSignal::DeviceCode("ABCD-1234".to_owned()), SignInSignal::DeviceCode("482910".to_owned())]
        );

        let mut noise = String::from("UTF-8\nSHA-256\nCTRL-C\nOpening BROWSER now...\n");
        assert_eq!(sign_in_signals(&mut noise, false), vec![]);
    }

    #[test]
    fn strip_line_suffix_handles_colon_hash_and_windows_drive() {
        assert_eq!(strip_line_suffix("src/engine.rs:120"), "src/engine.rs");
        assert_eq!(strip_line_suffix("src/engine.rs:120:8"), "src/engine.rs");
        assert_eq!(strip_line_suffix("App.tsx#L42-L55"), "App.tsx");
        assert_eq!(strip_line_suffix("C:\\repo\\App.tsx:10"), "C:\\repo\\App.tsx");
    }

    #[test]
    fn read_file_resolves_workspace_files_and_blocks_escapes() {
        let root = std::env::temp_dir().join(format!("umbratic-file-view-{}", random_id(6)));
        let nested = root.join("packages/app/src");
        let outside = root.parent().unwrap().join(format!("umbratic-outside-{}.txt", random_id(6)));
        std::fs::create_dir_all(&nested).unwrap();
        std::fs::write(nested.join("App.tsx"), "line 1\r\nline 2\r\nline 3").unwrap();
        std::fs::write(root.join("icon.bin"), [0u8, 1, 2, 3]).unwrap();
        std::fs::write(root.join("big.txt"), vec![b'a'; MAX_FILE_BYTES + 128]).unwrap();
        std::fs::write(&outside, "secret").unwrap();

        let direct = read_file(&root, "packages/app/src/App.tsx:2").unwrap();
        assert_eq!(direct.relative_path, "packages/app/src/App.tsx");
        assert_eq!(direct.name, "App.tsx");
        assert_eq!(direct.content, "line 1\nline 2\nline 3");
        assert_eq!(direct.lines, 3);
        assert!(!direct.binary && !direct.truncated);

        let by_name = read_file(&root, "App.tsx#L1-L2").unwrap();
        assert_eq!(by_name.relative_path, "packages/app/src/App.tsx");

        let binary = read_file(&root, "icon.bin").unwrap();
        assert!(binary.binary);
        assert!(binary.content.is_empty());

        let big = read_file(&root, "big.txt").unwrap();
        assert!(big.truncated);
        assert_eq!(big.content.len(), MAX_FILE_BYTES);

        let escape_rel = format!("../{}", outside.file_name().unwrap().to_string_lossy());
        assert!(read_file(&root, &escape_rel).is_err());
        assert!(read_file(&root, &outside.display().to_string()).is_err());
        assert!(read_file(&root, "packages/app").is_err());

        let _ = std::fs::remove_dir_all(&root);
        let _ = std::fs::remove_file(&outside);
    }

    fn sample_listed(skill_name: &str) -> extensions::Listed {
        extensions::Listed {
            shown: Extensions {
                provider: ProviderId::Claude,
                plugins: Vec::new(),
                offered: 0,
                plugins_error: None,
                connectors: Vec::new(),
                connectors_error: None,
                skills: vec![Skill {
                    name: skill_name.to_owned(),
                    description: Some("Cached skill".to_owned()),
                    author: None,
                    link: None,
                    path: None,
                    content: None,
                    from: None,
                    kind: Some("skill".to_owned()),
                }],
                switches_plugins: true,
                switches_connectors: false,
            },
            plugins: Vec::new(),
        }
    }

    #[tokio::test]
    async fn extensions_uses_cache_cooldown_and_coalesces_in_flight_asking() {
        let data = tempfile::tempdir().unwrap();
        let engine = Engine::start(data.path(), false).unwrap();
        engine.ready().await;
        let mut events = engine.events();

        // Fresh cache hit: returns immediately, spawns no background refresh, emits no event.
        {
            let mut map = held(&engine.extensions);
            map.insert(
                ProviderId::Claude,
                Kept { listed: Some(sample_listed("cached-skill")), listed_at: Some(Instant::now()), manual_at: Some(Instant::now()), ..Kept::default() },
            );
        }
        let cached = engine.call("providers.extensions", &json!({"provider": "claude"})).await.unwrap();
        assert_eq!(cached["skills"][0]["name"], "cached-skill");
        assert!(events.try_recv().is_err());
        assert!(!held(&engine.extensions).get(&ProviderId::Claude).unwrap().asking);

        // Manual refresh within 8-second cooldown returns cached result without calling CLI.
        let throttled = engine.call("providers.extensions", &json!({"provider": "claude", "refresh": true})).await.unwrap();
        assert_eq!(throttled["skills"][0]["name"], "cached-skill");
        assert!(events.try_recv().is_err());

        // In-flight startup preload (`asking == true`, `listed == None`) coalesces concurrent callers via `Notify`.
        let done = {
            let mut map = held(&engine.extensions);
            let kept = map.entry(ProviderId::Codex).or_default();
            kept.listed = None;
            kept.listed_at = None;
            kept.asking = true;
            kept.done.clone()
        };
        let caller = {
            let engine = engine.clone();
            tokio::spawn(async move { engine.call("providers.extensions", &json!({"provider": "codex"})).await })
        };
        tokio::time::sleep(Duration::from_millis(25)).await;
        assert!(!caller.is_finished(), "caller should wait for in-flight asking rather than spawning a duplicate CLI scan");

        {
            let mut map = held(&engine.extensions);
            let kept = map.entry(ProviderId::Codex).or_default();
            let mut listed = sample_listed("preloaded-skill");
            listed.shown.provider = ProviderId::Codex;
            kept.listed = Some(listed);
            kept.listed_at = Some(Instant::now());
            kept.asking = false;
            done.notify_waiters();
        }
        let res = tokio::time::timeout(Duration::from_secs(1), caller).await.unwrap().unwrap().unwrap();
        assert_eq!(res["skills"][0]["name"], "preloaded-skill");
    }

    #[tokio::test]
    async fn workstreams_create_and_set_team_emit_single_snapshot() {
        let scratch = tempfile::tempdir().unwrap();
        let data = scratch.path().join("data");
        let project = scratch.path().join("project");
        std::fs::create_dir_all(&project).unwrap();
        let engine = Engine::start(&data, false).unwrap();
        engine.ready().await;

        engine.call("folders.add", &json!({"path": project})).await.unwrap();
        let snap = engine.call("snapshot", &json!({})).await.unwrap();
        let folder_id = snap["folders"][0]["id"].as_str().unwrap().to_owned();
        let mut events = engine.events();

        let created = engine.call("workstreams.create", &json!({"folderId": folder_id, "name": "Second"})).await.unwrap();
        let ev1: Value = serde_json::from_str(&events.try_recv().unwrap()).unwrap();
        assert_eq!(ev1["event"], "snapshot");
        assert!(events.try_recv().is_err(), "workstreams.create should emit only one snapshot event");
        assert!(ev1["data"]["workstreams"].as_array().unwrap().contains(&created));

        let id = created["id"].as_str().unwrap();
        let team = json!({
            "lead": {"provider": "claude", "model": "default", "effort": "default"},
            "workers": [{"provider": "claude", "model": "default", "effort": "default"}],
            "reviewer": null,
            "access": "read",
            "auto": null,
        });
        let updated = engine.call("workstreams.setTeam", &json!({"id": id, "team": team})).await.unwrap();
        let ev2: Value = serde_json::from_str(&events.try_recv().unwrap()).unwrap();
        assert_eq!(ev2["event"], "workstream");
        assert!(events.try_recv().is_err(), "workstreams.setTeam should emit only one workstream event");
        assert_eq!(ev2["data"], updated);

        let next_settings = engine.call("settings.set", &json!({"theme": "dark"})).await.unwrap();
        let ev3: Value = serde_json::from_str(&events.try_recv().unwrap()).unwrap();
        assert_eq!(ev3["event"], "settings");
        assert!(events.try_recv().is_err(), "settings.set should emit only one settings event");
        assert_eq!(ev3["data"], next_settings);
    }

    #[tokio::test]
    async fn custom_starts_with_one_worker_until_customized_and_handles_legacy_teams() {
        let scratch = tempfile::tempdir().unwrap();
        let data = scratch.path().join("data");
        let project = scratch.path().join("project");
        std::fs::create_dir_all(&project).unwrap();
        let engine = Engine::start(&data, false).unwrap();
        engine.ready().await;

        engine.call("folders.add", &json!({"path": project})).await.unwrap();
        let snap = engine.call("snapshot", &json!({})).await.unwrap();
        let id = snap["workstreams"][0]["id"].as_str().unwrap().to_owned();
        // Fresh Auto workstream has no saved custom seats yet.
        assert!(snap["workstreams"][0]["team"]["saved"].is_null());

        // Simulate a legacy pre-`customized` automatic workstream stored with 2 default workers.
        let legacy = TeamChoice {
            lead: crate::model::Seat { provider: ProviderId::Claude, model: DEFAULT.to_owned(), effort: DEFAULT.to_owned() },
            workers: vec![
                crate::model::Seat { provider: ProviderId::Claude, model: DEFAULT.to_owned(), effort: DEFAULT.to_owned() },
                crate::model::Seat { provider: ProviderId::Claude, model: DEFAULT.to_owned(), effort: DEFAULT.to_owned() },
            ],
            reviewer: Some(crate::model::Seat { provider: ProviderId::Claude, model: DEFAULT.to_owned(), effort: DEFAULT.to_owned() }),
            access: Access::Auto,
            mode: None,
            auto: Some(crate::model::Auto::default()),
            customized: false,
        };
        engine.store.set_team(&id, &legacy).unwrap();

        let worker_count = |ws: &Value| ws["team"]["agents"].as_array().unwrap().iter().filter(|a| a["role"] == "worker").count();

        // First switch Auto -> Custom starts with 1 worker even for legacy uncustomized teams.
        let dummy = json!({"provider": "claude", "model": "default", "effort": "default"});
        let first_custom = engine
            .call(
                "workstreams.setTeam",
                &json!({"id": id, "team": {"lead": dummy, "workers": [dummy, dummy, dummy], "reviewer": dummy, "access": "auto", "auto": null}}),
            )
            .await
            .unwrap();
        assert_eq!(worker_count(&first_custom), 1);

        // User adds two more workers in Custom (3 total).
        let custom_three = engine
            .call(
                "workstreams.setTeam",
                &json!({"id": id, "team": {"lead": dummy, "workers": [dummy, dummy, dummy], "reviewer": null, "access": "full", "auto": null}}),
            )
            .await
            .unwrap();
        assert_eq!(worker_count(&custom_three), 3);

        // Switch back to Auto: saved preview carries the 3 custom workers & null reviewer.
        let auto_again = engine
            .call(
                "workstreams.setTeam",
                &json!({"id": id, "team": {"lead": dummy, "workers": [dummy], "reviewer": dummy, "access": "full", "auto": {"lead": null, "workers": null, "reviewer": null, "speed": "balanced"}}}),
            )
            .await
            .unwrap();
        assert_eq!(auto_again["team"]["saved"]["workers"].as_array().unwrap().len(), 3);
        assert!(auto_again["team"]["saved"]["reviewer"].is_null());

        // Returning to Custom restores all 3 custom workers and null reviewer.
        let custom_again = engine
            .call(
                "workstreams.setTeam",
                &json!({"id": id, "team": {"lead": dummy, "workers": [dummy], "reviewer": dummy, "access": "full", "auto": null}}),
            )
            .await
            .unwrap();
        assert_eq!(worker_count(&custom_again), 3);
        assert!(custom_again["team"]["agents"].as_array().unwrap().iter().all(|a| a["role"] != "reviewer"));
    }

    #[tokio::test]
    async fn context_usage_resets_on_new_session_and_compact_requires_session() {
        let scratch = tempfile::tempdir().unwrap();
        let data = scratch.path().join("data");
        let project = scratch.path().join("project");
        std::fs::create_dir_all(&project).unwrap();
        let engine = Engine::start(&data, false).unwrap();
        engine.ready().await;

        engine.call("folders.add", &json!({"path": project})).await.unwrap();
        let snap = engine.call("snapshot", &json!({})).await.unwrap();
        let id = snap["workstreams"][0]["id"].as_str().unwrap().to_owned();
        let lead_provider: ProviderId = serde_json::from_value(snap["workstreams"][0]["team"]["agents"][0]["provider"].clone()).unwrap();
        let lead_model = snap["workstreams"][0]["team"]["agents"][0]["model"].as_str().unwrap().to_owned();

        // Snapshot populates initial lead context with a positive window and no session yet.
        let initial = &snap["workstreams"][0]["context"];
        assert!(initial["window"].as_u64().unwrap() > 0);
        assert_eq!(initial["used"], 0);
        assert_eq!(initial["hasSession"], false);

        // Compacting without an active lead session fails cleanly.
        assert!(engine.call("workstreams.compact", &json!({"id": id})).await.is_err());

        // Simulate an active lead session with live context usage and a pending handoff.
        engine.store.set_session(&id, crate::model::LEAD, lead_provider, Some("sess-1"), "").unwrap();
        engine.store.set_session(&id, "worker-1", lead_provider, Some("sess-w1"), "").unwrap();
        held(&engine.handoffs).insert(id.clone(), "Earlier summary".to_owned());
        engine.record_lead_usage(
            &id,
            &crate::model::Agent {
                handle: crate::model::LEAD.to_owned(),
                role: crate::model::Role::Lead,
                name: "Lead".to_owned(),
                provider: lead_provider,
                model: lead_model,
                effort: DEFAULT.to_owned(),
            },
            crate::providers::TurnUsage { context_tokens: 42_000, cached_tokens: 38_000, context_window: Some(200_000) },
        );

        let snap2 = engine.call("snapshot", &json!({})).await.unwrap();
        assert_eq!(snap2["workstreams"][0]["context"]["used"], 42_000);
        assert_eq!(snap2["workstreams"][0]["context"]["cached"], 38_000);
        assert_eq!(snap2["workstreams"][0]["context"]["hasSession"], true);

        // Starting a new session clears every agent's stored session, clears handoffs, resets context, and emits `context`.
        let mut events = engine.events();
        let reset = engine.call("workstreams.newSession", &json!({"id": id})).await.unwrap();
        assert_eq!(reset["used"], 0);
        assert_eq!(reset["cached"], 0);
        assert_eq!(reset["hasSession"], false);
        assert!(engine.store.session(&id, crate::model::LEAD, lead_provider).unwrap().is_none());
        assert!(engine.store.session(&id, "worker-1", lead_provider).unwrap().is_none());
        assert!(!held(&engine.handoffs).contains_key(&id));
        let ev: Value = serde_json::from_str(&events.try_recv().unwrap()).unwrap();
        assert_eq!(ev["event"], "context");
        assert_eq!(ev["data"]["workstreamId"], id);
        assert_eq!(ev["data"]["context"]["hasSession"], false);

        // Saved theme is readable immediately on startup for flash-free host window chrome.
        assert_eq!(engine.initial_theme(), crate::model::Theme::System);
        engine.call("settings.set", &json!({"theme": "dark"})).await.unwrap();
        assert_eq!(engine.initial_theme(), crate::model::Theme::Dark);
    }

    #[tokio::test]
    async fn removing_last_workstream_recreates_default() {
        let scratch = tempfile::tempdir().unwrap();
        let data = scratch.path().join("data");
        let project = scratch.path().join("project");
        std::fs::create_dir_all(&project).unwrap();
        let engine = Engine::start(&data, false).unwrap();
        engine.ready().await;

        let folder = engine.call("folders.add", &json!({"path": project})).await.unwrap();
        let folder_id = folder["id"].as_str().unwrap().to_owned();
        let snap1 = engine.call("snapshot", &json!({})).await.unwrap();
        let first_id = snap1["workstreams"][0]["id"].as_str().unwrap().to_owned();
        assert_eq!(snap1["workstreams"][0]["name"], "Default");

        // Remove the only workstream: a fresh "Default" workstream is created immediately so the folder is never empty.
        engine.call("workstreams.remove", &json!({"id": first_id})).await.unwrap();
        let snap2 = engine.call("snapshot", &json!({})).await.unwrap();
        let in_folder: Vec<&Value> = snap2["workstreams"].as_array().unwrap().iter().filter(|w| w["folderId"] == folder_id).collect();
        assert_eq!(in_folder.len(), 1);
        assert_eq!(in_folder[0]["name"], "Default");
        assert_ne!(in_folder[0]["id"], first_id);
    }

    /// What opens with the handle of a subagent at work is that subagent's to read, once; anything else is the lead's.
    #[tokio::test]
    async fn a_message_that_opens_with_a_working_subagents_handle_is_for_it() {
        let scratch = tempfile::tempdir().unwrap();
        let project = scratch.path().join("project");
        std::fs::create_dir_all(&project).unwrap();
        let engine = Engine::start(&scratch.path().join("data"), false).unwrap();
        engine.ready().await;
        engine.call("folders.add", &json!({"path": project})).await.unwrap();
        let snap = engine.call("snapshot", &json!({})).await.unwrap();
        let id = snap["workstreams"][0]["id"].as_str().unwrap().to_owned();
        held(&engine.runs).insert(
            id.clone(),
            super::Run {
                id: "r1".to_owned(),
                task: tokio::spawn(async {}),
                waiting: Vec::new(),
                live: None,
                steered: Vec::new(),
                asked: [("subagent-1".to_owned(), Vec::new())].into(),
                steer: std::sync::Arc::new(tokio::sync::Notify::new()),
                cancel: std::sync::Arc::new(tokio::sync::Notify::new()),
                pending_team: None,
            },
        );

        let to_it = engine.send(&id, "@Subagent-1, use blue instead", &[]).unwrap();
        assert_eq!(to_it.to, ["subagent-1"]);
        assert!(to_it.main);
        // One that is not at work, and one that is only spoken of, leave the message with the lead.
        assert_eq!(engine.send(&id, "@subagent-2 use red", &[]).unwrap().to, ["lead"]);
        assert_eq!(engine.send(&id, "What is @subagent-1 doing?", &[]).unwrap().to, ["lead"]);
        assert_eq!(held(&engine.runs)[&id].waiting.len(), 2);

        // Another run's subagent of the same name reads nothing of it.
        assert!(engine.asked(&id, "r0", "subagent-1").is_empty());
        let read = engine.asked(&id, "r1", "subagent-1");
        assert_eq!(read.iter().map(|(body, _)| body.as_str()).collect::<Vec<_>>(), ["@Subagent-1, use blue instead"]);
        // With nothing more to read it stops listening: the next one is the lead's.
        assert!(engine.asked(&id, "r1", "subagent-1").is_empty());
        assert_eq!(engine.send(&id, "@subagent-1 and add a test", &[]).unwrap().to, ["lead"]);
        assert_eq!(held(&engine.runs)[&id].waiting.len(), 3);
    }

    /// A workstream's changes are for the branch its folder is on. Found on another than the card names, the folder
    /// is asked about again with that branch named, and applying leaves it on that branch.
    #[tokio::test]
    async fn changes_go_to_the_branch_the_folder_is_on() {
        use crate::model::{Landing, LandingStatus};

        let scratch = tempfile::tempdir().unwrap();
        let project = scratch.path().join("project");
        std::fs::create_dir_all(&project).unwrap();
        let engine = Engine::start(&scratch.path().join("data"), false).unwrap();
        engine.ready().await;
        let paths = engine.paths();
        let git = |args: &'static [&'static str]| {
            let project = &project;
            async move {
                let out = paths.git(project, args).await.unwrap();
                assert!(out.success, "git {args:?}: {}", out.stderr);
                out.stdout.trim().to_owned()
            }
        };
        git(&["init", "-b", "main"]).await;
        git(&["config", "user.name", "Tester"]).await;
        git(&["config", "user.email", "tester@example.com"]).await;
        git(&["config", "core.autocrlf", "false"]).await;
        std::fs::write(project.join("notes.txt"), "Notes\n").unwrap();
        git(&["add", "."]).await;
        git(&["commit", "--no-verify", "-m", "initial"]).await;
        let main = git(&["rev-parse", "main"]).await;
        // The team's work on its own branch, and the folder since moved from main to a branch of the person's.
        git(&["checkout", "-b", "umbratic/default"]).await;
        std::fs::write(project.join("notes.txt"), "Notes\nhello\n").unwrap();
        git(&["commit", "--no-verify", "-am", "work"]).await;
        git(&["checkout", "-b", "feature/next", "main"]).await;

        engine.call("folders.add", &json!({"path": project})).await.unwrap();
        let snap = engine.call("snapshot", &json!({})).await.unwrap();
        let id = snap["workstreams"][0]["id"].as_str().unwrap().to_owned();
        engine.store.set_workstream_git(&id, "umbratic/default", "main", &main).unwrap();
        let landing = Landing {
            status: LandingStatus::Ready,
            run_id: "r1".to_owned(),
            branch: "umbratic/default".to_owned(),
            base_branch: "main".to_owned(),
            remote_label: None,
            files_changed: 1,
            insertions: 1,
            deletions: 0,
            error: None,
        };
        engine.store.set_workstream_landing(&id, Some(&landing)).unwrap();

        let asked = engine.call("workstreams.land", &json!({"id": id, "action": "apply"})).await.unwrap();
        assert_eq!(asked["landing"]["status"], "ready");
        assert_eq!(asked["landing"]["baseBranch"], "feature/next");
        assert_eq!(asked["landing"]["error"], "Your folder is on feature/next now, not on main.");
        assert_eq!(std::fs::read_to_string(project.join("notes.txt")).unwrap(), "Notes\n");

        let applied = engine.call("workstreams.land", &json!({"id": id, "action": "apply"})).await.unwrap();
        assert_eq!(applied["landing"]["status"], "appliedLocal");
        assert_eq!(applied["landing"]["baseBranch"], "feature/next");
        assert_eq!(applied["landing"]["error"], Value::Null);
        assert_eq!(std::fs::read_to_string(project.join("notes.txt")).unwrap(), "Notes\nhello\n");
        assert_eq!(git(&["symbolic-ref", "--short", "HEAD"]).await, "feature/next");
        assert_eq!(git(&["rev-parse", "main"]).await, main);
        assert_eq!(engine.store.workstream(&id).unwrap().base_branch.as_deref(), Some("feature/next"));
    }

    /// With messages queued, what is written during a run wakes nobody and is not taken by the work under way: it is
    /// there when the run has its answer.
    #[tokio::test]
    async fn a_queued_message_waits_for_the_runs_answer() {
        let scratch = tempfile::tempdir().unwrap();
        let project = scratch.path().join("project");
        std::fs::create_dir_all(&project).unwrap();
        let engine = Engine::start(&scratch.path().join("data"), false).unwrap();
        engine.ready().await;
        engine.call("folders.add", &json!({"path": project})).await.unwrap();
        let snap = engine.call("snapshot", &json!({})).await.unwrap();
        let id = snap["workstreams"][0]["id"].as_str().unwrap().to_owned();
        let steer = std::sync::Arc::new(tokio::sync::Notify::new());
        held(&engine.runs).insert(
            id.clone(),
            super::Run {
                id: "r1".to_owned(),
                task: tokio::spawn(async {}),
                waiting: Vec::new(),
                live: None,
                steered: Vec::new(),
                asked: Default::default(),
                steer: steer.clone(),
                cancel: std::sync::Arc::new(tokio::sync::Notify::new()),
                pending_team: None,
            },
        );
        let woken = || async { tokio::time::timeout(std::time::Duration::from_millis(20), steer.notified()).await.is_ok() };

        // As it comes, a message steers: the lead is woken and reads it with the work under way.
        engine.send(&id, "use blue", &[]).unwrap();
        assert!(woken().await);
        assert_eq!(engine.take_waiting(&id).len(), 1);

        assert_eq!(engine.call("settings.set", &json!({"queueMessages": true})).await.unwrap()["queueMessages"], true);
        engine.send(&id, "and then add a test", &[]).unwrap();
        assert!(!woken().await);
        assert!(engine.take_waiting(&id).is_empty());
        let left = engine.finish(&id);
        assert_eq!(left.0.iter().map(|(body, _)| body.as_str()).collect::<Vec<_>>(), ["and then add a test"]);
    }

    #[tokio::test]
    async fn set_team_refuses_active_run_and_allows_after_run_ends() {
        let scratch = tempfile::tempdir().unwrap();
        let data = scratch.path().join("data");
        let project = scratch.path().join("project");
        std::fs::create_dir_all(&project).unwrap();
        let engine = Engine::start(&data, false).unwrap();
        engine.ready().await;

        // Mark all four CLIs signed in so Auto seating can place the reviewer on any chosen CLI.
        for provider in held(&engine.providers).iter_mut() {
            provider.signed_in = true;
        }

        engine.call("folders.add", &json!({"path": project})).await.unwrap();
        let snap = engine.call("snapshot", &json!({})).await.unwrap();
        let id = snap["workstreams"][0]["id"].as_str().unwrap().to_owned();

        // Seed chat messages, a lead session, and a finished run the way a real chat would.
        engine
            .store
            .post(crate::store::Draft {
                workstream_id: &id,
                run_id: "r1",
                from: crate::model::USER,
                to: vec![crate::model::LEAD.to_owned()],
                kind: crate::model::MessageKind::Message,
                main: true,
                body: "Hello",
                verdict: None,
                author: None,
                images: Vec::new(),
            })
            .unwrap();
        engine
            .store
            .post(crate::store::Draft {
                workstream_id: &id,
                run_id: "r1",
                from: crate::model::LEAD,
                to: vec![crate::model::USER.to_owned()],
                kind: crate::model::MessageKind::Message,
                main: true,
                body: "Done.",
                verdict: None,
                author: None,
                images: Vec::new(),
            })
            .unwrap();
        engine.store.set_session(&id, crate::model::LEAD, ProviderId::Claude, Some("sess-1"), "r1").unwrap();

        let dummy = json!({"provider": "claude", "model": "default", "effort": "default"});
        let next_team = json!({
            "lead": dummy,
            "workers": [dummy],
            "reviewer": dummy,
            "access": "full",
            "auto": {"lead": null, "workers": null, "reviewer": "grok", "speed": "thorough"},
        });

        // While a run is active on the workstream, changing team settings queues it as pending without changing the active team.
        let task = tokio::spawn(async {});
        held(&engine.runs).insert(
            id.clone(),
            super::Run {
                id: "r1".to_owned(),
                task,
                waiting: Vec::new(),
                live: None,
                steered: Vec::new(),
                asked: Default::default(),
                steer: std::sync::Arc::new(tokio::sync::Notify::new()),
                cancel: std::sync::Arc::new(tokio::sync::Notify::new()),
                pending_team: None,
            },
        );
        let queued = engine.call("workstreams.setTeam", &json!({"id": id, "team": next_team})).await.unwrap();
        assert_eq!(queued["working"], true);
        assert_eq!(queued["team"]["access"], "auto");
        assert_eq!(queued["pendingTeam"]["access"], "full");
        assert_eq!(queued["pendingTeam"]["auto"]["reviewer"], "grok");
        assert_eq!(queued["pendingTeam"]["auto"]["speed"], "thorough");

        // Once the run finishes via `finish()`, the pending team is applied and `pendingTeam` clears.
        assert!(engine.finish(&id).0.is_empty());
        let after = engine.call("snapshot", &json!({})).await.unwrap();
        let ws = after["workstreams"].as_array().unwrap().iter().find(|w| w["id"] == id).unwrap();
        assert_eq!(ws["working"], false);
        assert!(ws.get("pendingTeam").is_none());
        assert_eq!(ws["team"]["access"], "full");
        assert_eq!(ws["team"]["auto"]["reviewer"], "grok");
        assert_eq!(ws["team"]["auto"]["speed"], "thorough");
        let reviewer = ws["team"]["agents"].as_array().unwrap().iter().find(|a| a["role"] == "reviewer").unwrap();
        assert_eq!(reviewer["provider"], "grok");
    }

    #[tokio::test]
    async fn set_team_locked_while_working_and_repairs_legacy_auto_workers() {
        let scratch = tempfile::tempdir().unwrap();
        let data = scratch.path().join("data");
        let project = scratch.path().join("project");
        std::fs::create_dir_all(&project).unwrap();
        let engine = Engine::start(&data, false).unwrap();
        engine.ready().await;

        engine.call("folders.add", &json!({"path": project})).await.unwrap();
        let snap = engine.call("snapshot", &json!({})).await.unwrap();
        let id = snap["workstreams"][0]["id"].as_str().unwrap().to_owned();

        // Simulate a legacy Auto row with an empty backup workers list: Auto speed/CLI & Access edits must still work.
        let legacy = TeamChoice {
            lead: crate::model::Seat { provider: ProviderId::Claude, model: DEFAULT.to_owned(), effort: DEFAULT.to_owned() },
            workers: Vec::new(),
            reviewer: None,
            access: Access::Auto,
            mode: None,
            auto: Some(crate::model::Auto::default()),
            customized: false,
        };
        engine.store.set_team(&id, &legacy).unwrap();

        let dummy = json!({"provider": "claude", "model": "default", "effort": "default"});
        let edited = engine
            .call(
                "workstreams.setTeam",
                &json!({"id": id, "team": {"lead": dummy, "workers": [dummy], "reviewer": null, "access": "full", "auto": {"lead": "codex", "workers": null, "reviewer": null, "speed": "thorough"}}}),
            )
            .await
            .unwrap();
        assert_eq!(edited["team"]["access"], "full");
        assert_eq!(edited["team"]["auto"]["speed"], "thorough");
        assert_eq!(edited["team"]["auto"]["lead"], "codex");

        // While the workstream has an active run, editing team/access succeeds as a pending team and applies when the run ends.
        let cancel = super::Arc::new(super::Notify::new());
        let wait = cancel.clone();
        let handle = tokio::spawn(async move { wait.notified().await });
        held(&engine.runs).insert(
            id.clone(),
            super::Run { id: "run-1".to_owned(), task: handle, waiting: Vec::new(), live: None, steered: Vec::new(), asked: Default::default(), steer: super::Arc::new(super::Notify::new()), cancel: cancel.clone(), pending_team: None },
        );
        let queued = engine
            .call(
                "workstreams.setTeam",
                &json!({"id": id, "team": {"lead": dummy, "workers": [dummy], "reviewer": null, "access": "read", "auto": {"lead": "codex", "workers": null, "reviewer": null, "speed": "fast"}}}),
            )
            .await
            .unwrap();
        assert_eq!(queued["team"]["access"], "full");
        assert_eq!(queued["team"]["auto"]["speed"], "thorough");
        assert_eq!(queued["pendingTeam"]["access"], "read");
        assert_eq!(queued["pendingTeam"]["auto"]["speed"], "fast");

        assert!(engine.finish(&id).0.is_empty());
        cancel.notify_waiters();
        let after = engine.call("snapshot", &json!({})).await.unwrap();
        let ws = after["workstreams"].as_array().unwrap().iter().find(|w| w["id"] == id).unwrap();
        assert_eq!(ws["team"]["access"], "read");
        assert_eq!(ws["team"]["auto"]["speed"], "fast");
        assert!(ws.get("pendingTeam").is_none());
    }

    #[tokio::test]
    async fn pending_team_preserves_sessions_last_edit_wins_and_applies_on_finish_stop_and_invalid() {
        let scratch = tempfile::tempdir().unwrap();
        let data = scratch.path().join("data");
        let project = scratch.path().join("project");
        std::fs::create_dir_all(&project).unwrap();
        let engine = Engine::start(&data, false).unwrap();
        engine.ready().await;
        for provider in held(&engine.providers).iter_mut() {
            provider.signed_in = true;
        }
        engine.call("folders.add", &json!({"path": project})).await.unwrap();
        let snap = engine.call("snapshot", &json!({})).await.unwrap();
        let id = snap["workstreams"][0]["id"].as_str().unwrap().to_owned();

        // Seed a session, handoff, and context on the active Auto team.
        let lead_provider: ProviderId = serde_json::from_value(snap["workstreams"][0]["team"]["agents"][0]["provider"].clone()).unwrap();
        engine.store.set_session(&id, crate::model::LEAD, lead_provider, Some("sess-1"), "r1").unwrap();
        held(&engine.handoffs).insert(id.clone(), "handoff".to_owned());
        held(&engine.contexts).insert(
            id.clone(),
            super::KeptContext {
                provider: lead_provider,
                model: "default".to_owned(),
                usage: crate::model::ContextUsage { used: 100, window: 200_000, cached: 0, compacting: false, has_session: true },
            },
        );

        let dummy = json!({"provider": "claude", "model": "default", "effort": "default"});
        let codex = json!({"provider": "codex", "model": "default", "effort": "default"});
        let cancel = super::Arc::new(super::Notify::new());
        let wait = cancel.clone();
        held(&engine.runs).insert(
            id.clone(),
            super::Run { id: "r1".to_owned(), task: tokio::spawn(async move { wait.notified().await }), waiting: Vec::new(), live: None, steered: Vec::new(), asked: Default::default(), steer: super::Arc::new(super::Notify::new()), cancel: cancel.clone(), pending_team: None },
        );

        // 1. Multiple edits during a run: Auto -> Custom (adds worker) -> Direct.
        // Running team, sessions, handoff, and context must remain intact while the run is active.
        let first = engine
            .call("workstreams.setTeam", &json!({"id": id, "team": {"lead": dummy, "workers": [dummy], "reviewer": dummy, "access": "auto", "auto": null, "mode": "custom"}}))
            .await
            .unwrap();
        assert_eq!(first["team"]["mode"], "auto");
        assert_eq!(first["pendingTeam"]["mode"], "custom");

        let second = engine
            .call("workstreams.setTeam", &json!({"id": id, "team": {"lead": dummy, "workers": [dummy, codex], "reviewer": null, "access": "full", "auto": null, "mode": "custom"}}))
            .await
            .unwrap();
        assert_eq!(second["pendingTeam"]["agents"].as_array().unwrap().iter().filter(|a| a["role"] == "worker").count(), 2);

        let third = engine
            .call("workstreams.setTeam", &json!({"id": id, "team": {"lead": codex, "workers": [dummy, codex], "reviewer": null, "access": "read", "auto": null, "mode": "direct"}}))
            .await
            .unwrap();
        assert_eq!(third["team"]["mode"], "auto");
        assert_eq!(third["pendingTeam"]["mode"], "direct");
        assert_eq!(third["pendingTeam"]["agents"][0]["provider"], "codex");
        assert_eq!(third["pendingTeam"]["access"], "read");
        assert!(engine.store.has_session(&id, crate::model::LEAD, lead_provider).unwrap());
        assert!(held(&engine.handoffs).contains_key(&id));
        assert!(held(&engine.contexts).contains_key(&id));

        // 2. When the run ends, the last change wins, sessions/handoff/context clear for Direct, and workstream broadcasts.
        assert!(engine.finish(&id).0.is_empty());
        cancel.notify_waiters();
        let ended = engine.call("snapshot", &json!({})).await.unwrap();
        let ws_ended = ended["workstreams"].as_array().unwrap().iter().find(|w| w["id"] == id).unwrap();
        assert_eq!(ws_ended["working"], false);
        assert_eq!(ws_ended["team"]["mode"], "direct");
        assert_eq!(ws_ended["team"]["agents"][0]["provider"], "codex");
        assert_eq!(ws_ended["team"]["access"], "read");
        assert!(ws_ended.get("pendingTeam").is_none());
        assert!(!engine.store.has_session(&id, crate::model::LEAD, lead_provider).unwrap());
        assert!(!held(&engine.handoffs).contains_key(&id));
        assert!(!held(&engine.contexts).contains_key(&id));
        // Saved custom seats from edit 2 were preserved even through Direct!
        assert_eq!(engine.store.workstream(&id).unwrap().team.workers.len(), 2);

        // 3. Stop also applies the pending team (after posting STOPPED with the running team's lead).
        let cancel2 = super::Arc::new(super::Notify::new());
        let wait2 = cancel2.clone();
        held(&engine.runs).insert(
            id.clone(),
            super::Run { id: "r2".to_owned(), task: tokio::spawn(async move { wait2.notified().await }), waiting: Vec::new(), live: None, steered: Vec::new(), asked: Default::default(), steer: super::Arc::new(super::Notify::new()), cancel: cancel2.clone(), pending_team: None },
        );
        engine
            .call("workstreams.setTeam", &json!({"id": id, "team": {"lead": dummy, "workers": [dummy], "reviewer": dummy, "access": "full", "auto": {"lead": "claude", "workers": null, "reviewer": null, "speed": "fast"}, "mode": "auto"}}))
            .await
            .unwrap();
        engine.stop(&id, true).await;
        let after_stop = engine.call("snapshot", &json!({})).await.unwrap();
        let ws_stop = after_stop["workstreams"].as_array().unwrap().iter().find(|w| w["id"] == id).unwrap();
        assert_eq!(ws_stop["working"], false);
        assert_eq!(ws_stop["team"]["mode"], "auto");
        assert_eq!(ws_stop["team"]["access"], "full");
        assert_eq!(ws_stop["team"]["auto"]["speed"], "fast");
        assert!(ws_stop.get("pendingTeam").is_none());

        // 4. An invalid pending team at finish keeps the old team and does not crash.
        held(&engine.runs).insert(
            id.clone(),
            super::Run {
                id: "r3".to_owned(),
                task: tokio::spawn(async {}),
                waiting: Vec::new(),
                live: None,
                steered: Vec::new(),
                asked: Default::default(),
                steer: super::Arc::new(super::Notify::new()),
                cancel: super::Arc::new(super::Notify::new()),
                pending_team: Some(TeamChoice {
                    lead: crate::model::Seat { provider: ProviderId::Claude, model: DEFAULT.to_owned(), effort: DEFAULT.to_owned() },
                    workers: Vec::new(),
                    reviewer: None,
                    access: Access::Read,
                    auto: None,
                    mode: Some(crate::model::TeamMode::Custom),
                    customized: true,
                }),
            },
        );
        assert!(engine.finish(&id).0.is_empty());
        let after_invalid = engine.call("snapshot", &json!({})).await.unwrap();
        let ws_invalid = after_invalid["workstreams"].as_array().unwrap().iter().find(|w| w["id"] == id).unwrap();
        assert_eq!(ws_invalid["working"], false);
        assert_eq!(ws_invalid["team"]["mode"], "auto");
        assert_eq!(ws_invalid["team"]["access"], "full");
        assert!(ws_invalid.get("pendingTeam").is_none());

        // 5. With a message queued, the run goes on: the pending team is applied, and `finish` says the run has to
        // go on as that team.
        assert_eq!(engine.call("settings.set", &json!({"queueMessages": true})).await.unwrap()["queueMessages"], true);
        held(&engine.runs).insert(
            id.clone(),
            super::Run {
                id: "r4".to_owned(),
                task: tokio::spawn(async {}),
                waiting: Vec::new(),
                live: None,
                steered: Vec::new(),
                asked: Default::default(),
                steer: super::Arc::new(super::Notify::new()),
                cancel: super::Arc::new(super::Notify::new()),
                pending_team: None,
            },
        );
        engine.send(&id, "next task", &[]).unwrap();
        engine
            .call("workstreams.setTeam", &json!({"id": id, "team": {"lead": codex, "workers": [dummy], "reviewer": null, "access": "read", "auto": null, "mode": "direct"}}))
            .await
            .unwrap();
        let (queued_waiting, restart) = engine.finish(&id);
        assert_eq!(queued_waiting.iter().map(|(body, _)| body.as_str()).collect::<Vec<_>>(), ["next task"]);
        assert!(restart);
        assert!(held(&engine.runs).get(&id).is_some_and(|run| run.id == "r4" && run.pending_team.is_none()));
        assert_eq!(engine.store.workstream(&id).unwrap().team.resolved_mode(), crate::model::TeamMode::Direct);

        // Without a pending team, a queued message is read by the same team.
        engine.send(&id, "one more", &[]).unwrap();
        let (queued_waiting, restart) = engine.finish(&id);
        assert_eq!(queued_waiting.len(), 1);
        assert!(!restart);
    }

    #[tokio::test]
    async fn browser_settings_global_and_per_cli_persist() {
        let scratch = tempfile::tempdir().unwrap();
        let data = scratch.path().join("data");
        let engine = Engine::start(&data, false).unwrap();
        engine.ready().await;

        let initial = engine.call("snapshot", &json!({})).await.unwrap();
        assert_eq!(
            initial["settings"]["browser"],
            json!({"enabled": false, "claude": true, "codex": true, "antigravity": true, "grok": true})
        );
        assert!(!data.join("playwright-mcp.json").exists());

        // Enabling browser access globally writes playwright-mcp.json inside the data folder.
        let enabled = engine.call("settings.set", &json!({"browser": {"enabled": true}})).await.unwrap();
        assert_eq!(
            enabled["browser"],
            json!({"enabled": true, "claude": true, "codex": true, "antigravity": true, "grok": true})
        );
        assert!(data.join("playwright-mcp.json").is_file());

        // Individual CLI switches persist independently and survive toggling global off and back on.
        let partial = engine.call("settings.set", &json!({"browser": {"codex": false, "grok": false}})).await.unwrap();
        assert_eq!(
            partial["browser"],
            json!({"enabled": true, "claude": true, "codex": false, "antigravity": true, "grok": false})
        );
        let disabled = engine.call("settings.set", &json!({"browser": {"enabled": false}})).await.unwrap();
        assert_eq!(
            disabled["browser"],
            json!({"enabled": false, "claude": true, "codex": false, "antigravity": true, "grok": false})
        );
    }

    #[tokio::test]
    async fn data_stays_in_data_folder_without_touching_workspace_or_writing_logs() {
        let scratch = tempfile::tempdir().unwrap();
        let data = scratch.path().join("data");
        let workspace = scratch.path().join("project");
        std::fs::create_dir_all(&workspace).unwrap();
        std::fs::write(workspace.join("README.txt"), "hello").unwrap();

        let engine = Engine::start(&data, false).unwrap();
        engine.ready().await;

        let folder = engine.call("folders.add", &json!({"path": workspace})).await.unwrap();
        let ws = engine.call("workstreams.create", &json!({"folderId": folder["id"], "name": "Audit"})).await.unwrap();
        engine.call("workstreams.open", &json!({"id": ws["id"]})).await.unwrap();
        engine.call("settings.set", &json!({"theme": "dark", "userName": "Tester"})).await.unwrap();

        // Workspace folder must contain only the pre-existing file — Umbratic never writes into workspace folders.
        let workspace_entries: Vec<String> = std::fs::read_dir(&workspace)
            .unwrap()
            .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        assert_eq!(workspace_entries, vec!["README.txt".to_owned()]);

        // Data folder must hold the SQLite database and never write log files.
        assert!(data.join("umbratic.sqlite").is_file());
        for entry in std::fs::read_dir(&data).unwrap() {
            let name = entry.unwrap().file_name().to_string_lossy().into_owned();
            assert!(!name.ends_with(".log"), "Unexpected log file in data folder: {name}");
        }
    }

    #[tokio::test]
    async fn disconnected_provider_keeps_was_connected_across_restarts() {
        let scratch = tempfile::tempdir().unwrap();
        let data = scratch.path().join("data");
        {
            let engine = Engine::start(&data, false).unwrap();
            engine.ready().await;
            let mut grok = held(&engine.providers).iter().find(|p| p.id == ProviderId::Grok).unwrap().clone();
            grok.installed = true;
            grok.signed_in = true;
            engine.found(grok.clone());
            let snap = engine.call("snapshot", &json!({})).await.unwrap();
            let entry = snap["providers"].as_array().unwrap().iter().find(|p| p["id"] == "grok").unwrap();
            assert_eq!(entry["signedIn"], true);
            assert_eq!(entry["wasConnected"], true);

            // Disconnecting keeps `wasConnected` true so the sidebar ring stays visible with a red dot.
            grok.signed_in = false;
            engine.found(grok);
            let snap = engine.call("snapshot", &json!({})).await.unwrap();
            let entry = snap["providers"].as_array().unwrap().iter().find(|p| p["id"] == "grok").unwrap();
            assert_eq!(entry["signedIn"], false);
            assert_eq!(entry["wasConnected"], true);
        }
        // Reloading from SQLite preserves `wasConnected` even if Grok starts disconnected.
        let reloaded = Engine::start(&data, false).unwrap();
        reloaded.ready().await;
        let snap = reloaded.call("snapshot", &json!({})).await.unwrap();
        let entry = snap["providers"].as_array().unwrap().iter().find(|p| p["id"] == "grok").unwrap();
        assert_eq!(entry["wasConnected"], true);
    }

    #[tokio::test]
    async fn expert_mode_preserves_behavior_and_isolation_follows_settings() {
        let scratch = tempfile::tempdir().unwrap();
        let data = scratch.path().join("data");
        let repo = scratch.path().join("repo");
        std::fs::create_dir_all(&repo).unwrap();
        std::fs::write(repo.join("note.txt"), "host copy\n").unwrap();

        let engine = Engine::start(&data, false).unwrap();
        engine.ready().await;

        let snap0 = engine.call("snapshot", &json!({})).await.unwrap();
        assert_eq!(snap0["settings"]["expert"], false);
        assert_eq!(snap0["settings"]["worktrees"], true);
        assert_eq!(snap0["settings"]["reviewCadence"], "completion");
        assert_eq!(snap0["settings"]["landingMode"], "ask");
        assert_eq!(snap0["settings"]["showContext"], false);

        let folder = engine.call("folders.add", &json!({"path": repo})).await.unwrap();
        let folder_id = folder["id"].as_str().unwrap().to_owned();
        let ws1 = engine.call("workstreams.create", &json!({"folderId": folder_id, "name": "Inherit"})).await.unwrap()["id"]
            .as_str()
            .unwrap()
            .to_owned();
        let ws2 = engine.call("workstreams.create", &json!({"folderId": folder_id, "name": "Explicit"})).await.unwrap()["id"]
            .as_str()
            .unwrap()
            .to_owned();

        // Populate saved sessions + a dummy team/ worktree file on ws1.
        let ws1_team = data.join("worktrees").join(&ws1).join("team");
        std::fs::create_dir_all(&ws1_team).unwrap();
        std::fs::write(ws1_team.join(".git"), "gitdir: /tmp/mock\n").unwrap();
        std::fs::write(ws1_team.join("note.txt"), "worktree copy\n").unwrap();
        engine.store.set_session(&ws1, crate::model::LEAD, ProviderId::Claude, Some("sess-ws1"), "r1").unwrap();
        engine.store.set_session(&ws2, crate::model::LEAD, ProviderId::Claude, Some("sess-ws2"), "r1").unwrap();

        // Enabling Expert mode changes zero behavior or active settings other than `expert`.
        let enabled = engine.call("settings.set", &json!({"expert": true})).await.unwrap();
        assert_eq!(enabled["expert"], true);
        assert_eq!(enabled["worktrees"], true);
        assert_eq!(enabled["reviewCadence"], "completion");
        assert_eq!(enabled["landingMode"], "ask");
        assert_eq!(enabled["showContext"], false);
        assert!(engine.store.has_session(&ws1, crate::model::LEAD, ProviderId::Claude).unwrap());

        // A workstream at work keeps its session when `Isolate workstreams` flips; every other one starts fresh.
        let cancel = super::Arc::new(super::Notify::new());
        let waiting = cancel.clone();
        let handle = tokio::spawn(async move { waiting.notified().await });
        held(&engine.runs).insert(
            ws2.clone(),
            super::Run { id: "run-iso".to_owned(), task: handle, waiting: Vec::new(), live: None, steered: Vec::new(), asked: Default::default(), steer: super::Arc::new(super::Notify::new()), cancel: cancel.clone(), pending_team: None },
        );
        let no_wt = engine.call("settings.set", &json!({"worktrees": false})).await.unwrap();
        assert_eq!(no_wt["worktrees"], false);
        assert!(!engine.store.has_session(&ws1, crate::model::LEAD, ProviderId::Claude).unwrap());
        assert!(engine.store.has_session(&ws2, crate::model::LEAD, ProviderId::Claude).unwrap());
        held(&engine.runs).remove(&ws2);
        cancel.notify_waiters();

        // Switched off, `files.read` goes to the folder itself, and no workstream carries a switch of its own.
        let read_host = engine
            .call("files.read", &json!({"folderId": folder_id, "path": "note.txt", "workstreamId": ws1}))
            .await
            .unwrap();
        assert_eq!(read_host["content"], "host copy\n");
        let snap = engine.call("snapshot", &json!({})).await.unwrap();
        assert!(snap["workstreams"].as_array().unwrap().iter().all(|ws| ws.get("isolated").is_none()));
        assert!(engine.call("workstreams.setIsolation", &json!({"id": ws1, "isolated": true})).await.is_err());
    }
}
