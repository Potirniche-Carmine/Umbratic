//! The engine itself: it answers the interface's requests and runs the teams.
//!
//! A channel's lead is its front desk. What reaches it (the person's messages, workers' reports, the person's replies
//! in a task's thread, a task that failed) waits in the channel's inbox, and the lead takes it all in its next turn,
//! one turn at a time. It answers the person itself, and hands work out with the tools Umbratic gives it over the MCP
//! bridge: a task runs in the background on a worker, in a thread of its own, and its report comes back to the lead's
//! inbox. Finishing a task brings its work into the channel's branch and, with a reviewer on the team, has it checked.
//! A DM's agent works alone, and spawns subagents over the same bridge.

use std::collections::{HashMap, HashSet, VecDeque};
use std::io::Read;
use std::ops::Deref;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicI64, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Condvar, Mutex, MutexGuard};
use std::time::{Duration, Instant};

use futures_util::future::join_all;
use serde::de::DeserializeOwned;
use serde::Serialize;
use serde_json::{json, Value};
use tokio::io::{AsyncBufReadExt, AsyncRead, AsyncReadExt, AsyncWriteExt};
use tokio::sync::{broadcast, mpsc, Notify};
use tokio::task::JoinHandle;

use crate::automations::{self, Schedule};
use crate::seating;
use crate::documents;
use crate::finder;
use crate::handoff;
use crate::model::{
    agents, Access, Activity, Agent, AskApp, Asking, Author, Automation, Browse, BrowseEntry, BrowserSettings, BrowserState, Busy, Channel, ChannelKind, ComputerSettings, ContextUsage, Extensions, FileView, Found,
    GitState,
    ImageAttachment, Landing, LandingAction, LandingStatus, Limit, Message, MessageImage, MessageKind, Project, Provider, ProviderId, Role, Seat, Seating,
    Settings, SkillText, Snapshot, Task, TaskLanding, TaskLandingStatus, TaskStatus, Team, TeamSetup, Theme, Verdict, Waiting, ANSWERS, AUTOMATION, DEFAULT, LEAD,
    REVIEWER, USER,
};
use crate::providers::{self, extensions, strip_ansi, Heard, McpCommand, Paths, Steering, Turn, TurnUsage};
use crate::skills;
use crate::store::{random_id, Draft, SeatState, Store, StoredChannel, StoredTask};
use crate::team;
use crate::worktrees::{self, ActiveWorktree, FolderBaseline, MergeOutcome};

const CURRENT: &str = "current";
const SETTINGS: &str = "settings";
/// The settings key the global team is kept under.
const TEAM: &str = "team";
const CONNECTED_PROVIDERS: &str = "connected_providers";
const PROVIDERS_CACHE: &str = "providers_cache";
const STILL_BUSY: &str = "Umbratic is still busy with that one.";
/// The longest the engine sleeps between looks at its automations. A computer's sleep stops the clock a wait is timed
/// on, so a run due meanwhile is found within this of waking.
const AUTOMATIONS_NAP: Duration = Duration::from_secs(60);
/// The tool named when an agent asks to use an app that is already open; the interface words the question by it.
const USE_APP: &str = "Use app";

/// How long the scheduler leaves an automation whose next time could not be saved.
const AUTOMATIONS_RETRY: Duration = Duration::from_secs(5);

/// Waits until `clock` says `at`, in milliseconds since 1970, looking at it at least every `nap`: a sleep does not
/// count the time the computer itself is asleep.
async fn until(at: i64, nap: Duration, clock: impl Fn() -> i64) {
    while let Some(left) = u64::try_from(at - clock()).ok().filter(|left| *left > 0) {
        tokio::time::sleep(Duration::from_millis(left).min(nap)).await;
    }
}
/// What a DM is called until its first message names it.
const NEW_CHAT: &str = "New chat";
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
/// How often the reviewer checks one task: after the second check it is finished with what is still open.
const REVIEW_ROUNDS: u32 = 2;
/// The longest prompt a task may be given, in characters (sized for self-contained context packs).
const MAX_TASK_PROMPT: usize = 40_000;
/// The most of a task's request a pull request's description holds.
const MAX_PR_BODY: usize = 4_000;
/// How long a CLI at its usage limit waits when it does not say when the limit resets.
const LIMIT_WAIT: i64 = 60 * 60 * 1000;
/// How long a task that is over stays on the Board, in milliseconds.
const BOARD_KEEPS: i64 = 7 * 24 * 60 * 60 * 1000;
/// The most tasks the Board is sent that are not over, and the most that are.
const BOARD_MOST: usize = 200;

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct OpenChannelResult {
    messages: Vec<Message>,
    has_more: bool,
    activity: Vec<Activity>,
    last: Vec<crate::model::Step>,
    tasks: Vec<Task>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct EarlierMessagesResult {
    messages: Vec<Message>,
    has_more: bool,
}

#[derive(Serialize)]
struct BoardResult {
    tasks: Vec<Task>,
}

/// Lead context-window tracking held in memory per channel, tagged with the lead's provider and model so switching
/// seats resets stale token counts cleanly.
#[derive(Clone)]
struct KeptContext {
    provider: ProviderId,
    model: String,
    usage: ContextUsage,
}

/// Payload metadata for `"stream"` broadcast events so connections can pace and delta-encode without re-parsing JSON.
#[derive(Clone, Debug)]
pub struct StreamUpdate {
    pub channel_id: String,
    pub handle: String,
    pub text: Arc<String>,
}

/// One serialized event broadcast to connected windows, with cheap metadata for per-socket filtering.
#[derive(Clone, Debug)]
pub struct BroadcastEvent {
    pub name: &'static str,
    pub line: Arc<String>,
    /// Present for events scoped to a single channel (such as `"stream"`), enabling zero-parse per-socket filtering.
    pub channel_id: Option<String>,
    /// Pacing subject for remote links (`snapshot`, `stream`, `activity`, `channel`, `context`), avoiding per-connection JSON parsing.
    pub subject: Option<String>,
    /// Present only for `"stream"` events.
    pub stream: Option<StreamUpdate>,
    /// Present only for `"step"` events: `(channel_id, run_id, handle)`.
    pub step: Option<(String, String, String)>,
    /// Present only for `"browserframe"` events: the watched browser session id.
    pub browser: Option<String>,
    /// Present only for `"computerframe"` events: the watched computer-use session id.
    pub computer: Option<String>,
}

/// Queue entry processed sequentially on `Engine`'s dedicated step-writer thread.
enum StepJob {
    Batch(Vec<crate::store::QueuedStep>),
    FlushAsync(tokio::sync::oneshot::Sender<()>),
    FlushSync(Arc<(Mutex<bool>, Condvar)>),
}

#[derive(Default)]
struct StepQueue {
    items: VecDeque<StepJob>,
    closed: bool,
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

/// Tracks which `(channel_id, run_id, handle)` agent logs connected windows currently have open.
/// Lets `emit_step` skip JSON serialization and broadcast channel traffic when nobody is watching that log.
#[derive(Default)]
struct StepWatchers {
    /// Total active server connections registered via `register_step_watcher`.
    registered: usize,
    /// Connections that have not sent `steps.watch` yet (legacy wildcard listeners).
    wildcard: usize,
    /// Active refcounts per watched `(channel_id, run_id, handle)`.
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

/// What time it is, in milliseconds since 1970: the system's clock, or a test's.
pub type Clock = Arc<dyn Fn() -> i64 + Send + Sync>;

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
    /// The run of each channel whose lead, or DM's agent, is at work.
    runs: Mutex<HashMap<String, Run>>,
    /// The worker of each task at work.
    workers: Mutex<HashMap<TaskKey, Worker>>,
    /// Background reviewer turns running after a worker seat was released.
    reviews: Mutex<HashMap<TaskKey, ActiveReview>>,
    /// Told whenever a team changes, so a review under way stops once its reviewer is turned off or changed.
    team_changed: Notify,
    /// What the agents' CLIs ask the person before they go on, by channel, oldest first: who asks, by handle and by
    /// name, and the question.
    asks: Mutex<HashMap<String, Vec<(String, String, providers::Asked)>>>,
    /// Kept "Always allow" rules, loaded once from SQLite and written through, newest first.
    approvals: Mutex<Vec<crate::store::StoredApproval>>,
    /// What a channel's lead reads in its next turn, of what happened while it was not at work.
    later: Mutex<HashMap<String, Vec<String>>>,
    /// By channel, the lead's last main message before the person asked for the work its tasks do now: what the person
    /// wrote after it is what the lead answers once the last task is back.
    asked_since: Mutex<HashMap<String, i64>>,
    /// What a writing task's folder held when it started, for its review, when the folder is not a git repository.
    baselines: Mutex<HashMap<TaskKey, FolderBaseline>>,
    /// What each working agent is doing.
    activity: Mutex<Vec<Activity>>,
    /// An agent takes one turn at a time: its CLI session is one conversation.
    turns: Mutex<HashMap<Member, Arc<tokio::sync::Mutex<()>>>>,
    jobs: Mutex<Jobs>,
    /// When each CLI was last asked for its limits, and whether an asking is waiting for its minute to pass.
    asked: Mutex<HashMap<ProviderId, (Option<Instant>, bool)>>,
    /// What each CLI last listed of its plugins, connectors and skills. In memory only, as the limits are: it is
    /// the CLI's to say again.
    extensions: Mutex<HashMap<ProviderId, Kept>>,
    /// Live context-window usage of each channel's lead CLI session, kept in memory only.
    contexts: Mutex<HashMap<String, KeptContext>>,
    /// Most recently observed context window per `(provider, model)` reported directly by a CLI, so new turns and
    /// channels start with the true capacity instead of jumping between fallback and reported windows.
    observed_windows: Mutex<HashMap<(ProviderId, String), u64>>,
    /// One-shot compaction summary to prepend to the lead's next fresh session (used when a CLI compacts by handoff).
    handoffs: Mutex<HashMap<String, String>>,
    /// Where Playwright keeps the browsers it downloads: Chromium among them.
    playwright_browsers: PathBuf,
    /// Cached installed-browser and downloaded-Chromium probe results so `snapshot()` skips disk `stat`s.
    browser_cache: Mutex<Option<(Vec<crate::model::Browser>, bool)>>,
    /// The app's own updater as this computer's window last told it (`updates.report`), for a paired computer to see
    /// and drive: the updater lives in the window's host, not in the engine.
    app_update: Mutex<Option<Value>>,
    /// Chromium's download.
    chromium: Mutex<crate::model::Download>,
    /// Loopback MCP bridge port (`127.0.0.1`), started lazily on the first Direct-mode run.
    bridge_port: tokio::sync::OnceCell<u16>,
    /// Ephemeral bearer tokens active while a Direct-mode run executes, mapped to the run grant.
    bridge_grants: Mutex<HashMap<String, BridgeGrant>>,
    /// Ephemeral bearer tokens active while a turn with Computer use executes, mapped to its computer grant.
    computer_grants: Mutex<HashMap<String, ComputerGrant>>,
    /// Serializes extension listings/refreshes per CLI so manual refreshes never collide with background preloads.
    extension_locks: Mutex<HashMap<ProviderId, Arc<tokio::sync::Mutex<()>>>>,
    /// Serializes worker->`team/` snapshots and merges per channel (`merge_lock` -> `turns[(ws, lead)]`).
    merge_locks: Mutex<HashMap<String, Arc<tokio::sync::Mutex<()>>>>,
    /// Leaf locks per canonical repo root serializing `git worktree add/remove/prune`.
    repo_locks: Mutex<HashMap<PathBuf, Arc<tokio::sync::Mutex<()>>>>,
    /// The time automations run by.
    clock: Clock,
    /// Wakes the task that runs the automations when they change.
    automations_changed: Arc<Notify>,
    /// One look at the automations at a time, so a run that is due fires once.
    firing: Mutex<()>,
    /// The models that run on this computer (`local.rs`).
    local: Arc<crate::local::Local>,
    /// The dictation that is going, written by a model on this computer (`dictation.rs`).
    dictation: crate::dictation::Dictation,
    /// The dictations phones record and send as they go, written by the same model.
    fed: crate::dictation::Fed,
    /// Live Playwright browser sessions tracked while agents run (`browser.rs`).
    browsers: crate::browser::Browsers,
    /// Ahead-of-time preview thumbnails for artifacts and Claude pages (`previews.rs`).
    previews: Arc<crate::previews::Previews>,
    /// Live background and attached desktop app sessions tracked while agents run (`computer.rs`).
    computers: crate::computer::Computers,
    /// Shell commands started from code blocks in chat (`shell.rs`).
    shells: crate::shell::Shells,
    /// Remote control (`remote.rs`): off, with nothing made, until the person turns it on.
    remote: Arc<crate::remote::Remote>,
    /// The other computers this one reaches through remote control (`remote/environments.rs`).
    environments: crate::remote::environments::Environments,
    /// The tunnels open to servers over SSH, by environment id (`remote/ssh.rs`).
    servers: crate::remote::ssh::Servers,
    /// Last value written to `engine.working` in the data folder so we only touch disk when busy/idle flips.
    working_marked: AtomicBool,
    /// FIFO coalescing queue for persisting agent steps off the Tokio runtime.
    step_queue: Arc<(Mutex<StepQueue>, Condvar)>,
    /// Number of enqueued steps not yet committed and emitted (lets `flush_steps` short-circuit when idle).
    pending_steps: AtomicUsize,
    /// Latest live streaming text per `(channel_id, handle)` so switching to a streaming chat can replay it.
    streams: Mutex<HashMap<(String, String), String>>,
    /// Monotonic sequence for deferred `current` channel updates so rapid switches never overwrite the newest channel.
    open_write_seq: AtomicU64,
    /// When each archived chat was last opened or read, so the hourly sweep waits before re-packing it.
    archived_opened: Mutex<HashMap<String, i64>>,
}

impl Drop for Engine {
    fn drop(&mut self) {
        let (lock, cvar) = &*self.step_queue;
        let mut queue = lock.lock().unwrap_or_else(|p| p.into_inner());
        queue.closed = true;
        cvar.notify_all();
    }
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

/// An agent of a channel: the channel's id and the agent's handle.
type Member = (String, String);
/// A task of a channel: the channel's id and the task's number.
type TaskKey = (String, String);

/// What reaches a lead for its next turn.
struct Item {
    /// As the lead reads it: in a DM what the person wrote, in a channel worded by `team`.
    text: String,
    images: Vec<MessageImage>,
    /// Written by the person to the lead. A turn on nothing of the person's posts only what the person needs to hear.
    person: bool,
    /// The id of the person's message it is, while it waits for the lead's next turn.
    message: Option<String>,
    /// True when the person sent this message to steer (not queue) a turn that is being interrupted or drained.
    steered: bool,
    /// Optional oneshot channel waiting for this turn's final reply (from `umbratic_message_peer`).
    peer_reply: Option<tokio::sync::oneshot::Sender<Result<String, String>>>,
    /// Chain of peer channel IDs that led to this turn, used to prevent cycles and bound hop depth.
    peer_chain: Vec<String>,
}

impl Item {
    fn plain(text: String, images: Vec<MessageImage>, person: bool, message: Option<String>) -> Self {
        Self { text, images, person, message, steered: false, peer_reply: None, peer_chain: Vec::new() }
    }

    fn steered(text: String, images: Vec<MessageImage>, message: String) -> Self {
        Self { text, images, person: true, message: Some(message), steered: true, peer_reply: None, peer_chain: Vec::new() }
    }
}

/// What became of the person's messages written while a channel's lead worked: as `Channel` tells it.
#[derive(Default)]
struct Pending {
    queued: Vec<String>,
    sent: Vec<String>,
    read: Vec<String>,
    send_now: bool,
    /// What an agent's CLI asks the person, the oldest of what is asked.
    asking: Option<Asking>,
}

struct Run {
    id: String,
    task: JoinHandle<()>,
    /// What reached the lead since its turn started, for its next turn.
    waiting: Vec<Item>,
    /// The lead's turn, while its CLI reads what the person writes as it goes.
    live: Option<Arc<Steering>>,
    /// What the person wrote to a Direct agent's subagent, by its handle, for the subagent's next turn. A handle is
    /// here only while its subagent can still read what is put under it.
    asked: HashMap<String, Vec<(String, Vec<MessageImage>)>>,
    /// The tasks the lead started in its turn under way: their threads hang from what it says at the end of it.
    started: Vec<String>,
    /// The ids of the person's messages written while the lead worked that it has read since, oldest first.
    read: Vec<String>,
    /// Signals deterministic cancellation so Stop interrupts active turns promptly.
    cancel: Arc<Notify>,
    /// Ends the lead's turn under way, its CLI stopped, so that its next turn starts at once on what waits.
    interrupt: Arc<Notify>,
    /// The lead's turn under way goes on in a session its CLI keeps: ended early, its next turn goes on in it.
    resumes: bool,
    /// A steering message or Send now arrived before the first turn's session id was reported; interrupt as soon as it is.
    interrupt_when_ready: bool,
}

/// A task's worker at work.
struct Worker {
    task: JoinHandle<()>,
    /// What was written to it since its turn started, for its next turn in the same session.
    queued: Vec<(String, Vec<MessageImage>)>,
    cancel: Arc<Notify>,
}

struct ActiveReview {
    task: JoinHandle<()>,
    cancel: Arc<Notify>,
}

/// The most characters a project's notes may have: they go into every agent's brief.
const MOST_NOTES: usize = 20_000;
/// The most pictures one reply shows.
const MOST_SHOWN: usize = 20;

/// A word of a command, quoted where it would otherwise not be told from its neighbours, or would break out of its line.
fn command_word(word: &str) -> String {
    if word.is_empty() || word.chars().any(|ch| ch.is_whitespace() || ch.is_control() || ch == '"') {
        format!("{word:?}")
    } else {
        word.to_owned()
    }
}

/// What opening an app would run, in one line, with the environment variables it sets first.
fn open_app_line(command: &str, args: &[String], env: &HashMap<String, String>) -> String {
    let mut set: Vec<String> = env.iter().map(|(name, value)| format!("{}={}", command_word(name), command_word(value))).collect();
    set.sort_unstable();
    set.push(command_word(command.trim()));
    set.extend(args.iter().map(|arg| command_word(arg)));
    set.join(" ")
}

/// All of what opening an app would run: the command and its arguments, the folder it starts in, and each
/// environment variable with its value, a line each. Nothing is left out.
fn format_open_app_detail(command: &str, args: &[String], cwd: &Path, env: &HashMap<String, String>) -> String {
    let mut lines = vec![open_app_line(command, args, &HashMap::new()), format!("Folder: {}", command_word(&cwd.to_string_lossy()))];
    let mut env: Vec<(&String, &String)> = env.iter().collect();
    env.sort_unstable();
    lines.extend(env.into_iter().map(|(name, value)| format!("{}={}", command_word(name), command_word(value))));
    lines.join("\n")
}

/// Exact key for opening an app with arguments, environment, or an unverified program: everything that is run.
fn open_app_rule_key(command: &str, args: &[String], cwd: &Path, env: &HashMap<String, String>) -> String {
    let env: std::collections::BTreeMap<&str, &str> = env.iter().map(|(k, v)| (k.as_str(), v.as_str())).collect();
    format!(
        "\0open_app\0{}",
        json!({"command": command.trim(), "args": args, "env": env, "cwd": cwd.to_string_lossy()})
    )
}

/// "Always allow" rule for `computer_open_app`: kind `"app"` when opening an installed app with no extra command,
/// else kind `"command"` keyed by everything that is run.
fn open_app_allow_rule(
    described: &crate::apps::Described,
    command: &str,
    args: &[String],
    cwd: &Path,
    env: &HashMap<String, String>,
) -> Option<providers::AllowRule> {
    if described.app.command.is_none() {
        let identity = described.identity.as_ref().filter(|id| !id.is_empty())?;
        return Some(providers::AllowRule {
            kind: "app".to_owned(),
            key: identity.clone(),
            name: described.app.name.clone(),
            detail: None,
            icon: described.app.icon.clone(),
            project: false,
        });
    }
    if command.trim().is_empty() {
        return None;
    }
    Some(providers::AllowRule {
        kind: "command".to_owned(),
        key: open_app_rule_key(command, args, cwd, env),
        name: described.app.name.clone(),
        detail: described.app.command.clone(),
        icon: described.app.icon.clone(),
        project: true,
    })
}

/// "Always allow" rule for `computer_attach_window`: only when the window's process resolved to an installed app.
fn window_allow_rule(described: &crate::apps::Described) -> Option<providers::AllowRule> {
    let identity = described.identity.as_ref().filter(|id| !id.is_empty())?;
    Some(providers::AllowRule {
        kind: "app".to_owned(),
        key: identity.clone(),
        name: described.app.name.clone(),
        detail: None,
        icon: described.app.icon.clone(),
        project: false,
    })
}

/// What a run knows from its start: a team changed meanwhile applies to the next one.
#[derive(Clone)]
struct Context {
    channel_id: String,
    run_id: String,
    folder: PathBuf,
    /// The channel's folders besides `folder`, handed to every agent's CLI as they are.
    extra_folders: Vec<String>,
    team_cwd: PathBuf,
    worktree: Option<ActiveWorktree>,
    team: Vec<Agent>,
    /// A DM: its one agent works alone, and spawns subagents over the MCP bridge.
    direct: bool,
    access: Access,
    browser: BrowserSettings,
    /// The command that starts the browser agents use, or None when it is not ready: no CLI gets browser access then.
    browser_command: Option<McpCommand>,
    computer: ComputerSettings,
    copy_ignored: Vec<String>,
    want_worktrees: bool,
    channel_name: String,
    /// The person's `@`-mention handle so the lead can address them directly.
    person: String,
    /// Ephemeral `(port, token)` for the MCP bridge of a DM's agent or a channel's lead, while it runs.
    bridge: Option<(u16, String)>,
    /// Agents on local models may use the internet.
    internet: bool,
}

impl Context {
    /// The command that starts the browser for `id`'s agents on `access`: None without browser access, before it is
    /// ready, or in OpenCode's sandbox, where Playwright's server cannot start (npx may not write its cache there).
    fn browser_for(&self, id: ProviderId, access: Access) -> Option<&McpCommand> {
        self.browser_command.as_ref().filter(|_| self.browser.active_for(id) && !crate::sandbox::applies(id, access))
    }

    /// Whether `id`'s agents on `access` get background computer-use tools (`umbratic_computer`).
    fn computer_for(&self, id: ProviderId, access: Access) -> bool {
        access != Access::Read && self.computer.active_for(id) && !crate::sandbox::applies(id, access)
    }
}

#[derive(Clone)]
struct ComputerGrant {
    lease_id: String,
    channel_id: String,
    handle: String,
    agent_name: String,
    access: Access,
    asks: bool,
    cwd: PathBuf,
}

struct ComputerGrantGuard {
    engine: Arc<Engine>,
    token: String,
    port: u16,
    _lease: crate::computer::ComputerLease,
}

impl ComputerGrantGuard {
    fn env(&self) -> providers::ComputerEnv<'_> {
        providers::ComputerEnv { port: self.port, token: self.token.as_str() }
    }
}

impl Drop for ComputerGrantGuard {
    fn drop(&mut self) {
        held(&self.engine.computer_grants).remove(&self.token);
    }
}

#[derive(Clone)]
struct BridgeGrant {
    context: Arc<Context>,
    cancel: Arc<Notify>,
    subagent_seq: Arc<AtomicUsize>,
    peer_chain: Arc<Mutex<Vec<String>>>,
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

/// The run a task's thread and its agents' logs are kept under.
fn task_run(id: &str) -> String {
    format!("task-{id}")
}

/// What an agent's CLI asks, as the person is shown it.
fn asking(agent: &str, asked: &providers::Asked) -> Asking {
    let (tool, detail) = (providers::visible(&asked.tool), providers::visible(&asked.detail));
    let app = asked.app.clone().map(|app| AskApp { name: providers::visible(&app.name), icon: app.icon, command: app.command.map(|line| providers::visible(&line)) });
    let always = asked.always.as_ref().map(|rule| providers::visible(&rule.label()));
    Asking { id: asked.id.clone(), agent: agent.to_owned(), tool, detail, questions: asked.questions.clone(), app, always }
}

/// Whether a task is still to be finished (running, waiting, paused, queued, or being reviewed).
fn unfinished(status: TaskStatus) -> bool {
    matches!(status, TaskStatus::Working | TaskStatus::Waiting | TaskStatus::Paused | TaskStatus::Queued | TaskStatus::Reviewing)
}

/// Whether a task currently holds a worker seat. Queued tasks have not claimed a seat yet, and Reviewing tasks have
/// already released their worker seat so the next queued task can start immediately.
fn occupies_seat(status: TaskStatus) -> bool {
    matches!(status, TaskStatus::Working | TaskStatus::Waiting | TaskStatus::Paused)
}

type Answer<T = Value> = Result<T, String>;

fn held<T>(lock: &Mutex<T>) -> MutexGuard<'_, T> {
    lock.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
}

/// The CLIs that are signed in, each with the models it lists.
fn connected(providers: &[Provider]) -> Vec<seating::Connected<'_>> {
    providers
        .iter()
        .filter(|provider| provider.signed_in)
        .map(|provider| seating::Connected { id: provider.id, models: &provider.models })
        .collect()
}

/// An agent of the team on another seat: its work moved to another CLI.
fn on_seat(agent: &Agent, seat: &Seat) -> Agent {
    Agent {
        name: providers::agent_name(seat.provider),
        provider: seat.provider,
        model: seat.model.clone(),
        effort: seat.effort.clone(),
        fast: seat.fast,
        ..agent.clone()
    }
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

/// The `folder` a request names: an absolute folder on this computer, or `None` for a scratch folder.
fn folder_param(params: &Value) -> Answer<Option<String>> {
    match &params["folder"] {
        Value::Null => Ok(None),
        Value::String(path) => folder_at(path).map(Some),
        _ => Err("That `folder` value is not the right shape.".to_owned()),
    }
}

/// `path`, when it is an absolute folder on this computer.
fn folder_at(path: &str) -> Answer<String> {
    let place = Path::new(path);
    if place.is_absolute() && place.is_dir() {
        Ok(path.to_owned())
    } else {
        Err(format!("{path} is not a folder on this computer."))
    }
}

/// The `extraFolders` in `params`, None when there are none given: each an absolute folder on this computer.
fn extra_folders_param(params: &Value) -> Answer<Option<Vec<String>>> {
    match &params["extraFolders"] {
        Value::Null => Ok(None),
        Value::Array(items) => items
            .iter()
            .map(|item| item.as_str().ok_or_else(|| "That `extraFolders` value is not the right shape.".to_owned()).and_then(folder_at))
            .collect::<Answer<Vec<String>>>()
            .map(Some),
        _ => Err("That `extraFolders` value is not the right shape.".to_owned()),
    }
}

/// A channel's extra folders as it keeps them: each once, in the order given, and none the folder it works in.
fn distinct_extra_folders(folder: Option<&str>, extra: Vec<String>) -> Vec<String> {
    let mut kept: Vec<String> = Vec::with_capacity(extra.len());
    for path in extra {
        if Some(path.as_str()) != folder && !kept.contains(&path) {
            kept.push(path);
        }
    }
    kept
}

/// What a DM is called once its first message is sent: that message's first line, at most 60 characters.
fn chat_name(body: &str) -> Option<String> {
    let line = body.lines().map(str::trim).find(|line| !line.is_empty())?;
    Some(line.chars().take(60).collect::<String>().trim_end().to_owned())
}

/// The title a DM's agent gives its chat, as it is kept: the first line with its spaces made single, without the
/// quotes around it or the full stop after it, cut at a word within 50 characters. None when no words are left.
fn chat_title(title: &str) -> Option<String> {
    const MOST: usize = 50;
    let line = title.lines().map(str::trim).find(|line| !line.is_empty())?;
    let mut title = line.split_whitespace().collect::<Vec<_>>().join(" ");
    let pairs = [('"', '"'), ('\'', '\''), ('`', '`'), ('“', '”'), ('‘', '’'), ('«', '»'), ('*', '*')];
    // Quotes and a full stop, either inside the other, and not the dots of an ellipsis.
    while let Some(inner) = pairs
        .iter()
        .find_map(|(open, close)| title.strip_prefix(*open).and_then(|rest| rest.strip_suffix(*close)))
        .or_else(|| title.strip_suffix(['.', '。']).filter(|rest| !rest.ends_with('.')))
    {
        title = inner.trim().to_owned();
    }
    if title.chars().count() > MOST {
        let cut: String = title.chars().take(MOST + 1).collect();
        title = match cut.rfind(' ') {
            Some(space) if space > 0 => cut[..space].trim_end_matches([',', ';', ':', '-', '–', '—', ' ']).to_owned(),
            _ => title.chars().take(MOST).collect(),
        };
    }
    Some(title).filter(|title| !title.is_empty())
}

/// The quiet line that keeps the person's answers to an agent's questions in the chat (`ANSWERS`): each question
/// with what they chose or wrote for it, in the order asked. Questions whose choices match signed-in model labels
/// (e.g. `schedule_models` prompts) are marked `private: true` so handoffs never leak model names back to agents.
/// None when no question has an answer.
fn answered_line(questions: &[crate::model::AskQuestion], answers: &HashMap<String, String>, providers: &[Provider]) -> Option<String> {
    let answered: Vec<Value> = questions
        .iter()
        .filter_map(|question| {
            let answer = answers.get(&question.question).map(|answer| answer.trim()).filter(|answer| !answer.is_empty())?;
            let private = is_model_choice_question(question, answer, providers);
            let mut item = json!({"question": question.question, "answer": answer});
            if private {
                item["private"] = Value::Bool(true);
            }
            Some(item)
        })
        .collect();
    (!answered.is_empty()).then(|| json!({"questions": answered}).to_string())
}

/// Whether an option label offers the channel's team, allowing suffixes like `"Team (recommended)"` or `"Team — default"`.
fn is_team_option(label: &str) -> bool {
    let lower = label.trim().to_lowercase();
    lower == "team" || lower.strip_prefix("team").is_some_and(|rest| rest.starts_with(|c: char| !c.is_alphanumeric()))
}

/// Whether a question's choices or answer name a coding agent or model label (such as the question asked after
/// `schedule_models`). Used to keep those answers out of future agent handoffs and peer reads while still showing
/// them to the person.
fn is_model_choice_question(question: &crate::model::AskQuestion, answer: &str, providers: &[Provider]) -> bool {
    let offers_team = question.options.iter().any(|opt| is_team_option(&opt.label));
    if !offers_team {
        return false;
    }
    let names_provider_or_model = |text: &str| {
        let lower = text.trim().to_lowercase();
        if lower.is_empty() {
            return false;
        }
        providers.iter().any(|provider| {
            let agent = provider.agent.to_lowercase();
            let id = provider.id.as_str().to_lowercase();
            (!agent.is_empty() && lower.contains(&agent))
                || lower.split(|c: char| !c.is_alphanumeric()).any(|word| word == id)
                || provider.models.iter().any(|model| {
                    let label = model.label.trim().to_lowercase();
                    let model_id = model.id.trim().to_lowercase();
                    (!label.is_empty() && lower.contains(&label))
                        || (!model_id.is_empty() && model_id != "default" && lower.contains(&model_id))
                })
        })
    };
    question.options.iter().any(|opt| names_provider_or_model(&opt.label)) || names_provider_or_model(answer)
}

fn answer<T: Serialize>(value: T) -> Answer {
    serde_json::to_value(value).map_err(|error| error.to_string())
}

impl Engine {
    /// Opens the data folder. `ask_shell` is for a start from an app, whose PATH is bare.
    pub fn start(data: &Path, ask_shell: bool) -> Answer<Arc<Engine>> {
        Self::start_with_clock(data, ask_shell, Arc::new(crate::store::now))
    }

    /// Opens the data folder, with automations run by `clock`.
    pub fn start_with_clock(data: &Path, ask_shell: bool, clock: Clock) -> Answer<Arc<Engine>> {
        std::fs::create_dir_all(data).map_err(|error| format!("The data folder {} could not be made: {error}.", data.display()))?;
        only_mine(data);
        let _ = std::fs::write(data.join("engine.version"), format!("{}\n", env!("CARGO_PKG_VERSION")));
        let store = Store::open(&data.join("umbratic.sqlite"))?;
        let approvals = store.approvals()?;
        let connected_providers: HashSet<ProviderId> = store
            .setting(CONNECTED_PROVIDERS)?
            .and_then(|raw| serde_json::from_str(&raw).ok())
            .unwrap_or_default();
        let mut cached_providers: Vec<Provider> = store
            .setting(PROVIDERS_CACHE)?
            .and_then(|raw| serde_json::from_str(&raw).ok())
            .unwrap_or_default();
        for provider in &mut cached_providers {
            provider.busy = None;
            provider.link = None;
            provider.needs_code = false;
            provider.sign_in_code = None;
            provider.error = None;
        }
        let events = broadcast::channel(4096).0;
        let engine = Arc::new(Engine {
            data_dir: data.to_path_buf(),
            data_display: data.display().to_string(),
            home: providers::home().display().to_string(),
            store,
            ask_shell,
            paths: tokio::sync::OnceCell::new(),
            providers: Mutex::new(cached_providers),
            connected_providers: Mutex::new(connected_providers),
            newest: Mutex::default(),
            events: events.clone(),
            step_watchers: Arc::new(Mutex::default()),
            runs: Mutex::default(),
            workers: Mutex::default(),
            reviews: Mutex::default(),
            team_changed: Notify::new(),
            asks: Mutex::default(),
            approvals: Mutex::new(approvals),
            later: Mutex::default(),
            asked_since: Mutex::default(),
            baselines: Mutex::default(),
            activity: Mutex::default(),
            turns: Mutex::default(),
            jobs: Mutex::default(),
            asked: Mutex::default(),
            extensions: Mutex::default(),
            contexts: Mutex::default(),
            observed_windows: Mutex::default(),
            handoffs: Mutex::default(),
            // Tests keep their browsers in their own data folder, so nothing they do reaches the person's cache.
            playwright_browsers: if cfg!(test) { data.join("ms-playwright") } else { providers::playwright_browsers() },
            browser_cache: Mutex::default(),
            app_update: Mutex::default(),
            chromium: Mutex::default(),
            bridge_port: tokio::sync::OnceCell::new(),
            bridge_grants: Mutex::default(),
            computer_grants: Mutex::default(),
            extension_locks: Mutex::default(),
            merge_locks: Mutex::default(),
            repo_locks: Mutex::default(),
            clock,
            automations_changed: Arc::new(Notify::new()),
            firing: Mutex::new(()),
            local: crate::local::Local::new(data.join("local"), crate::local::offered()),
            dictation: crate::dictation::Dictation::default(),
            fed: crate::dictation::Fed::default(),
            browsers: crate::browser::Browsers::default(),
            previews: Arc::new(crate::previews::Previews::new()),
            computers: crate::computer::Computers::default(),
            shells: crate::shell::Shells::default(),
            remote: crate::remote::Remote::new(data),
            environments: crate::remote::environments::Environments::new(data),
            servers: crate::remote::ssh::Servers::new(events.clone()),
            working_marked: AtomicBool::new(false),
            step_queue: Arc::new((Mutex::new(StepQueue::default()), Condvar::new())),
            pending_steps: AtomicUsize::new(0),
            streams: Mutex::default(),
            open_write_seq: AtomicU64::new(0),
            archived_opened: Mutex::default(),
        });
        Self::spawn_step_writer(&engine);
        engine.write_working_marker(engine.is_working());
        let told_browsers = Arc::downgrade(&engine);
        engine.browsers.when_changed(move |list| {
            if let Some(engine) = told_browsers.upgrade() {
                engine.browsers_changed(&list);
            }
        });
        let told_frame = Arc::downgrade(&engine);
        engine.browsers.when_frame(move |frame| {
            if let Some(engine) = told_frame.upgrade() {
                engine.emit_browser_frame(&frame);
            }
        });
        let told_computers = Arc::downgrade(&engine);
        engine.computers.when_changed(move |list| {
            if let Some(engine) = told_computers.upgrade() {
                engine.computers_changed(&list);
            }
        });
        let told_computer_frame = Arc::downgrade(&engine);
        engine.computers.when_frame(move |frame| {
            if let Some(engine) = told_computer_frame.upgrade() {
                engine.emit_computer_frame(&frame);
            }
        });
        let told = Arc::downgrade(&engine);
        engine.local.when_changed(move |ready_changed| {
            if let Some(engine) = told.upgrade() {
                engine.local_changed(ready_changed);
            }
        });
        if let Ok(settings) = engine.settings() {
            engine.local.configure(&settings.local_models);
        }
        crate::local::share(engine.local.clone());
        // Warm CLI detection in the background immediately and push a fresh snapshot once live detection finishes;
        // also resume anything that was paused at a usage limit when Umbratic closed.
        if let Ok(runtime) = tokio::runtime::Handle::try_current() {
            let paused = engine.clone();
            runtime.spawn(async move {
                paused.ready().await;
                paused.changed();
                paused.wake_paused();
            });
            runtime.spawn(Self::keep_time(Arc::downgrade(&engine)));
            engine.remote.attach(Arc::downgrade(&engine));
        }
        Ok(engine)
    }

    /// Removes orphaned image, worktree and scratch folders (among them the worktrees of a replaced database of an
    /// earlier version) on a blocking thread, so deleting many folders never delays the address line the app waits
    /// for. `main.rs` calls it once the engine listens and has printed that line. The sweep only takes folders last
    /// changed before the store was opened, so a channel or run made meanwhile keeps its folders.
    pub fn clean_up_in_background(self: &Arc<Self>) -> tokio::task::JoinHandle<usize> {
        let engine = self.clone();
        tokio::task::spawn_blocking(move || {
            let cleaned = engine.store.cleanup_orphans();
            if cleaned > 0 {
                crate::log_info!("engine", "removed {cleaned} orphaned attachment/worktree/scratch folder(s) after startup");
            }
            cleaned
        })
    }

    /// Gives an install that starts afresh its first project, `Default`, without a folder, holding one empty chat
    /// named `New chat`. Only the app's start (`main.rs`) asks, so engines started by tests begin empty; the store
    /// makes it at most once, and only for a fresh database, so an install whose data was kept, or whose person
    /// removed the project, gets none.
    pub fn add_first_channel(&self) -> Answer<()> {
        if let Some((project, chat)) = self.store.add_first_channel("Default", NEW_CHAT)? {
            crate::log_info!("engine", "made the first project {} and chat {}", project.id, chat.id);
        }
        Ok(())
    }

    /// Reads raw bytes and MIME type of a stored image inside Umbratic's `images/` folder, optionally returning a
    /// cached resized thumbnail for the loopback `/media` route.
    pub(crate) fn read_image_bytes(&self, path: &str, max_px: Option<u32>) -> Answer<(Arc<Vec<u8>>, &'static str)> {
        self.store.read_image_bytes(path, max_px)
    }

    /// Reads raw bytes and MIME type of an artifact preview inside Umbratic's `artifacts/` folder for the loopback `/preview` route.
    pub async fn read_preview_bytes(&self, path: &str, dark: bool) -> Option<(Vec<u8>, &'static str)> {
        let candidate = Path::new(path);
        if !crate::artifacts::holds(&self.data_dir, candidate) {
            return None;
        }
        self.previews.render_bytes(&self.data_dir, candidate, dark).await
    }

    /// Gracefully flushes queued agent steps, SQLite WAL, and runs `PRAGMA optimize` before process exit or update restart.
    pub fn shutdown(&self) {
        self.flush_steps_sync(Duration::from_secs(2));
        {
            let (lock, cvar) = &*self.step_queue;
            let mut queue = lock.lock().unwrap_or_else(|p| p.into_inner());
            queue.closed = true;
            cvar.notify_all();
        }
        self.browsers.shutdown();
        self.computers.shutdown();
        self.shells.shutdown();
        let _ = std::fs::remove_file(self.data_dir.join("engine.working"));
        let _ = std::fs::remove_file(self.data_dir.join("engine.version"));
        self.store.close_cleanly();
    }

    /// Whether any lead run, worker, or review is currently running in this engine.
    pub fn is_working(&self) -> bool {
        !held(&self.runs).is_empty()
            || !held(&self.workers).is_empty()
            || !held(&self.reviews).is_empty()
    }

    fn write_working_marker(&self, working: bool) {
        self.working_marked.store(working, Ordering::Release);
        let path = self.data_dir.join("engine.working");
        if working {
            let _ = std::fs::write(&path, "working\n");
        } else {
            let _ = std::fs::remove_file(&path);
        }
    }

    fn sync_working_marker(&self) {
        let working = self.is_working();
        if self.working_marked.swap(working, Ordering::AcqRel) != working {
            self.write_working_marker(working);
        }
    }

    fn spawn_step_writer(engine: &Arc<Self>) {
        let weak = Arc::downgrade(engine);
        let queue = Arc::clone(&engine.step_queue);
        let _ = std::thread::Builder::new().name("umbratic-steps".to_owned()).spawn(move || {
            let (lock, cvar) = &*queue;
            loop {
                let first = {
                    let mut guard = lock.lock().unwrap_or_else(|p| p.into_inner());
                    loop {
                        if let Some(job) = guard.items.pop_front() {
                            break Some(job);
                        }
                        if guard.closed {
                            break None;
                        }
                        guard = cvar.wait(guard).unwrap_or_else(|p| p.into_inner());
                    }
                };
                let Some(first) = first else { break };
                let mut batch: Vec<crate::store::QueuedStep> = Vec::new();
                let mut async_flushers: Vec<tokio::sync::oneshot::Sender<()>> = Vec::new();
                let mut sync_flushers: Vec<Arc<(Mutex<bool>, Condvar)>> = Vec::new();
                fn absorb(
                    job: StepJob,
                    batch: &mut Vec<crate::store::QueuedStep>,
                    async_flushers: &mut Vec<tokio::sync::oneshot::Sender<()>>,
                    sync_flushers: &mut Vec<Arc<(Mutex<bool>, Condvar)>>,
                ) {
                    match job {
                        StepJob::Batch(mut items) => batch.append(&mut items),
                        StepJob::FlushAsync(tx) => async_flushers.push(tx),
                        StepJob::FlushSync(done) => sync_flushers.push(done),
                    }
                }
                absorb(first, &mut batch, &mut async_flushers, &mut sync_flushers);
                // Coalesce concurrent agent/subagent bursts over a brief window into one SQLite WAL transaction,
                // unless a caller explicitly requested an immediate flush or the batch is already large.
                if async_flushers.is_empty() && sync_flushers.is_empty() && batch.len() < 256 {
                    let deadline = Instant::now() + Duration::from_millis(25);
                    let mut guard = lock.lock().unwrap_or_else(|p| p.into_inner());
                    loop {
                        while batch.len() < 512 && async_flushers.is_empty() && sync_flushers.is_empty() {
                            match guard.items.pop_front() {
                                Some(job) => absorb(job, &mut batch, &mut async_flushers, &mut sync_flushers),
                                None => break,
                            }
                        }
                        if !async_flushers.is_empty() || !sync_flushers.is_empty() || batch.len() >= 256 || guard.closed {
                            break;
                        }
                        let Some(remaining) = deadline.checked_duration_since(Instant::now()) else { break };
                        let (next, _) = cvar.wait_timeout(guard, remaining).unwrap_or_else(|p| p.into_inner());
                        guard = next;
                    }
                } else {
                    let mut guard = lock.lock().unwrap_or_else(|p| p.into_inner());
                    while batch.len() < 512 {
                        match guard.items.pop_front() {
                            Some(job) => absorb(job, &mut batch, &mut async_flushers, &mut sync_flushers),
                            None => break,
                        }
                    }
                }
                let queued_count = batch.len();
                if queued_count > 0 {
                    if let Some(engine) = weak.upgrade() {
                        let steps = engine.store.add_steps_multi(batch);
                        for step in &steps {
                            engine.emit_step(step);
                        }
                        engine.pending_steps.fetch_sub(queued_count, Ordering::AcqRel);
                    } else {
                        break;
                    }
                }
                for tx in async_flushers {
                    let _ = tx.send(());
                }
                for done in sync_flushers {
                    let (m, cv) = &*done;
                    *m.lock().unwrap_or_else(|p| p.into_inner()) = true;
                    cv.notify_all();
                }
            }
        });
    }

    fn enqueue_steps(&self, channel_id: &str, run_id: &str, handle: &str, after: i64, items: Vec<providers::Did>) {
        if items.is_empty() {
            return;
        }
        let at = crate::store::now();
        let queued: Vec<crate::store::QueuedStep> = items
            .into_iter()
            .map(|did| crate::store::QueuedStep {
                channel_id: channel_id.to_owned(),
                run_id: run_id.to_owned(),
                handle: handle.to_owned(),
                after,
                at,
                did,
            })
            .collect();
        let count = queued.len();
        self.pending_steps.fetch_add(count, Ordering::AcqRel);
        let (lock, cvar) = &*self.step_queue;
        let mut guard = lock.lock().unwrap_or_else(|p| p.into_inner());
        if guard.closed {
            drop(guard);
            self.pending_steps.fetch_sub(count, Ordering::AcqRel);
            return;
        }
        guard.items.push_back(StepJob::Batch(queued));
        cvar.notify_one();
    }

    async fn flush_steps(&self) {
        if self.pending_steps.load(Ordering::Acquire) == 0 {
            return;
        }
        let (tx, rx) = tokio::sync::oneshot::channel();
        {
            let (lock, cvar) = &*self.step_queue;
            let mut guard = lock.lock().unwrap_or_else(|p| p.into_inner());
            if guard.closed {
                return;
            }
            guard.items.push_back(StepJob::FlushAsync(tx));
            cvar.notify_one();
        }
        let _ = rx.await;
    }

    fn flush_steps_sync(&self, timeout: Duration) {
        if self.pending_steps.load(Ordering::Acquire) == 0 {
            return;
        }
        let done = Arc::new((Mutex::new(false), Condvar::new()));
        {
            let (lock, cvar) = &*self.step_queue;
            let mut guard = lock.lock().unwrap_or_else(|p| p.into_inner());
            if guard.closed {
                return;
            }
            guard.items.push_back(StepJob::FlushSync(Arc::clone(&done)));
            cvar.notify_one();
        }
        let (m, cv) = &*done;
        let mut finished = m.lock().unwrap_or_else(|p| p.into_inner());
        let deadline = Instant::now() + timeout;
        while !*finished {
            let Some(remaining) = deadline.checked_duration_since(Instant::now()) else { break };
            let (next, _) = cv.wait_timeout(finished, remaining).unwrap_or_else(|p| p.into_inner());
            finished = next;
        }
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

    /// Registers a WebSocket connection's `browser.watch` subscription.
    pub fn register_browser_watcher(&self) -> crate::browser::BrowserWatchGuard {
        self.browsers.register_watcher()
    }

    /// Registers a WebSocket connection's `computer.watch` subscription.
    pub fn register_computer_watcher(&self) -> crate::computer::ComputerWatchGuard {
        self.computers.register_watcher()
    }

    #[allow(clippy::too_many_arguments)]
    fn emit_tagged<T: Serialize>(
        &self,
        event: &'static str,
        data: &T,
        step: Option<(String, String, String)>,
        browser: Option<String>,
        computer: Option<String>,
        channel_id: Option<String>,
        subject: Option<String>,
        stream: Option<StreamUpdate>,
    ) {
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
            let _ = self.events.send(BroadcastEvent { name: event, line: Arc::new(line), channel_id, subject, stream, step, browser, computer });
        }
    }

    fn emit<T: Serialize>(&self, event: &'static str, data: &T) {
        self.emit_tagged(event, data, None, None, None, None, None, None);
    }

    fn emit_snapshot(&self, snapshot: &Snapshot) {
        self.emit_tagged("snapshot", snapshot, None, None, None, None, Some("snapshot".to_owned()), None);
    }

    fn emit_channel(&self, channel: &Channel) {
        self.emit_tagged("channel", channel, None, None, None, None, Some(format!("channel\n{}", channel.id)), None);
    }

    fn emit_activity(&self, activity: &Activity) {
        self.emit_tagged("activity", activity, None, None, None, None, Some(format!("activity\n{}\n{}", activity.channel_id, activity.handle)), None);
    }

    pub(crate) fn emit_stream(&self, channel_id: &str, handle: &str, text: &str) {
        {
            let mut streams = held(&self.streams);
            if text.is_empty() {
                if streams.remove(&(channel_id.to_owned(), handle.to_owned())).is_none() {
                    return;
                }
            } else {
                streams.insert((channel_id.to_owned(), handle.to_owned()), text.to_owned());
            }
        }
        #[derive(Serialize)]
        #[serde(rename_all = "camelCase")]
        struct StreamEvent<'a> {
            channel_id: &'a str,
            handle: &'a str,
            text: &'a str,
        }
        let stream = StreamUpdate { channel_id: channel_id.to_owned(), handle: handle.to_owned(), text: Arc::new(text.to_owned()) };
        self.emit_tagged(
            "stream",
            &StreamEvent { channel_id, handle, text },
            None,
            None,
            None,
            Some(channel_id.to_owned()),
            Some(format!("stream\n{channel_id}\n{handle}")),
            Some(stream),
        );
    }

    /// Active `(channel_id, handle, text)` stream entries for `channel_id`, replayed when a connection switches to or watches it.
    pub fn active_stream_entries(&self, channel_id: &str) -> Vec<(String, String, String)> {
        held(&self.streams)
            .iter()
            .filter(|((ch, _), text)| ch == channel_id && !text.is_empty())
            .map(|((ch, handle), text)| (ch.clone(), handle.clone(), text.clone()))
            .collect()
    }

    /// Serialized `"stream"` events for agents currently streaming in `channel_id`, replayed when a window switches to it.
    pub fn active_streams(&self, channel_id: &str) -> Vec<String> {
        #[derive(Serialize)]
        #[serde(rename_all = "camelCase")]
        struct StreamEvent<'a> {
            channel_id: &'a str,
            handle: &'a str,
            text: &'a str,
        }
        #[derive(Serialize)]
        struct Envelope<'a> {
            event: &'static str,
            data: StreamEvent<'a>,
        }
        held(&self.streams)
            .iter()
            .filter(|((ch, _), text)| ch == channel_id && !text.is_empty())
            .filter_map(|((ch, handle), text)| serde_json::to_string(&Envelope { event: "stream", data: StreamEvent { channel_id: ch, handle, text } }).ok())
            .collect()
    }

    /// Remote control's state, to the windows on this computer.
    pub(crate) fn tell_remote(&self, state: &crate::model::Remote) {
        self.emit("remote", state);
    }

    /// Changes the other computers this one reaches, and tells the windows on this computer the list as it is after.
    fn environments_changed(&self, method: &str, params: &Value) -> Answer {
        answer(self.environments_changed_list(method, params)?)
    }

    fn environments_changed_list(&self, method: &str, params: &Value) -> Answer<Vec<crate::model::Environment>> {
        let list = self.environments.call(method, params)?;
        self.emit("environments", &list);
        Ok(list)
    }

    fn shell_event(&self, payload: &Value) {
        self.emit("shell", payload);
    }

    fn browsers_changed(&self, list: &[crate::model::BrowserSession]) {
        self.emit("browsers", &list);
    }

    fn emit_browser_frame(&self, frame: &crate::model::BrowserFrame) {
        self.emit_tagged("browserframe", frame, None, Some(frame.id.clone()), None, None, None, None);
    }

    fn computers_changed(&self, list: &[crate::model::ComputerSession]) {
        self.emit("computers", &list);
    }

    fn emit_computer_frame(&self, frame: &crate::model::ComputerFrame) {
        self.emit_tagged("computerframe", frame, None, None, Some(frame.id.clone()), None, None, None);
    }

    fn emit_step(&self, step: &crate::model::Step) {
        if crate::browser::is_browser_step(&step.body, step.detail.as_deref()) {
            self.browsers.nudge(&step.channel_id, &step.handle);
        }
        let receivers = self.events.receiver_count();
        if receivers == 0 {
            return;
        }
        let target = (step.channel_id.clone(), step.run_id.clone(), step.handle.clone());
        {
            let watchers = held(&self.step_watchers);
            // If every active receiver is a registered WebSocket client (none are unregistered test subscribers),
            // skip JSON serialization and broadcast completely unless at least one window is watching this log.
            if receivers <= watchers.registered && watchers.wildcard == 0 && !watchers.targets.contains_key(&target) {
                return;
            }
        }
        self.emit_tagged("step", step, Some(target), None, None, None, None, None);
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

    fn emit_context(&self, channel_id: &str, context: &ContextUsage) {
        #[derive(Serialize)]
        #[serde(rename_all = "camelCase")]
        struct ContextEvent<'a> {
            channel_id: &'a str,
            context: &'a ContextUsage,
        }
        self.emit_tagged("context", &ContextEvent { channel_id, context }, None, None, None, None, Some(format!("context\n{channel_id}")), None);
    }

    fn record_lead_usage(&self, channel_id: &str, lead: &Agent, reported: TurnUsage) {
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
                entry.provider = lead.provider;
                entry.model = lead.model.clone();
                entry.usage = ContextUsage { used: 0, window: fallback_window, cached: 0, compacting: false, has_session: true };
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
            let same = prev.used == entry.usage.used
                && prev.window == entry.usage.window
                && prev.cached == entry.usage.cached
                && prev.compacting == entry.usage.compacting
                && prev.has_session == entry.usage.has_session;
            (inserted || !same).then(|| entry.usage.clone())
        };
        if let Some(updated) = updated {
            self.emit_context(channel_id, &updated);
        }
    }

    /// The global team as the person set it on the members panel (served from the warm snapshot cache when available).
    fn setup(&self) -> TeamSetup {
        self.store.cached_team_setup(TEAM).map(|arc| (*arc).clone()).unwrap_or_default()
    }

    /// The global team as it works now.
    fn global_team(setup: &TeamSetup, connected_list: &[seating::Connected<'_>]) -> Team {
        let seating = seating::seated(setup, connected_list);
        Team { agents: agents(&seating, providers::agent_name), access: seating.access }
    }

    /// The team a channel works with: its own setup (falling back to the global team) with global access, or the one
    /// model a DM chats with.
    fn team_of(stored: &StoredChannel, setup: &TeamSetup, connected_list: &[seating::Connected<'_>]) -> Team {
        match stored.model.clone().filter(|_| stored.kind == ChannelKind::Dm) {
            Some(lead) => {
                let seating = Seating { lead, workers: Vec::new(), reviewer: None, access: setup.access };
                Team { agents: agents(&seating, providers::agent_name), access: setup.access }
            }
            None => match &stored.team {
                Some(own) => {
                    let mut effective = own.clone();
                    effective.access = setup.access;
                    Self::global_team(&effective, connected_list)
                }
                None => Self::global_team(setup, connected_list),
            },
        }
    }

    fn fallback_window_for(
        provider: ProviderId,
        model: &str,
        providers: &[Provider],
        observed_windows: &HashMap<(ProviderId, String), u64>,
    ) -> u64 {
        if !observed_windows.is_empty() {
            if let Some(&w) = observed_windows.iter().find(|((p, m), _)| *p == provider && m == model).map(|(_, w)| w) {
                return w;
            }
        }
        let catalog = providers.iter().find(|known| known.id == provider).map(|known| known.models.as_slice()).unwrap_or_default();
        providers::context_window_for(provider, model, catalog)
    }

    #[allow(clippy::too_many_arguments)]
    fn build_channel_with_lead(
        stored: &StoredChannel,
        data: &crate::store::SnapshotData,
        lead: Option<(ProviderId, &str, u64)>,
        team: Option<Team>,
        working: bool,
        tasks_paused: Option<i64>,
        pending: Pending,
        handoffs: &HashMap<String, String>,
        contexts: &HashMap<String, KeptContext>,
    ) -> Channel {
        let context = lead.map(|(lead_provider, lead_model, fallback_window)| {
            let has_session =
                data.lead_sessions.get(&stored.id).is_some_and(|set| set.contains(lead_provider.as_str())) || handoffs.contains_key(&stored.id);
            if let Some(kept) = contexts.get(&stored.id) {
                if kept.provider == lead_provider {
                    let mut usage = kept.usage.clone();
                    if usage.window == 0 || kept.model != lead_model {
                        usage.window = fallback_window;
                    }
                    usage.has_session = has_session || usage.has_session;
                    return usage;
                }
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
            working,
            queued: pending.queued,
            sent: pending.sent,
            read: pending.read,
            send_now: pending.send_now,
            unread: stored.unread,
            // What a usage limit paused goes on by itself once it resets, and waits on no one until then; when it does not
            // go on by itself, it waits for the person from then on.
            waiting: if limit_over { Some(Waiting::Limit) } else { stored.waiting.filter(|_| stored.paused_until.is_none()) },
            question: stored.question.clone().filter(|_| stored.waiting == Some(Waiting::Question) && stored.paused_until.is_none()),
            asking: pending.asking,
            replied_at: stored.replied_at,
            context,
            landing: stored.landing.clone(),
            paused_until: stored.paused_until,
            paused_by: stored.paused_by.clone(),
            tasks_paused: tasks_paused.is_some(),
            auto_continue: stored.auto_continue,
            suggestion: stored.suggestion.clone(),
            archived: stored.archived,
            archived_at: stored.archived_at,
            automation: stored.automation,
            created_at: stored.created_at,
        }
    }

    /// Whether anyone of a channel is at work: its lead, a task's worker, or a background review.
    fn busy(&self, id: &str) -> bool {
        // Workers and reviews first: one that ends wakes the lead before it lets go, so the channel is never seen idle
        // in between.
        let working = held(&self.workers).keys().any(|(channel, _)| channel == id)
            || held(&self.reviews).keys().any(|(channel, _)| channel == id);
        working || held(&self.runs).contains_key(id)
    }

    fn pending_of(run: &Run) -> Pending {
        let queued: Vec<String> = run.waiting.iter().filter(|item| !item.steered).filter_map(|item| item.message.clone()).collect();
        let (mut sent, read) = run.live.as_ref().map(|live| live.written()).unwrap_or_default();
        let live_unread = !sent.is_empty();
        let interrupting = run.waiting.iter().any(|item| item.steered && item.message.is_some());
        sent.extend(run.waiting.iter().filter(|item| item.steered).filter_map(|item| item.message.clone()));
        let send_now = !queued.is_empty() || (live_unread && run.resumes && !interrupting);
        Pending { queued, sent, read: run.read.iter().cloned().chain(read).collect(), send_now, asking: None }
    }

    /// What became of the person's messages written while each channel's lead worked, in the run under way.
    fn pending(&self) -> HashMap<String, Pending> {
        let mut pending: HashMap<String, Pending> = held(&self.runs)
            .iter()
            .map(|(id, run)| (id.clone(), Self::pending_of(run)))
            .collect();
        for (id, asks) in held(&self.asks).iter() {
            pending.entry(id.clone()).or_default().asking =
                asks.first().map(|(_, agent, asked)| asking(agent, asked));
        }
        pending
    }

    fn rule_matches(&self, rule: &providers::AllowRule, project_id: Option<&str>) -> bool {
        let wanted_project = if rule.project {
            let Some(pid) = project_id else { return false };
            Some(pid)
        } else {
            None
        };
        held(&self.approvals)
            .iter()
            .any(|kept| kept.kind == rule.kind && kept.key == rule.key && kept.project_id.as_deref() == wanted_project)
    }

    fn remember_approval(&self, rule: &providers::AllowRule, project_id: Option<&str>) -> Answer<()> {
        let stored_project = if rule.project {
            Some(project_id.ok_or_else(|| "That project no longer exists.".to_owned())?)
        } else {
            None
        };
        let all = self.store.add_approval(
            &rule.kind,
            &rule.key,
            stored_project,
            &rule.name,
            rule.detail.as_deref(),
            rule.icon.as_deref(),
        )?;
        *held(&self.approvals) = all;
        self.emit("approvals", &Value::Null);
        Ok(())
    }

    fn approvals_list(&self) -> Answer<Vec<crate::model::Approval>> {
        let projects: HashMap<String, String> = self.store.projects()?.into_iter().map(|p| (p.id, p.name)).collect();
        let rows = held(&self.approvals).clone();
        Ok(rows
            .into_iter()
            .map(|row| crate::model::Approval {
                id: row.id,
                kind: row.kind,
                name: providers::visible(&row.name),
                detail: row.detail.as_deref().map(providers::visible),
                icon: row.icon,
                project: row.project_id.as_deref().and_then(|pid| projects.get(pid).cloned()),
            })
            .collect())
    }

    fn remove_approval(&self, id: &str) -> Answer<Vec<crate::model::Approval>> {
        let removed = self.store.remove_approval(id)?;
        if removed {
            held(&self.approvals).retain(|row| row.id != id);
            self.emit("approvals", &Value::Null);
        }
        self.approvals_list()
    }

    /// A CLI asks the person whether it may use a tool, or questions of its own: shown over the message box until it is
    /// answered.
    fn asks_person(&self, channel_id: &str, agent: &Agent, asked: providers::Asked) {
        self.asks_person_named(channel_id, &agent.handle, &agent.name, asked);
    }

    fn asks_person_named(&self, channel_id: &str, handle: &str, agent_name: &str, asked: providers::Asked) {
        if let Some(rule) = asked.always.as_ref() {
            let project_id = if rule.project {
                self.store.channel(channel_id).ok().map(|ch| ch.project_id)
            } else {
                None
            };
            if self.rule_matches(rule, project_id.as_deref()) {
                asked.answer(true, None);
                return;
            }
        }
        held(&self.asks).entry(channel_id.to_owned()).or_default().push((handle.to_owned(), agent_name.to_owned(), asked));
        self.changed_channel(channel_id);
    }

    /// What an agent's CLI asked is over, unanswered: the question of this id, or with none all of the agent's,
    /// whose turn ended.
    fn unasked(&self, channel_id: &str, handle: &str, id: Option<&str>) {
        let gone = {
            let mut asks = held(&self.asks);
            let Some(of_channel) = asks.get_mut(channel_id) else { return };
            let before = of_channel.len();
            of_channel.retain(|(asker, _, asked)| asker != handle || id.is_some_and(|id| asked.id != id));
            let gone = of_channel.len() < before;
            if of_channel.is_empty() {
                asks.remove(channel_id);
            }
            gone
        };
        if gone {
            self.changed_channel(channel_id);
        }
    }

    /// The person's answer to what a CLI asked, with what they chose for its questions. One that is asked no longer is
    /// answered already, or its turn is over. Answers to questions stay in the main chat, as a quiet line where the
    /// questions were (`ANSWERS`).
    fn allow(&self, channel_id: &str, id: &str, allow: bool, always: bool, answers: Option<&HashMap<String, String>>) -> Answer<()> {
        let asked = {
            let mut asks = held(&self.asks);
            let Some(of_channel) = asks.get_mut(channel_id) else { return Ok(()) };
            let asked = of_channel.iter().position(|(_, _, asked)| asked.id == id).map(|at| of_channel.remove(at));
            if of_channel.is_empty() {
                asks.remove(channel_id);
            }
            asked
        };
        let Some((handle, _, asked)) = asked else { return Ok(()) };
        let mut keep_error: Option<String> = None;
        let mut twins: Vec<(String, providers::Asked)> = Vec::new();
        if allow && always {
            if let Some(rule) = asked.always.clone() {
                let project_id = if rule.project {
                    self.store.channel(channel_id).ok().map(|ch| ch.project_id)
                } else {
                    None
                };
                match self.remember_approval(&rule, project_id.as_deref()) {
                    Ok(()) => {
                        let channel_projects: HashMap<String, String> = if rule.project {
                            self.store.channels().unwrap_or_default().into_iter().map(|ch| (ch.id, ch.project_id)).collect()
                        } else {
                            HashMap::new()
                        };
                        let mut asks = held(&self.asks);
                        let mut empty_channels = Vec::new();
                        for (other_ch, queue) in asks.iter_mut() {
                            if rule.project && channel_projects.get(other_ch).map(String::as_str) != project_id.as_deref() {
                                continue;
                            }
                            let mut idx = 0;
                            while idx < queue.len() {
                                let matches = queue[idx]
                                    .2
                                    .always
                                    .as_ref()
                                    .is_some_and(|other| other.kind == rule.kind && other.key == rule.key && other.project == rule.project);
                                if matches {
                                    let (_, _, twin) = queue.remove(idx);
                                    twins.push((other_ch.clone(), twin));
                                } else {
                                    idx += 1;
                                }
                            }
                            if queue.is_empty() {
                                empty_channels.push(other_ch.clone());
                            }
                        }
                        for empty in empty_channels {
                            asks.remove(&empty);
                        }
                    }
                    Err(error) => keep_error = Some(error),
                }
            }
        }
        let answered = answers.filter(|_| allow).and_then(|answers| answered_line(asked.questions.as_deref()?, answers, &held(&self.providers)));
        if asked.answer(allow, answers) {
            if let Some(body) = answered {
                let run_id = held(&self.runs).get(channel_id).map_or_else(|| random_id(8), |run| run.id.clone());
                let draft = Draft {
                    channel_id,
                    run_id: &run_id,
                    from: ANSWERS,
                    to: vec![handle],
                    kind: MessageKind::Message,
                    main: true,
                    body: &body,
                    images: Vec::new(),
                    verdict: None,
                    author: None,
                    thread: None,
                };
                if let Ok(message) = self.store.post(draft) {
                    self.emit("message", &message);
                }
            }
        }
        self.changed_channel(channel_id);
        let mut twin_channels = HashSet::new();
        for (other_ch, twin) in twins {
            twin.answer(true, None);
            if other_ch != channel_id {
                twin_channels.insert(other_ch);
            }
        }
        for other_ch in twin_channels {
            self.changed_channel(&other_ch);
        }
        match keep_error {
            Some(error) => Err(error),
            None => Ok(()),
        }
    }

    fn pending_for(&self, id: &str) -> Pending {
        let mut pending = match held(&self.runs).get(id) {
            Some(run) => Self::pending_of(run),
            None => Pending::default(),
        };
        if let Some(asks) = held(&self.asks).get(id) {
            pending.asking = asks
                .first()
                .map(|(_, agent, asked)| asking(agent, asked));
        }
        pending
    }

    fn single_channel(&self, id: &str) -> Answer<Channel> {
        let data = self.store.snapshot_data(SETTINGS, CURRENT)?;
        let stored = data.channels.iter().find(|channel| channel.id == id).ok_or_else(|| "That channel no longer exists.".to_owned())?;
        let working = self.busy(id);
        let tasks_paused = data.paused_tasks.get(id).copied();
        let pending = self.pending_for(id);
        let providers = held(&self.providers);
        let handoffs = held(&self.handoffs);
        let contexts = held(&self.contexts);
        let observed_windows = held(&self.observed_windows);
        let dm_lead = stored.model.as_ref().filter(|_| stored.kind == ChannelKind::Dm);
        let lead = match dm_lead {
            Some(seat) => Some((seat.provider, seat.model.as_str(), Self::fallback_window_for(seat.provider, &seat.model, &providers, &observed_windows))),
            None => {
                let channel_team = Self::team_of(stored, &data.team_setup, &connected(&providers));
                let lead = channel_team
                    .agents
                    .first()
                    .map(|a| (a.provider, a.model.as_str(), Self::fallback_window_for(a.provider, &a.model, &providers, &observed_windows)));
                return Ok(Self::build_channel_with_lead(
                    stored,
                    &data,
                    lead,
                    Some(channel_team.clone()),
                    working,
                    tasks_paused,
                    pending,
                    &handoffs,
                    &contexts,
                ));
            }
        };
        Ok(Self::build_channel_with_lead(stored, &data, lead, None, working, tasks_paused, pending, &handoffs, &contexts))
    }

    fn snapshot(&self) -> Answer<Snapshot> {
        let data = self.store.snapshot_data(SETTINGS, CURRENT)?;
        let mut active: HashSet<String> = held(&self.runs).keys().cloned().collect();
        active.extend(held(&self.workers).keys().map(|(channel, _)| channel.clone()));
        active.extend(held(&self.reviews).keys().map(|(channel, _)| channel.clone()));
        let paused_tasks = &data.paused_tasks;
        let mut pending = self.pending();
        let providers = held(&self.providers).clone();
        let connected_list = connected(&providers);
        let team = Self::global_team(&data.team_setup, &connected_list);
        let handoffs = held(&self.handoffs);
        let contexts = held(&self.contexts);
        let observed_windows = held(&self.observed_windows);
        let global_lead = team
            .agents
            .first()
            .map(|a| (a.provider, a.model.as_str(), Self::fallback_window_for(a.provider, &a.model, &providers, &observed_windows)));
        let mut channels = Vec::with_capacity(data.channels.len());
        let mut dm_windows: Vec<(ProviderId, &str, u64)> = Vec::new();
        for stored in &data.channels {
            if let Some(seat) = stored.model.as_ref().filter(|_| stored.kind == ChannelKind::Dm) {
                let window = match dm_windows.iter().find(|(p, m, _)| *p == seat.provider && *m == seat.model.as_str()) {
                    Some(&(_, _, w)) => w,
                    None => {
                        let w = Self::fallback_window_for(seat.provider, &seat.model, &providers, &observed_windows);
                        dm_windows.push((seat.provider, seat.model.as_str(), w));
                        w
                    }
                };
                let lead = Some((seat.provider, seat.model.as_str(), window));
                channels.push(Self::build_channel_with_lead(stored, &data, lead, None, active.contains(&stored.id), None, pending.remove(&stored.id).unwrap_or_default(), &handoffs, &contexts));
            } else if stored.team.is_some() {
                let channel_team = Self::team_of(stored, &data.team_setup, &connected_list);
                let lead = channel_team
                    .agents
                    .first()
                    .map(|a| (a.provider, a.model.as_str(), Self::fallback_window_for(a.provider, &a.model, &providers, &observed_windows)));
                channels.push(Self::build_channel_with_lead(stored, &data, lead, Some(channel_team.clone()), active.contains(&stored.id), paused_tasks.get(&stored.id).copied(), pending.remove(&stored.id).unwrap_or_default(), &handoffs, &contexts));
            } else {
                channels.push(Self::build_channel_with_lead(stored, &data, global_lead, Some(team.clone()), active.contains(&stored.id), paused_tasks.get(&stored.id).copied(), pending.remove(&stored.id).unwrap_or_default(), &handoffs, &contexts));
            }
        }
        drop(observed_windows);
        drop(contexts);
        drop(handoffs);
        let current = data.current.as_ref().filter(|id| channels.iter().any(|channel| &channel.id == *id)).cloned();
        let drafts: std::collections::BTreeMap<String, String> = data
            .channels
            .iter()
            .filter_map(|ws| ws.draft.as_ref().filter(|text| !text.trim().is_empty()).map(|text| (ws.id.clone(), text.clone())))
            .collect();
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
            recovered: self.store.recovered().is_some(),
            fresh_start: data.fresh_start,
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

    /// Cached disk probe for installed browsers and downloaded Chromium so `snapshot()` skips repeated filesystem scans.
    fn cached_browsers(&self) -> (Vec<crate::model::Browser>, bool) {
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
    fn browser_command(&self, settings: &BrowserSettings) -> Option<McpCommand> {
        let (installed, _) = self.cached_browsers();
        providers::playwright_mcp_command(providers::browser_in_effect(settings.chosen, &installed), &self.playwright_browsers)
    }

    /// Attaches a per-turn live-preview Playwright config when `base` is present, falling back to `base` unchanged
    /// if a loopback port or temporary config folder cannot be created.
    fn prepare_browser(&self, channel_id: &str, handle: &str, base: Option<&McpCommand>) -> Option<crate::browser::BrowserLease> {
        self.browsers.prepare(&self.data_dir, channel_id, handle, base?, Arc::clone(&self.clock))
    }

    /// Creates a turn-scoped computer-use lease and loopback bearer token when Computer use is enabled for this turn.
    async fn prepare_computer(
        self: &Arc<Self>,
        enabled: bool,
        channel_id: &str,
        agent: &Agent,
        access: Access,
        asks: bool,
        cwd: &Path,
    ) -> Option<ComputerGrantGuard> {
        if !enabled || access == Access::Read {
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
                asks,
                cwd: cwd.to_owned(),
            },
        );
        Some(ComputerGrantGuard { engine: Arc::clone(self), token, port, _lease: lease })
    }

    /// Downloads Chromium, its progress and how it ended told in snapshots. One already under way goes on.
    fn download_chromium(self: &Arc<Self>) {
        {
            let mut chromium = held(&self.chromium);
            if chromium.progress.is_some() {
                return;
            }
            *chromium = crate::model::Download { progress: Some(0), error: None };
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
            *held(&engine.chromium) = crate::model::Download { progress: None, error: ended.err() };
            engine.changed();
        });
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
                if name == "browser" || name == "computer" {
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
        self.emit("settings", &settings);
        if settings.browser.chosen != prev.browser.chosen {
            // The browser in effect is in the snapshot.
            self.changed();
        }
        if self.local.configure(&settings.local_models) {
            // What each model needs follows its settings at once; its server takes them as it next starts.
            self.local_changed(true);
        }
        Ok(settings)
    }

    /// Keeps the team for one channel (when `channel_id` is given) or the global default team (when omitted).
    /// A run already under way takes the new seats for its next turn or task; a review under way follows at once.
    fn set_team(&self, channel_id: Option<&str>, setup: &TeamSetup) -> Answer<Team> {
        setup.check()?;
        if let Some(id) = channel_id {
            let stored = self.store.channel(id)?;
            if stored.kind != ChannelKind::Channel {
                return Err("Only a channel has a team.".to_owned());
            }
            let global_access = self.setup().access;
            let mut kept = setup.clone();
            kept.access = global_access;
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
    fn fresh_team(&self, context: &Context) -> Vec<Agent> {
        self.store
            .channel(&context.channel_id)
            .ok()
            .map(|stored| self.team_now(&stored).agents)
            .unwrap_or_else(|| context.team.clone())
    }

    /// The channel's reviewer now, if it has one.
    fn reviewer_now(&self, context: &Context) -> Option<Agent> {
        self.fresh_team(context).into_iter().find(|agent| agent.role == Role::Reviewer)
    }

    /// Returns once the channel's reviewer is turned off or runs on another model than `reviewer`.
    async fn reviewer_replaced(&self, context: &Context, reviewer: &Agent) {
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
    fn changed(&self) {
        self.sync_working_marker();
        if self.events.receiver_count() == 0 {
            return;
        }
        if let Ok(snapshot) = self.snapshot() {
            self.emit_snapshot(&snapshot);
        }
    }

    /// Pushes a lightweight single-channel update instead of broadcasting the entire snapshot.
    fn changed_channel(&self, id: &str) {
        self.sync_working_marker();
        if self.events.receiver_count() == 0 {
            return;
        }
        if let Ok(channel) = self.single_channel(id) {
            self.emit_channel(&channel);
        }
    }

    fn open_channel_deferred(&self, params: &Value) -> Answer<(OpenChannelResult, Option<crate::store::OpenChannelWrite>)> {
        let id: String = given(params, "id")?;
        let include_last = params["includeLast"].as_bool() != Some(false);
        let set_current = params["setCurrent"].as_bool() != Some(false);
        let after_seq = params["afterSeq"].as_i64();
        let limit = params["limit"].as_u64().map(|n| (n as usize).clamp(1, 2000));
        let (opened, pending) = self.store.read_channel_since(&id, CURRENT, include_last, set_current, after_seq, limit)?;
        let activity: Vec<Activity> = held(&self.activity).iter().filter(|doing| doing.channel_id == id).cloned().collect();
        Ok((
            OpenChannelResult {
                messages: opened.messages,
                has_more: opened.has_more,
                activity,
                last: opened.last,
                tasks: opened.tasks,
            },
            pending,
        ))
    }

    fn open_channel_result(&self, params: &Value) -> Answer<OpenChannelResult> {
        let (result, pending) = self.open_channel_deferred(params)?;
        if let Some(write) = pending {
            let channel_id = write.id.clone();
            if self.store.finish_open_channel(CURRENT, write)? && self.paths.initialized() {
                self.changed_channel(&channel_id);
            }
        }
        Ok(result)
    }

    fn earlier_messages_result(&self, params: &Value) -> Answer<EarlierMessagesResult> {
        let id: String = given(params, "id")?;
        let before_seq: i64 = given(params, "beforeSeq")?;
        let limit = params["limit"].as_u64().unwrap_or(100).clamp(1, 2000) as usize;
        let (messages, has_more) = self.store.messages_before(&id, before_seq, limit)?;
        Ok(EarlierMessagesResult { messages, has_more })
    }

    fn board_result(&self) -> Answer<BoardResult> {
        let tasks = self.store.board_tasks_view(crate::store::now() - BOARD_KEEPS, BOARD_MOST)?;
        Ok(BoardResult { tasks })
    }

    /// Direct single-pass JSON wire encoder for WebSocket RPC responses (`server.rs`), bypassing intermediate
    /// `serde_json::Value` DOM construction on hot read endpoints (`snapshot`, `channels.open`, `channels.earlier`, `board`, `steps`).
    pub async fn call_wire(self: &Arc<Self>, id: &Value, method: &str, params: &Value) -> String {
        #[derive(Serialize)]
        struct WireOk<'a, T: Serialize> {
            id: &'a Value,
            ok: bool,
            result: T,
        }
        #[derive(Serialize)]
        struct WireErr<'a> {
            id: &'a Value,
            ok: bool,
            error: String,
        }
        fn encode<T: Serialize>(id: &Value, res: Answer<T>) -> String {
            match res {
                Ok(result) => serde_json::to_string(&WireOk { id, ok: true, result }).unwrap_or_else(|e| {
                    serde_json::to_string(&WireErr { id, ok: false, error: e.to_string() }).unwrap_or_default()
                }),
                Err(error) => serde_json::to_string(&WireErr { id, ok: false, error }).unwrap_or_default(),
            }
        }
        if let Err(err) = self.ensure_unpacked_for_rpc(method, params).await {
            return encode::<Value>(id, Err(err));
        }
        match method {
            "channels.open" => {
                if params["includeLast"].as_bool() != Some(false) {
                    self.flush_steps().await;
                }
                let engine = self.clone();
                let id_wire = id.clone();
                let params = params.clone();
                let encoded = tokio::task::spawn_blocking(move || match engine.open_channel_deferred(&params) {
                    Ok((result, pending)) => Ok((encode(&id_wire, Ok(result)), pending)),
                    Err(err) => Err(encode::<OpenChannelResult>(&id_wire, Err(err))),
                })
                .await
                .unwrap_or_else(|e| Err(encode::<OpenChannelResult>(id, Err(format!("Umbratic could not read its data: {e}.")))));
                return match encoded {
                    Ok((wire, pending)) => {
                        if let Some(write) = pending {
                            let seq = write.need_current.then(|| self.open_write_seq.fetch_add(1, Ordering::AcqRel) + 1);
                            let engine = self.clone();
                            tokio::task::spawn_blocking(move || {
                                let mut write = write;
                                if let Some(mine) = seq {
                                    if engine.open_write_seq.load(Ordering::Acquire) != mine {
                                        write.need_current = false;
                                    }
                                }
                                let channel_id = write.id.clone();
                                if let Ok(true) = engine.store.finish_open_channel(CURRENT, write) {
                                    if engine.paths.initialized() {
                                        engine.changed_channel(&channel_id);
                                    }
                                }
                            });
                        }
                        wire
                    }
                    Err(wire) => wire,
                };
            }
            "channels.earlier" => {
                let engine = self.clone();
                let id_wire = id.clone();
                let params = params.clone();
                return tokio::task::spawn_blocking(move || encode(&id_wire, engine.earlier_messages_result(&params)))
                    .await
                    .unwrap_or_else(|e| encode::<EarlierMessagesResult>(id, Err(format!("Umbratic could not read its data: {e}."))));
            }
            "board" => {
                let engine = self.clone();
                let id_wire = id.clone();
                return tokio::task::spawn_blocking(move || encode(&id_wire, engine.board_result()))
                    .await
                    .unwrap_or_else(|e| encode::<BoardResult>(id, Err(format!("Umbratic could not read its data: {e}."))));
            }
            "steps" => {
                self.flush_steps().await;
                let engine = self.clone();
                let id_wire = id.clone();
                let params = params.clone();
                return tokio::task::spawn_blocking(move || {
                    let res: Answer<Vec<crate::model::Step>> = (|| {
                        let limit = params["limit"].as_u64().map(|n| n as usize);
                        let before_id = params["beforeId"].as_i64();
                        engine.store.steps_page(
                            &given::<String>(&params, "channelId")?,
                            &given::<String>(&params, "runId")?,
                            &given::<String>(&params, "handle")?,
                            limit,
                            before_id,
                        )
                    })();
                    encode(&id_wire, res)
                })
                .await
                .unwrap_or_else(|e| encode::<Vec<crate::model::Step>>(id, Err(format!("Umbratic could not read its data: {e}."))));
            }
            "snapshot" => {
                if params["fast"].as_bool() != Some(true) {
                    let _ = self.ready().await;
                }
                let engine = self.clone();
                let id_wire = id.clone();
                return tokio::task::spawn_blocking(move || encode(&id_wire, engine.snapshot()))
                    .await
                    .unwrap_or_else(|e| encode::<Snapshot>(id, Err(format!("Umbratic could not read its data: {e}."))));
            }
            "automations.list" => {
                let engine = self.clone();
                let id_wire = id.clone();
                return tokio::task::spawn_blocking(move || encode(&id_wire, engine.store.automations()))
                    .await
                    .unwrap_or_else(|e| encode::<Vec<Automation>>(id, Err(format!("Umbratic could not read its data: {e}."))));
            }
            "browse" => {
                let path = params["path"].as_str().map(str::to_owned);
                let files = params["files"].as_bool() == Some(true);
                let id_wire = id.clone();
                return tokio::task::spawn_blocking(move || encode(&id_wire, browse(path.as_deref(), files)))
                    .await
                    .unwrap_or_else(|e| encode::<Browse>(id, Err(format!("Umbratic could not read its data: {e}."))));
            }
            "artifacts.list" => {
                let project = match given::<String>(params, "projectId") {
                    Ok(project) => project,
                    Err(error) => return encode::<Vec<crate::model::Artifact>>(id, Err(error)),
                };
                let data = self.data_dir.clone();
                let items = match tokio::task::spawn_blocking(move || crate::artifacts::list(&data, &project)).await {
                    Ok(items) => items,
                    Err(error) => return encode::<Vec<crate::model::Artifact>>(id, Err(error.to_string())),
                };
                let themes = crate::previews::themes_for(self.settings().map(|s| s.theme).unwrap_or_default()).to_vec();
                crate::previews::warm_project(self.previews.clone(), self.data_dir.clone(), items.clone(), themes);
                return encode(id, Ok(items));
            }
            "artifacts.read" => {
                let path = match given::<String>(params, "path") {
                    Ok(path) => path,
                    Err(error) => return encode::<FileView>(id, Err(error)),
                };
                return encode(id, self.artifact_file(Path::new(&path)).await);
            }
            "artifacts.preview" => {
                let path = match given::<String>(params, "path") {
                    Ok(path) => PathBuf::from(path),
                    Err(error) => return encode::<Option<String>>(id, Err(error)),
                };
                let dark = params["dark"].as_bool().unwrap_or(false);
                if !crate::artifacts::holds(&self.data_dir, &path) {
                    return encode::<Option<String>>(id, Ok(None));
                }
                return encode(id, Ok(self.previews.render(&self.data_dir, &path, dark).await));
            }
            "files.read" => {
                let channel = match given::<String>(params, "channelId") {
                    Ok(channel) => channel,
                    Err(error) => return encode::<FileView>(id, Err(error)),
                };
                let path = match given::<String>(params, "path") {
                    Ok(path) => path,
                    Err(error) => return encode::<FileView>(id, Err(error)),
                };
                if crate::artifacts::holds(&self.data_dir, Path::new(&path)) {
                    return encode(id, self.artifact_file(Path::new(&path)).await);
                }
                let file = match self.channel_file(&channel, &path).await {
                    Ok(file) => file,
                    Err(error) => return encode::<FileView>(id, Err(error)),
                };
                let Some(kind) = documents::kind(&file.path) else {
                    let res = tokio::task::spawn_blocking(move || file.text())
                        .await
                        .unwrap_or_else(|e| Err(format!("Umbratic could not read that file: {e}.")));
                    return encode(id, res);
                };
                let shown = documents::view(kind, &file.path, file.size, &self.documents_dir()).await;
                return encode(id, Ok(FileView { document: Some(shown), ..file.empty(true) }));
            }
            "files.page" => {
                let channel = match given::<String>(params, "channelId") {
                    Ok(channel) => channel,
                    Err(error) => return encode::<crate::model::PageImage>(id, Err(error)),
                };
                let path = match given::<String>(params, "path") {
                    Ok(path) => path,
                    Err(error) => return encode::<crate::model::PageImage>(id, Err(error)),
                };
                let file = if crate::artifacts::holds(&self.data_dir, Path::new(&path)) {
                    match find_file(&self.data_dir.join("artifacts"), &path) {
                        Ok(file) => file,
                        Err(error) => return encode::<crate::model::PageImage>(id, Err(error)),
                    }
                } else {
                    match self.channel_file(&channel, &path).await {
                        Ok(file) => file,
                        Err(error) => return encode::<crate::model::PageImage>(id, Err(error)),
                    }
                };
                let Some(kind) = documents::kind(&file.path) else {
                    return encode::<crate::model::PageImage>(id, Err("This file has no pages to show.".to_owned()));
                };
                let page = params["page"].as_u64().unwrap_or(0).min(u64::from(u32::MAX)) as usize;
                let width = params["width"].as_u64().unwrap_or(1000).min(u64::from(u32::MAX)) as u32;
                return encode(id, documents::page(kind, &file.path, file.size, &self.documents_dir(), page, width).await);
            }
            "files.part" => return encode(id, self.file_part(params).await),
            "files.find" => {
                let channel_id = match given::<String>(params, "channelId") {
                    Ok(channel_id) => channel_id,
                    Err(error) => return encode::<Vec<Found>>(id, Err(error)),
                };
                let stored = match self.store.channel(&channel_id) {
                    Ok(stored) => stored,
                    Err(error) => return encode::<Vec<Found>>(id, Err(error)),
                };
                let extra: Vec<PathBuf> = stored.extra_folders.iter().map(PathBuf::from).collect();
                if stored.folder.is_none() && extra.is_empty() {
                    return encode(id, Ok(Vec::<Found>::new()));
                }
                let query = params["query"].as_str().unwrap_or_default();
                let kind = match params["kind"].as_str() {
                    Some("file") => Some(finder::FindKind::File),
                    Some("folder") => Some(finder::FindKind::Folder),
                    _ => None,
                };
                let most = params["most"].as_u64().unwrap_or(20).min(100) as usize;
                let paths = self.ready().await;
                return encode(id, Ok(finder::find(paths, stored.folder.as_deref().map(Path::new), &extra, query, kind, most).await));
            }
            "images.read" => {
                let engine = self.clone();
                let path = match given::<String>(params, "path") {
                    Ok(path) => path,
                    Err(error) => return encode::<String>(id, Err(error)),
                };
                let max_px = params["maxPx"].as_u64().and_then(|n| u32::try_from(n).ok()).filter(|&n| n > 0);
                let res = tokio::task::spawn_blocking(move || engine.store.read_image_resized(&path, max_px))
                    .await
                    .unwrap_or_else(|e| Err(format!("Umbratic could not read its data: {e}.")));
                return encode(id, res);
            }
            "projects.readPicture" => {
                let engine = self.clone();
                let path = match given::<String>(params, "path") {
                    Ok(path) => path,
                    Err(error) => return encode::<String>(id, Err(error)),
                };
                let res = tokio::task::spawn_blocking(move || engine.store.preview_project_picture(&path))
                    .await
                    .unwrap_or_else(|e| Err(format!("Umbratic could not read its data: {e}.")));
                return encode(id, res);
            }
            "channels.setDraft" => {
                let engine = self.clone();
                let ch_id = match given::<String>(params, "id") {
                    Ok(id) => id,
                    Err(error) => return encode::<Value>(id, Err(error)),
                };
                let body = match given::<String>(params, "body") {
                    Ok(body) => body,
                    Err(error) => return encode::<Value>(id, Err(error)),
                };
                let body = if body.len() > 262_144 { body.chars().take(65_536).collect::<String>() } else { body };
                let res = tokio::task::spawn_blocking(move || engine.store.set_draft(&ch_id, &body).map(|()| Value::Null))
                    .await
                    .unwrap_or_else(|e| Err(format!("Umbratic could not read or write its data: {e}.")));
                return encode(id, res);
            }
            "channels.setDraftImages" => {
                let engine = self.clone();
                let ch_id = match given::<String>(params, "id") {
                    Ok(id) => id,
                    Err(error) => return encode::<Value>(id, Err(error)),
                };
                let images = match given::<Vec<ImageAttachment>>(params, "images") {
                    Ok(images) => images,
                    Err(error) => return encode::<Value>(id, Err(error)),
                };
                let res = tokio::task::spawn_blocking(move || engine.store.set_draft_images(&ch_id, &images).map(|()| Value::Null))
                    .await
                    .unwrap_or_else(|e| Err(format!("Umbratic could not read or write its data: {e}.")));
                return encode(id, res);
            }
            "channels.draftImages" => {
                let engine = self.clone();
                let ch_id = match given::<String>(params, "id") {
                    Ok(id) => id,
                    Err(error) => return encode::<Vec<ImageAttachment>>(id, Err(error)),
                };
                let res = tokio::task::spawn_blocking(move || engine.store.draft_images(&ch_id))
                    .await
                    .unwrap_or_else(|e| Err(format!("Umbratic could not read its data: {e}.")));
                return encode(id, res);
            }
            "logs.read" => {
                let folder = crate::logging::folder(&self.data_dir);
                let id_wire = id.clone();
                return tokio::task::spawn_blocking(move || {
                    let text = crate::logging::tail(&folder, 512 * 1024);
                    encode(&id_wire, Ok(json!({"path": folder.to_string_lossy(), "text": text})))
                })
                .await
                .unwrap_or_else(|e| encode::<Value>(id, Err(format!("Umbratic could not read its data: {e}."))));
            }
            "dictation.devices" => {
                let id_wire = id.clone();
                return tokio::task::spawn_blocking(move || encode(&id_wire, Ok(crate::dictation::devices())))
                    .await
                    .unwrap_or_else(|e| encode::<Value>(id, Err(format!("Umbratic could not list microphones: {e}."))));
            }
            "local.list" => {
                let engine = self.clone();
                let id_wire = id.clone();
                return tokio::task::spawn_blocking(move || {
                    engine.local.rescan();
                    encode(&id_wire, Ok(engine.local.list()))
                })
                .await
                .unwrap_or_else(|e| encode::<Value>(id, Err(format!("Umbratic could not list local models: {e}."))));
            }
            "channels.read" => {
                let ch_id = match given::<String>(params, "id") {
                    Ok(id) => id,
                    Err(error) => return encode::<Value>(id, Err(error)),
                };
                let engine = self.clone();
                let res = tokio::task::spawn_blocking(move || {
                    if engine.store.mark_read(&ch_id)? {
                        engine.changed_channel(&ch_id);
                    }
                    Ok(Value::Null)
                })
                .await
                .unwrap_or_else(|e| Err(format!("Umbratic could not write its data: {e}.")));
                return encode(id, res);
            }
            "channels.rename" => {
                let ch_id = match given::<String>(params, "id") {
                    Ok(id) => id,
                    Err(error) => return encode::<Value>(id, Err(error)),
                };
                let name = match named(params, "chat") {
                    Ok(name) => name,
                    Err(error) => return encode::<Value>(id, Err(error)),
                };
                let engine = self.clone();
                let res = tokio::task::spawn_blocking(move || {
                    engine.store.rename_channel(&ch_id, &name)?;
                    engine.changed_channel(&ch_id);
                    Ok(Value::Null)
                })
                .await
                .unwrap_or_else(|e| Err(format!("Umbratic could not write its data: {e}.")));
                return encode(id, res);
            }
            "channels.autoContinue" => {
                let ch_id = match given::<String>(params, "id") {
                    Ok(id) => id,
                    Err(error) => return encode::<Value>(id, Err(error)),
                };
                let on = match given::<bool>(params, "on") {
                    Ok(on) => on,
                    Err(error) => return encode::<Value>(id, Err(error)),
                };
                // What goes on runs a CLI.
                self.ready().await;
                let engine = self.clone();
                let res = tokio::task::spawn_blocking(move || {
                    engine.store.set_auto_continue(&ch_id, on)?;
                    if on {
                        engine.go_on(engine.store.channel(&ch_id)?, crate::store::now());
                    }
                    engine.changed_channel(&ch_id);
                    Ok(Value::Null)
                })
                .await
                .unwrap_or_else(|e| Err(format!("Umbratic could not write its data: {e}.")));
                return encode(id, res);
            }
            "projects.reorder" => {
                let ids = match given::<Vec<String>>(params, "ids") {
                    Ok(ids) => ids,
                    Err(error) => return encode::<Value>(id, Err(error)),
                };
                let engine = self.clone();
                let res = tokio::task::spawn_blocking(move || {
                    engine.store.reorder_projects(&ids)?;
                    engine.changed();
                    Ok(Value::Null)
                })
                .await
                .unwrap_or_else(|e| Err(format!("Umbratic could not write its data: {e}.")));
                return encode(id, res);
            }
            "settings.set" => {
                let engine = self.clone();
                let params = params.clone();
                let id_wire = id.clone();
                return tokio::task::spawn_blocking(move || encode(&id_wire, engine.set_settings(&params)))
                    .await
                    .unwrap_or_else(|e| encode::<Settings>(id, Err(format!("Umbratic could not write its data: {e}."))));
            }
            "team.set" => {
                // The seats left open are filled from the CLIs that are there.
                self.ready().await;
                let engine = self.clone();
                let params = params.clone();
                let id_wire = id.clone();
                return tokio::task::spawn_blocking(move || {
                    let channel_id = params["channelId"].as_str();
                    let setup: TeamSetup = match serde_json::from_value(params.clone()) {
                        Ok(setup) => setup,
                        Err(_) => return encode::<Team>(&id_wire, Err("That team cannot be kept.".to_owned())),
                    };
                    encode(&id_wire, engine.set_team(channel_id, &setup))
                })
                .await
                .unwrap_or_else(|e| encode::<Team>(id, Err(format!("Umbratic could not write its data: {e}."))));
            }
            _ => {}
        }
        encode(id, Box::pin(self.call(method, params)).await)
    }

    /// Answers one request from the interface. `packages/app/src/protocol.ts` lists them.
    pub async fn call(self: &Arc<Self>, method: &str, params: &Value) -> Answer {
        self.ensure_unpacked_for_rpc(method, params).await?;
        // Pure local reads do not touch CLI paths or provider status, so answer them without waiting on CLI detection.
        match method {
            "snapshot" if params["fast"].as_bool() == Some(true) => return answer(self.snapshot()?),
            "approvals.list" => return answer(self.approvals_list()?),
            "approvals.remove" => return answer(self.remove_approval(&given::<String>(params, "id")?)?),
            "automations.list" => return answer(self.store.automations()?),
            "browse" => return answer(browse(params["path"].as_str(), params["files"].as_bool() == Some(true))?),
            "artifacts.list" => {
                let (data, project) = (self.data_dir.clone(), given::<String>(params, "projectId")?);
                let items = tokio::task::spawn_blocking(move || crate::artifacts::list(&data, &project)).await.map_err(|error| error.to_string())?;
                let themes = crate::previews::themes_for(self.settings().map(|s| s.theme).unwrap_or_default()).to_vec();
                crate::previews::warm_project(self.previews.clone(), self.data_dir.clone(), items.clone(), themes);
                return answer(items);
            }
            "artifacts.read" => return answer(self.artifact_file(Path::new(&given::<String>(params, "path")?)).await?),
            "artifacts.preview" => {
                let path = PathBuf::from(given::<String>(params, "path")?);
                let dark = params["dark"].as_bool().unwrap_or(false);
                if !crate::artifacts::holds(&self.data_dir, &path) {
                    return Ok(Value::Null);
                }
                return answer(self.previews.render(&self.data_dir, &path, dark).await);
            }
            "artifacts.remove" => {
                let project: String = given(params, "projectId")?;
                crate::artifacts::remove(&self.data_dir, &project, &given::<String>(params, "id")?)?;
                self.emit("artifacts", &json!({"projectId": project}));
                return Ok(Value::Null);
            }
            "files.read" => {
                let channel: String = given(params, "channelId")?;
                let path: String = given(params, "path")?;
                if crate::artifacts::holds(&self.data_dir, Path::new(&path)) {
                    return answer(self.artifact_file(Path::new(&path)).await?);
                }
                let file = self.channel_file(&channel, &path).await?;
                let Some(kind) = documents::kind(&file.path) else {
                    let view = tokio::task::spawn_blocking(move || file.text())
                        .await
                        .map_err(|error| format!("Umbratic could not read that file: {error}."))??;
                    return answer(view);
                };
                let shown = documents::view(kind, &file.path, file.size, &self.documents_dir()).await;
                return answer(FileView { document: Some(shown), ..file.empty(true) });
            }
            "files.page" => {
                let channel: String = given(params, "channelId")?;
                let path: String = given(params, "path")?;
                let file = if crate::artifacts::holds(&self.data_dir, Path::new(&path)) {
                    find_file(&self.data_dir.join("artifacts"), &path)?
                } else {
                    self.channel_file(&channel, &path).await?
                };
                let kind = documents::kind(&file.path).ok_or("This file has no pages to show.")?;
                let page = params["page"].as_u64().unwrap_or(0).min(u64::from(u32::MAX)) as usize;
                let width = params["width"].as_u64().unwrap_or(1000).min(u64::from(u32::MAX)) as u32;
                return answer(documents::page(kind, &file.path, file.size, &self.documents_dir(), page, width).await?);
            }
            "files.part" => return answer(self.file_part(params).await?),
            "files.find" => {
                let stored = self.store.channel(&given::<String>(params, "channelId")?)?;
                let extra: Vec<PathBuf> = stored.extra_folders.iter().map(PathBuf::from).collect();
                // A chat without a folder of the person's or extra folders works in a scratch folder, with nothing to find.
                if stored.folder.is_none() && extra.is_empty() {
                    return answer(Vec::<Found>::new());
                }
                let query = params["query"].as_str().unwrap_or_default();
                let kind = match params["kind"].as_str() {
                    Some("file") => Some(finder::FindKind::File),
                    Some("folder") => Some(finder::FindKind::Folder),
                    _ => None,
                };
                let most = params["most"].as_u64().unwrap_or(20).min(100) as usize;
                let paths = self.ready().await;
                return answer(finder::find(paths, stored.folder.as_deref().map(Path::new), &extra, query, kind, most).await);
            }
            "skills.list" => {
                let folder = self.skills_folder();
                let listed = tokio::task::spawn_blocking(move || skills::list(&folder))
                    .await
                    .map_err(|_| "Skills list stopped unexpectedly.".to_owned())?;
                return Ok(Self::skills_json(&listed));
            }
            "skills.get" => {
                let name: String = given(params, "name")?;
                let folder = self.skills_folder();
                let skill = tokio::task::spawn_blocking(move || skills::get(&folder, &name))
                    .await
                    .map_err(|_| "Skill reader stopped unexpectedly.".to_owned())??;
                return Ok(Self::skill_text_json(&skill));
            }
            "skills.save" => {
                let name: String = given(params, "name")?;
                let description: String = given(params, "description")?;
                let body: String = given(params, "body")?;
                let folder = self.skills_folder();
                let saved = tokio::task::spawn_blocking(move || skills::save(&folder, &name, &description, &body))
                    .await
                    .map_err(|_| "Skill writer stopped unexpectedly.".to_owned())??;
                self.skills_changed();
                return Ok(Self::skill_text_json(&saved));
            }
            "skills.remove" => {
                let name: String = given(params, "name")?;
                let folder = self.skills_folder();
                let removed = tokio::task::spawn_blocking(move || skills::remove(&folder, &name))
                    .await
                    .map_err(|_| "Skill removal stopped unexpectedly.".to_owned())??;
                if removed {
                    self.skills_changed();
                }
                return answer(removed);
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
                self.flush_steps().await;
                let limit = params["limit"].as_u64().map(|n| n as usize);
                let before_id = params["beforeId"].as_i64();
                return answer(self.store.steps_page(
                    &given::<String>(params, "channelId")?,
                    &given::<String>(params, "runId")?,
                    &given::<String>(params, "handle")?,
                    limit,
                    before_id,
                )?);
            }
            "steps.watch" => return Ok(Value::Null),
            "browser.list" => return answer(self.browsers.list()),
            "browser.watch" => return Ok(Value::Null),
            "computer.list" => return answer(self.computers.list()),
            "computer.watch" => return Ok(Value::Null),
            "board" => return answer(self.board_result()?),
            "channels.open" => return answer(self.open_channel_result(params)?),
            "channels.earlier" => return answer(self.earlier_messages_result(params)?),
            "channels.setDraft" => {
                let id: String = given(params, "id")?;
                let body: String = given(params, "body")?;
                let body = if body.len() > 262_144 { body.chars().take(65_536).collect::<String>() } else { body };
                self.store.set_draft(&id, &body)?;
                return Ok(Value::Null);
            }
            "channels.setDraftImages" => {
                let id: String = given(params, "id")?;
                let images: Vec<ImageAttachment> = given(params, "images")?;
                self.store.set_draft_images(&id, &images)?;
                return Ok(Value::Null);
            }
            "channels.draftImages" => return answer(self.store.draft_images(&given::<String>(params, "id")?)?),
            "images.read" => {
                let path = given::<String>(params, "path")?;
                let max_px = params["maxPx"].as_u64().and_then(|n| u32::try_from(n).ok()).filter(|&n| n > 0);
                return answer(self.store.read_image_resized(&path, max_px)?);
            }
            "projects.readPicture" => return answer(self.store.preview_project_picture(&given::<String>(params, "path")?)?),
            // For the window on this computer alone, as remote control below: a phone's session never reaches these.
            "logs.read" => {
                let folder = crate::logging::folder(&self.data_dir);
                let text = crate::logging::tail(&folder, 512 * 1024);
                return answer(json!({"path": folder.to_string_lossy(), "text": text}));
            }
            // The window on this computer says where its updater stands; a paired computer reads it and asks it to act.
            "updates.report" => {
                let state = params.get("state").cloned().filter(|state| !state.is_null());
                *held(&self.app_update) = state.clone();
                self.emit("updatestate", &state);
                return answer(json!({}));
            }
            "updates.get" => return answer(held(&self.app_update).clone()),
            "updates.ask" => {
                let what: String = given(params, "do")?;
                if !matches!(what.as_str(), "check" | "prepare" | "restart" | "open") {
                    return Err(format!("Unknown update step: {what}"));
                }
                if held(&self.app_update).is_none() {
                    return Err("Open Umbratic on that computer to update it from here.".to_owned());
                }
                self.emit("updateasked", &json!({"do": what}));
                return answer(json!({}));
            }
            "feedback.send" => {
                let kind: String = given(params, "kind")?;
                let message: String = given(params, "message")?;
                let logs = params.get("logs").and_then(Value::as_bool).unwrap_or(false);
                crate::feedback::send(&self.data_dir, &kind, &message, logs).await?;
                return Ok(Value::Null);
            }
            // Remote control, for the window on this computer alone: a phone's session never reaches these.
            "remote.get" => return self.remote.call(method, params).await,
            "remote.set" => return self.remote.call(method, params).await,
            "remote.tailscale" => return self.remote.call(method, params).await,
            "remote.relay" => return self.remote.call(method, params).await,
            "remote.forget" => return self.remote.call(method, params).await,
            "remote.pair" => return self.remote.call(method, params).await,
            "remote.revoke" => return self.remote.call(method, params).await,
            // The other computers this one reaches, for the window on this computer alone, as remote control above.
            "environments.list" => return answer(self.environments.list()),
            "environments.add" => return self.environments_changed(method, params),
            "environments.update" => return self.environments_changed(method, params),
            "environments.remove" => {
                if let Some(id) = params["id"].as_str() {
                    self.servers.forget(id);
                }
                return self.environments_changed(method, params);
            }
            // A server over SSH: set up and reached through a tunnel for the window here, or its tunnel closed.
            "environments.connect" => {
                let id: String = given(params, "id")?;
                let environment = self.environments.list().into_iter().find(|kept| kept.id == id).ok_or("That computer is not here anymore.")?;
                return answer(self.servers.open(&environment).await?);
            }
            "environments.serverUpdate" => {
                let id: String = given(params, "id")?;
                let environment = self.environments.list().into_iter().find(|kept| kept.id == id).ok_or("That computer is not here anymore.")?;
                return answer(self.servers.update(&environment).await?);
            }
            // What the person answered a question `ssh` asked (`serverprompt`); null for Cancel. `remember` keeps a
            // password or passphrase in the system's store of passwords.
            "environments.answer" => {
                let id: String = given(params, "id")?;
                let said = params.get("answer").and_then(Value::as_str).map(str::to_owned);
                let remember = params["remember"].as_bool() == Some(true);
                return answer(json!({"waiting": self.servers.answer(&id, said, remember)}));
            }
            "environments.disconnect" => {
                self.servers.close(&given::<String>(params, "id")?);
                return answer(json!({}));
            }
            "environments.resolve" => {
                let host: String = given(params, "host")?;
                return answer(json!({"ip": self.environments.resolve_host(&host).await}));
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
                *held(&self.browser_cache) = None;
                self.look_for_providers(paths).await;
                if params["updates"].as_bool() == Some(true) {
                    self.look_for_updates(paths).await;
                }
                let snap = self.snapshot()?;
                self.emit_snapshot(&snap);
                answer(snap)
            }
            "browser.download" => {
                self.download_chromium();
                Ok(Value::Null)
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
            "local.list" => {
                // The folder is looked at again: a model put there by hand is listed.
                self.local.rescan();
                answer(self.local.list())
            }
            "local.import" => {
                self.local.import(Path::new(&given::<String>(params, "path")?))?;
                answer(self.local.list())
            }
            "local.download" => {
                self.local.download(&given::<String>(params, "id")?)?;
                answer(self.local.list())
            }
            "local.cancel" => {
                self.local.cancel(&given::<String>(params, "id")?);
                answer(self.local.list())
            }
            "local.remove" => {
                self.local.remove(&given::<String>(params, "id")?).await?;
                answer(self.local.list())
            }
            "local.unload" => {
                match params["id"].as_str().filter(|id| !id.is_empty()) {
                    Some(id) => self.local.unload(id).await?,
                    None => self.local.unload_engine().await?,
                }
                answer(self.local.list())
            }
            "local.checkEngine" => {
                self.local.check_engine();
                answer(self.local.list())
            }
            "local.updateEngine" => {
                self.local.update_engine()?;
                answer(self.local.list())
            }
            "local.resetEngine" => {
                self.local.reset_engine().await?;
                answer(self.local.list())
            }
            "dictation.download" => {
                self.local.dictation_download()?;
                answer(self.local.list())
            }
            "dictation.remove" => {
                self.dictation.stop(None).await;
                self.local.dictation_remove().await;
                answer(self.local.list())
            }
            "dictation.start" => {
                let device = self.settings().ok().and_then(|s| s.dictation_device);
                let (told, listening) = (Arc::downgrade(self), Arc::downgrade(self));
                let id = self
                    .dictation
                    .start(
                        self.local.clone(),
                        device,
                        move |dictated| {
                            if let Some(engine) = told.upgrade() {
                                engine.dictated(&dictated);
                            }
                        },
                        move || listening.upgrade().is_some_and(|engine| engine.events.receiver_count() > 0),
                    )
                    .await?;
                Ok(json!({"id": id}))
            }
            "dictation.stop" => Ok(json!({"text": self.dictation.stop(Some(given(params, "id")?)).await})),
            "dictation.devices" => answer(crate::dictation::devices()),
            "shell.run" => {
                let stored = self.store.channel(&given::<String>(params, "channelId")?)?;
                let command: String = given(params, "command")?;
                let lang = params["lang"].as_str();
                let folder = self.folder_of(&stored);
                let cwd = if Self::isolated(&stored) && worktrees::team_dir(&self.data_dir, &stored.id).is_dir() {
                    worktrees::existing_team_cwd(paths, &self.data_dir, &folder, &stored.id).await.unwrap_or(folder)
                } else {
                    folder
                };
                let told = Arc::downgrade(self);
                let id = self.shells.run(&cwd, &command, lang, move |payload| {
                    if let Some(engine) = told.upgrade() {
                        engine.shell_event(&payload);
                    }
                })?;
                Ok(json!({"id": id}))
            }
            "shell.write" => {
                let id: String = given(params, "id")?;
                let text: String = given(params, "text")?;
                self.shells.write(&id, &text)?;
                Ok(Value::Null)
            }
            "shell.stop" => {
                let id: String = given(params, "id")?;
                self.shells.stop(&id);
                Ok(Value::Null)
            }
            "dictation.transcribe" => {
                let audio: String = given(params, "audio")?;
                if audio.len() > 22 * 1024 * 1024 {
                    return Err("Recording is too long to transcribe.".to_owned());
                }
                let wav = crate::store::decode_base64(&audio).map_err(|_| "Recording could not be decoded.".to_owned())?;
                if wav.len() > 16 * 1024 * 1024 {
                    return Err("Recording is too long to transcribe.".to_owned());
                }
                let local = self.local.clone();
                let text = crate::dictation::transcribe_whole(&wav, move |piece| {
                    let local = local.clone();
                    async move { local.transcribe(&piece).await }
                })
                .await?;
                Ok(json!({"text": text}))
            }
            "dictation.feed" => {
                let id: Option<u64> = given(params, "id")?;
                let audio: String = given(params, "audio")?;
                if audio.len() > 4 * 1024 * 1024 {
                    return Err("Recording is too long to send at once.".to_owned());
                }
                let pcm = crate::store::decode_base64(&audio).map_err(|_| "Recording could not be decoded.".to_owned())?;
                let end = params["end"].as_bool().unwrap_or(false);
                answer(self.fed.feed(self.local.clone(), id, &pcm, end).await?)
            }
            "artifacts.claude" => {
                let refresh = params["refresh"] == true;
                let listed = crate::artifacts::claude(paths, &self.data_dir, refresh).await?;
                if refresh {
                    let themes = crate::previews::themes_for(self.settings().map(|s| s.theme).unwrap_or_default()).to_vec();
                    let engine = self.clone();
                    crate::previews::warm_claude(self.previews.clone(), self.data_dir.clone(), listed.items.clone(), themes, move |url, version| {
                        let engine = engine.clone();
                        async move { crate::artifacts::claude_read(engine.paths(), &engine.data_dir, &url, &version).await }
                    });
                }
                answer(listed)
            }
            "artifacts.claudeRead" => {
                let (url, version): (String, String) = (given(params, "url")?, given(params, "version")?);
                let file = crate::artifacts::claude_read(paths, &self.data_dir, &url, &version).await?;
                answer(self.artifact_file(&file).await?)
            }
            "artifacts.claudePreview" => {
                let (url, version): (String, String) = (given(params, "url")?, given(params, "version")?);
                let dark = params["dark"].as_bool().unwrap_or(false);
                // Reading a page takes a little of the person's Claude plan: only the newest are read for their picture.
                if !crate::artifacts::claude_has_version(&self.data_dir, &url, &version) {
                    let listed = crate::artifacts::claude(paths, &self.data_dir, false).await?;
                    if !crate::previews::newest_pages(listed.items).iter().any(|item| item.url == url) {
                        return Ok(Value::Null);
                    }
                }
                match crate::artifacts::claude_read(paths, &self.data_dir, &url, &version).await {
                    Ok(file) => answer(self.previews.render(&self.data_dir, &file, dark).await),
                    Err(error) => {
                        crate::log_debug!("previews", "claude artifact preview failed for {url}: {error}");
                        Ok(Value::Null)
                    }
                }
            }
            "automations.list" => answer(self.store.automations()?),
            "automations.set" => answer(self.set_automation(params)?),
            "automations.remove" => {
                let id: String = given(params, "id")?;
                self.delete_automation(&id)?.ok_or_else(|| format!("There is no automation {id}."))?;
                Ok(Value::Null)
            }
            "automations.run" => {
                let automation = self.store.automation(&given::<String>(params, "id")?)?;
                let _one = held(&self.firing);
                self.run_automation(automation, false)?;
                Ok(Value::Null)
            }
            "settings.set" => answer(self.set_settings(params)?),
            "app.reset" => answer(self.reset_all(paths).await?),
            "team.set" => {
                let channel_id = params["channelId"].as_str();
                let setup: TeamSetup = serde_json::from_value(params.clone()).map_err(|_| "That team cannot be kept.".to_owned())?;
                answer(self.set_team(channel_id, &setup)?)
            }
            "projects.create" => answer(self.create_project(params)?),
            "projects.update" => answer(self.update_project(params)?),
            "projects.remove" => {
                let id: String = given(params, "id")?;
                self.remove_project(&id, paths).await?;
                Ok(Value::Null)
            }
            "projects.reorder" => {
                let ids: Vec<String> = given(params, "ids")?;
                self.store.reorder_projects(&ids)?;
                self.changed();
                Ok(Value::Null)
            }
            "channels.create" => answer(self.create_team_chat(&given::<String>(params, "projectId")?)?),
            // What a usage limit pauses in a chat goes on by itself once the limit resets, or waits for `channels.continue`.
            "channels.autoContinue" => {
                let id: String = given(params, "id")?;
                let on: bool = given(params, "on")?;
                self.store.set_auto_continue(&id, on)?;
                if on {
                    self.go_on(self.store.channel(&id)?, crate::store::now());
                }
                self.changed_channel(&id);
                Ok(Value::Null)
            }
            "channels.continue" => {
                let stored = self.store.channel(&given::<String>(params, "id")?)?;
                let id = stored.id.clone();
                self.go_on(stored, i64::MAX);
                self.changed_channel(&id);
                Ok(Value::Null)
            }
            "channels.rename" => {
                let id: String = given(params, "id")?;
                self.store.rename_channel(&id, &named(params, "chat")?)?;
                self.changed_channel(&id);
                Ok(Value::Null)
            }
            "channels.remove" => {
                let id: String = given(params, "id")?;
                self.remove_channel(&id, paths).await?;
                Ok(Value::Null)
            }
            "channels.setFolder" => {
                let id: String = given(params, "id")?;
                let folder = folder_param(params)?;
                let extra = extra_folders_param(params)?;
                let stored = self.store.channel(&id)?;
                if self.busy(&id) {
                    return Err(STILL_BUSY.to_owned());
                }
                if stored.kind == ChannelKind::Dm && stored.folder != folder && self.store.newest(&id)? > 0 {
                    return Err("A direct chat keeps the folder it started in. Start a new direct chat for another one.".to_owned());
                }
                let extra = distinct_extra_folders(folder.as_deref(), extra.unwrap_or_else(|| stored.extra_folders.clone()));
                let folder_changed = stored.folder != folder;
                if folder_changed {
                    self.let_go(&stored, paths).await;
                    self.store.clear_sessions(&id)?;
                    self.store.set_channel_folder(&id, folder.as_deref())?;
                }
                if stored.extra_folders != extra {
                    self.store.set_extra_folders(&id, &extra)?;
                    if !folder_changed {
                        self.tell_lead_later(&id, team::folders_updated(&extra));
                    }
                }
                let channel = self.single_channel(&id)?;
                self.emit_channel(&channel);
                answer(channel)
            }
            "dms.create" => answer(self.create_direct_chat(params)?),
            "dms.setModel" => answer(self.set_direct_model(params)?),
            "dms.archive" => self.archive(params, true),
            "dms.unarchive" => self.archive(params, false),
            "dms.setWorkspace" => {
                let id: String = given(params, "id")?;
                let worktree: bool = given(params, "worktree")?;
                let stored = self.store.channel(&id)?;
                if stored.kind != ChannelKind::Dm {
                    return Err("Only a DM has a workspace to choose.".to_owned());
                }
                if self.store.newest(&id)? > 0 {
                    return Err("A chat keeps the workspace it started in. Start a new chat for another one.".to_owned());
                }
                self.store.set_channel_worktree(&id, worktree)?;
                let channel = self.single_channel(&id)?;
                self.emit_channel(&channel);
                answer(channel)
            }
            "dms.setEffort" => {
                let id: String = given(params, "id")?;
                let stored = self.store.channel(&id)?;
                let mut model = stored.model.filter(|_| stored.kind == ChannelKind::Dm).ok_or_else(|| "Only a DM has a model of its own.".to_owned())?;
                if let Some(effort) = params["effort"].as_str() {
                    model.effort = effort.to_owned();
                }
                if let Some(fast) = params["fast"].as_bool() {
                    model.fast = fast;
                }
                self.store.set_channel_model(&id, &model)?;
                let channel = self.single_channel(&id)?;
                self.emit_channel(&channel);
                answer(channel)
            }
            "channels.land" => {
                let id: String = given(params, "id")?;
                let action: LandingAction = given(params, "action")?;
                answer(self.land_channel(&id, action, paths).await?)
            }
            "channels.read" => {
                let id: String = given(params, "id")?;
                if self.store.mark_read(&id)? {
                    self.changed_channel(&id);
                }
                Ok(Value::Null)
            }
            "channels.git" => answer(self.git_state(&given::<String>(params, "id")?, paths).await?),
            "channels.compact" => answer(self.compact_channel(&given::<String>(params, "id")?, paths).await?),
            "send" => {
                let images: Vec<ImageAttachment> = match params.get("images") {
                    Some(value) if !value.is_null() => serde_json::from_value(value.clone()).map_err(|_| "That `images` value is not the right shape.".to_owned())?,
                    _ => Vec::new(),
                };
                let thread = params["threadId"].as_str();
                let queue = match &params["queue"] {
                    Value::Null => None,
                    Value::Bool(queue) => Some(*queue),
                    _ => return Err("That `queue` value is not the right shape.".to_owned()),
                };
                answer(self.send(&given::<String>(params, "channelId")?, &given::<String>(params, "body")?, &images, thread, queue)?)
            }
            "send.now" => {
                self.send_now(&given::<String>(params, "channelId")?)?;
                Ok(Value::Null)
            }
            "send.cancel" => {
                let channel_id = given::<String>(params, "channelId")?;
                let message_id = params["messageId"].as_str();
                answer(self.cancel_queued(&channel_id, message_id)?)
            }
            "channels.allow" => {
                let answers: Option<HashMap<String, String>> = params["answers"].as_object().map(|answers| {
                    answers.iter().filter_map(|(question, answer)| Some((question.clone(), answer.as_str()?.to_owned()))).collect()
                });
                let always = params["always"].as_bool() == Some(true);
                self.allow(&given::<String>(params, "channelId")?, &given::<String>(params, "id")?, given::<bool>(params, "allow")?, always, answers.as_ref())?;
                Ok(Value::Null)
            }
            "tasks.apply" => answer(self.apply_task(&given::<String>(params, "channelId")?, &given::<String>(params, "taskId")?).await?),
            "tasks.undo" => answer(self.undo_task(&given::<String>(params, "channelId")?, &given::<String>(params, "taskId")?).await?),
            "tasks.push" => answer(self.push_task(&given::<String>(params, "channelId")?, &given::<String>(params, "taskId")?).await?),
            "tasks.openPr" => answer(self.open_task_pr(&given::<String>(params, "channelId")?, &given::<String>(params, "taskId")?).await?),
            "tasks.diff" => answer(self.task_diff(&given::<String>(params, "channelId")?, &given::<String>(params, "taskId")?).await?),
            "stop" => {
                let channel_id: String = given(params, "channelId")?;
                match params["taskId"].as_str() {
                    Some(task_id) => {
                        let kept = self.stop_task(&channel_id, task_id).await?;
                        let person = team::user_handle(&self.settings()?.user_name);
                        let named = team::named_task(&kept.task.id, &kept.task.title);
                        self.tell_lead(&channel_id, Item::plain(team::person_stopped(&person, &named), Vec::new(), false, None));
                    }
                    None => self.stop(&channel_id, true).await,
                }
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

    // ---- Channels and DMs

    /// The folder a channel works in: its own, or its scratch folder.
    /// Where the file viewer keeps what it converts.
    fn documents_dir(&self) -> PathBuf {
        self.data_dir.join("tmp").join("documents")
    }

    /// The file `reference` names for a channel: in its team's worktree once it has one, else in its folder.
    async fn channel_file(self: &Arc<Self>, channel: &str, reference: &str) -> Answer<WorkspaceFile> {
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

    /// A file outside a chat's folder that one of its agents read or changed there, such as an automation's own notes: the
    /// only ones outside it the file viewer opens. A reply often gives just the name; the agent's steps have the path.
    fn file_touched(&self, channel: &str, reference: &str) -> Option<WorkspaceFile> {
        let cleaned = strip_line_suffix(reference).trim();
        let wanted = cleaned.strip_prefix("~/").or_else(|| cleaned.strip_prefix("./")).unwrap_or(cleaned);
        if wanted.is_empty() || Path::new(wanted).components().any(|part| part == std::path::Component::ParentDir) {
            return None;
        }
        let path = self.store.files_touched(channel, wanted).ok()?.into_iter().find(|path| path.is_file())?;
        find_file(path.parent()?, path.to_str()?).ok()
    }

    /// The piece of a video that starts at `offset`, for the file viewer to play.
    async fn file_part(self: &Arc<Self>, params: &Value) -> Answer<crate::model::FilePart> {
        let file = self.channel_file(&given::<String>(params, "channelId")?, &given::<String>(params, "path")?).await?;
        if documents::kind(&file.path) != Some(documents::Kind::Video) {
            return Err("This file is not a video.".to_owned());
        }
        let offset = params["offset"].as_u64().unwrap_or(0);
        tokio::task::spawn_blocking(move || crate::videos::part(&file.path, offset).map(|bytes| crate::model::FilePart { data: crate::store::encode_base64(&bytes) }))
            .await
            .map_err(|error| format!("Umbratic could not read that file: {error}."))?
    }

    fn folder_of(&self, stored: &StoredChannel) -> PathBuf {
        stored.folder.as_ref().map_or_else(|| self.store.scratch(&stored.id), PathBuf::from)
    }

    /// The git branch a chat's model works on, for the buttons over the message box. None without a folder of the
    /// person's, outside a repository, or before a chat in a worktree of its own has one; it then lands on the branch
    /// the person's folder is on, as its landing card does.
    async fn git_state(&self, id: &str, paths: &Paths) -> Answer<Option<GitState>> {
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
    fn team_now(&self, stored: &StoredChannel) -> Team {
        Self::team_of(stored, &self.setup(), &connected(&held(&self.providers)))
    }

    /// Whether a channel's runs work in a git worktree of its own: a channel's team always, a DM when set to.
    fn isolated(stored: &StoredChannel) -> bool {
        stored.kind == ChannelKind::Channel || stored.worktree
    }

    /// Whether a stored chat is a DM with `model` of `provider`.
    fn chats_with(stored: &StoredChannel, provider: ProviderId, model: &str) -> bool {
        stored.kind == ChannelKind::Dm && stored.model.as_ref().is_some_and(|seat| seat.provider == provider && seat.model == model)
    }

    /// Stops a channel's run and removes the worktrees it had, with what the engine kept in memory for it.
    async fn let_go(&self, stored: &StoredChannel, paths: &Paths) {
        self.stop(&stored.id, false).await;
        held(&self.contexts).remove(&stored.id);
        held(&self.handoffs).remove(&stored.id);
        held(&self.merge_locks).remove(&stored.id);
        let folder = self.folder_of(stored);
        let repo_lock = self.repo_lock_for_folder(paths, &folder).await;
        let _repo = repo_lock.lock().await;
        worktrees::cleanup_channel(paths, &self.data_dir, &folder, &stored.id, stored.branch.as_deref(), stored.base_branch.as_deref()).await;
    }

    /// Unpacks any packed archived chat referenced by `method`/`params` before the handler touches its rows,
    /// and notes recent reads on archived chats so the sweep waits before re-packing them.
    async fn ensure_unpacked_for_rpc(self: &Arc<Self>, method: &str, params: &Value) -> Answer<()> {
        if matches!(
            method,
            "dms.archive"
                | "channels.remove"
                | "channels.setDraft"
                | "channels.setDraftImages"
                | "channels.draftImages"
                | "channels.git"
                | "channels.rename"
                | "channels.autoContinue"
                | "dms.setModel"
                | "dms.setEffort"
                | "dms.setWorkspace"
                | "projects.update"
                | "projects.remove"
                | "projects.reorder"
                | "automations.remove"
                | "automations.set"
                | "dictation.stop"
        ) {
            return Ok(());
        }
        let mut to_unpack: Vec<String> = Vec::new();
        let mut seen: Vec<String> = Vec::new();
        for key in ["channelId", "id"] {
            if let Some(id) = params[key].as_str() {
                if !seen.iter().any(|s| s == id) {
                    seen.push(id.to_owned());
                    if self.store.is_packed(id) {
                        to_unpack.push(id.to_owned());
                    }
                }
            }
        }
        if let Some(arr) = params["ids"].as_array() {
            for item in arr {
                if let Some(id) = item.as_str() {
                    if !seen.iter().any(|s| s == id) {
                        seen.push(id.to_owned());
                        if self.store.is_packed(id) {
                            to_unpack.push(id.to_owned());
                        }
                    }
                }
            }
        }
        if !to_unpack.is_empty() {
            let engine = self.clone();
            tokio::task::spawn_blocking(move || -> Answer<()> {
                for id in to_unpack {
                    engine.store.unpack_channel(&id)?;
                }
                Ok(())
            })
            .await
            .map_err(|e| format!("Umbratic could not unpack this archived chat: {e}."))??;
        }
        if matches!(method, "channels.open" | "channels.earlier" | "steps") {
            let now_ms = crate::store::now();
            for id in seen {
                if self.store.channel(&id).is_ok_and(|ch| ch.archived) {
                    held(&self.archived_opened).insert(id, now_ms);
                }
            }
        }
        Ok(())
    }

    /// Removes a channel completely (worktrees, in-memory state, DB rows, folders, and background page reclamation).
    async fn remove_channel(self: &Arc<Self>, id: &str, paths: &Paths) -> Answer<bool> {
        if let Ok(stored) = self.store.channel(id) {
            self.let_go(&stored, paths).await;
        }
        held(&self.streams).retain(|(ch, _), _| ch != id);
        held(&self.later).remove(id);
        held(&self.asked_since).remove(id);
        held(&self.archived_opened).remove(id);
        let engine = self.clone();
        let remove_id = id.to_owned();
        let deleted = tokio::task::spawn_blocking(move || engine.store.remove_channel_fast(&remove_id))
            .await
            .unwrap_or_else(|e| Err(format!("Umbratic could not read or write its data: {e}.")))?;
        self.changed();
        // Its automations went with it.
        self.automations_changed();
        if deleted {
            let engine = self.clone();
            tokio::task::spawn_blocking(move || engine.store.reclaim_removed_channel());
        }
        Ok(deleted)
    }

    /// Archives the chats `ids` names, or brings them back, and tells each window of each one that changed.
    /// Newly archived chats are packed off the async runtime.
    fn archive(self: &Arc<Self>, params: &Value, archived: bool) -> Answer<Value> {
        let ids: Vec<String> = given(params, "ids")?;
        let changed = self.store.set_archived(&ids, archived)?;
        if archived && !changed.is_empty() {
            for id in &changed {
                held(&self.archived_opened).remove(id);
            }
            if let Ok(runtime) = tokio::runtime::Handle::try_current() {
                let engine = self.clone();
                // One whose agents still work is packed by a later sweep.
                let to_pack: Vec<String> = changed.iter().filter(|id| !self.busy(id)).cloned().collect();
                runtime.spawn_blocking(move || {
                    let mut packed_any = false;
                    for id in to_pack {
                        if let Ok(true) = engine.store.pack_channel(&id) {
                            packed_any = true;
                        }
                    }
                    if packed_any {
                        engine.store.reclaim_removed_channel();
                    }
                });
            }
        }
        if changed.len() > 1 {
            self.changed();
        } else if let Some(id) = changed.first() {
            self.changed_channel(id);
        }
        Ok(Value::Null)
    }

    /// Runs the archive sweep once at wall-clock time `now_ms`:
    /// 1. Auto-archives idle chats older than `settings.auto_archive_hours` (when non-zero), respecting all exemptions.
    /// 2. Packs newly archived chats and re-packs opened archived chats idle for `ARCHIVE_REPACK_AFTER_MS`.
    /// 3. Deletes chats archived for at least 30 days, unless they own an automation or have unlanded/indeterminate git work.
    pub async fn sweep_archives(self: &Arc<Self>, now_ms: i64, paths: &Paths) -> Answer<(Vec<String>, Vec<String>, usize)> {
        const HOUR_MS: i64 = 60 * 60 * 1000;
        const DELETE_AFTER_MS: i64 = 30 * 24 * HOUR_MS;
        const REPACK_AFTER_MS: i64 = HOUR_MS;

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
            let asks = held(&self.asks).keys().cloned().collect::<HashSet<_>>();
            let busy_with_queued: HashSet<String> = {
                let mut set = HashSet::new();
                for (id, run) in held(&self.runs).iter() {
                    set.insert(id.clone());
                    if !run.waiting.is_empty() {
                        set.insert(id.clone());
                    }
                }
                for (ch, _) in held(&self.workers).keys() {
                    set.insert(ch.clone());
                }
                for (ch, _) in held(&self.reviews).keys() {
                    set.insert(ch.clone());
                }
                set
            };
            for ch in &channels {
                if ch.archived {
                    continue;
                }
                if busy_with_queued.contains(&ch.id)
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
                let last_activity = latest_msgs
                    .get(&ch.id)
                    .copied()
                    .unwrap_or(0)
                    .max(ch.replied_at.unwrap_or(0))
                    .max(ch.created_at)
                    .max(ch.unarchived_at.unwrap_or(0));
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

        // 2. Pack newly archived chats and re-pack opened archived chats that have not been opened recently.
        let mut to_pack: Vec<String> = Vec::new();
        {
            let opened = held(&self.archived_opened);
            for ch in &channels {
                if !ch.archived && !archived.iter().any(|id| id == &ch.id) {
                    continue;
                }
                if self.store.is_packed(&ch.id) || self.busy(&ch.id) || current.as_deref() == Some(ch.id.as_str()) {
                    continue;
                }
                if let Some(&opened_at) = opened.get(&ch.id) {
                    if now_ms - opened_at < REPACK_AFTER_MS {
                        continue;
                    }
                }
                to_pack.push(ch.id.clone());
            }
            for id in &archived {
                if !to_pack.iter().any(|existing| existing == id) && !self.store.is_packed(id) {
                    to_pack.push(id.clone());
                }
            }
        }
        let repacked = if to_pack.is_empty() {
            0
        } else {
            let engine = self.clone();
            tokio::task::spawn_blocking(move || {
                let mut count = 0usize;
                for id in to_pack {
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
            })
            .await
            .unwrap_or(0)
        };

        // 3. Delete chats archived for 30+ days (even when auto-archive is off), keeping any with automations or
        //    unlanded/indeterminate git work.
        let mut deleted = Vec::new();
        for ch in channels {
            if !ch.archived {
                continue;
            }
            let Some(archived_at) = ch.archived_at else {
                continue;
            };
            if now_ms - archived_at < DELETE_AFTER_MS {
                continue;
            }
            // The chat on screen is not taken away while it is read.
            if automations.contains(&ch.id) || self.busy(&ch.id) || current.as_deref() == Some(ch.id.as_str()) {
                continue;
            }
            let folder = self.folder_of(&ch);
            if worktrees::has_unlanded_work(paths, &self.data_dir, &folder, &ch.id, ch.branch.as_deref(), ch.base_branch.as_deref()).await {
                continue;
            }
            // Recheck right before deleting that it is still archived, past its time, and owns no automation.
            let Ok(fresh) = self.store.channel(&ch.id) else {
                continue;
            };
            if self.busy(&ch.id) || !fresh.archived || fresh.archived_at.is_none_or(|at| now_ms - at < DELETE_AFTER_MS) {
                continue;
            }
            if self.store.automation_channel_ids()?.contains(&ch.id) {
                continue;
            }
            if self.remove_channel(&ch.id, paths).await? {
                deleted.push(ch.id);
            }
        }

        Ok((archived, deleted, repacked))
    }

    /// Background hourly sweep that archives idle chats, packs archived ones, and deletes those archived 30+ days.
    /// Compares wall-clock times so it catches up promptly after the computer wakes from sleep.
    pub async fn keep_sweeping_archives(self: Arc<Self>) {
        const CHECK_EVERY: Duration = Duration::from_secs(60);
        const INTERVAL_MS: i64 = 60 * 60 * 1000;
        const INITIAL_DELAY: Duration = Duration::from_secs(30);

        let paths = self.ready().await;
        tokio::time::sleep(INITIAL_DELAY).await;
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

    /// Creates a project, copying its picture file if one is given.
    fn create_project(&self, params: &Value) -> Answer<Project> {
        let name = named(params, "project")?;
        let folder = folder_param(params)?;
        let extra = distinct_extra_folders(folder.as_deref(), extra_folders_param(params)?.unwrap_or_default());
        let seed = params["seed"]
            .as_str()
            .map(str::trim)
            .filter(|seed| !seed.is_empty())
            .map(str::to_owned)
            .unwrap_or_else(|| random_id(8));
        let picture = match params.get("picture") {
            None | Some(Value::Null) => None,
            Some(Value::String(path)) if path.trim().is_empty() => None,
            Some(Value::String(path)) => Some(path.as_str()),
            Some(_) => return Err("That `picture` value is not the right shape.".to_owned()),
        };
        let stored = self.store.add_project(&name, folder.as_deref(), &extra, &seed, picture)?;
        self.changed();
        Ok(Project::from(&stored))
    }

    /// Updates the named fields of a project and keeps the rest.
    fn update_project(&self, params: &Value) -> Answer<Project> {
        let id: String = given(params, "id")?;
        let existing = self.store.project(&id)?;
        let name = match params.get("name") {
            None | Some(Value::Null) => existing.name.clone(),
            Some(_) => named(params, "project")?,
        };
        let folder = if params.get("folder").is_some() {
            folder_param(params)?
        } else {
            existing.folder.clone()
        };
        let extra = if params.get("extraFolders").is_some_and(|v| !v.is_null()) {
            extra_folders_param(params)?.unwrap_or_default()
        } else {
            existing.extra_folders.clone()
        };
        let extra = distinct_extra_folders(folder.as_deref(), extra);
        let notes = match params.get("notes") {
            None | Some(Value::Null) => None,
            Some(Value::String(notes)) if notes.chars().count() > MOST_NOTES => return Err(format!("Notes can be at most {MOST_NOTES} characters.")),
            Some(Value::String(notes)) => Some(notes.as_str()),
            Some(_) => return Err("That `notes` value is not the right shape.".to_owned()),
        };
        let seed = match params.get("seed") {
            None | Some(Value::Null) => existing.seed.clone(),
            Some(Value::String(seed)) if !seed.trim().is_empty() => seed.trim().to_owned(),
            Some(_) => return Err("That `seed` value is not the right shape.".to_owned()),
        };
        let mut old_picture_to_remove: Option<String> = None;
        let picture = match params.get("picture") {
            None => existing.picture.clone(),
            Some(Value::Null) => {
                old_picture_to_remove = existing.picture.clone();
                None
            }
            Some(Value::String(path)) if path.trim().is_empty() => {
                old_picture_to_remove = existing.picture.clone();
                None
            }
            Some(Value::String(path)) if existing.picture.as_deref() == Some(path.as_str()) => existing.picture.clone(),
            Some(Value::String(path)) => {
                let copied = self.store.save_project_picture(&id, path)?;
                old_picture_to_remove = existing.picture.clone();
                Some(copied)
            }
            Some(_) => return Err("That `picture` value is not the right shape.".to_owned()),
        };
        let updated = match self.store.update_project(&id, &name, folder.as_deref(), &extra, &seed, picture.as_deref(), notes) {
            Ok(updated) => updated,
            Err(error) => {
                if let Some(copied) = picture.as_deref().filter(|p| existing.picture.as_deref() != Some(*p)) {
                    self.store.remove_project_picture(copied);
                }
                return Err(error);
            }
        };
        if let Some(old) = old_picture_to_remove {
            self.store.remove_project_picture(&old);
        }
        let updated = Project::from(&updated);
        self.changed();
        Ok(updated)
    }

    /// Removes a project and all its chats, letting go of each chat as `channels.remove` does.
    async fn remove_project(self: &Arc<Self>, id: &str, paths: &Paths) -> Answer<()> {
        let chats: Vec<StoredChannel> = self
            .store
            .channels()?
            .into_iter()
            .filter(|ch| ch.project_id == id)
            .collect();
        for stored in &chats {
            self.let_go(stored, paths).await;
            held(&self.streams).retain(|(ch, _), _| ch != &stored.id);
            held(&self.later).remove(&stored.id);
            held(&self.asked_since).remove(&stored.id);
        }
        let engine = self.clone();
        let project_id = id.to_owned();
        let deleted = tokio::task::spawn_blocking(move || engine.store.remove_project_fast(&project_id))
            .await
            .unwrap_or_else(|e| Err(format!("Umbratic could not read or write its data: {e}.")))?;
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

    /// Stops every active run, wipes the database, old data folders, skills and environments, vacuums SQLite, and
    /// starts afresh with a `Default` project (no folder) and one empty chat.
    async fn reset_all(self: &Arc<Self>, paths: &Paths) -> Answer<Project> {
        let channels = self.store.channels().unwrap_or_default();
        for stored in &channels {
            self.let_go(stored, paths).await;
        }
        self.browsers.shutdown();
        self.computers.shutdown();
        held(&self.streams).clear();
        held(&self.later).clear();
        held(&self.asked_since).clear();
        held(&self.contexts).clear();
        held(&self.handoffs).clear();
        held(&self.merge_locks).clear();
        self.flush_steps_sync(Duration::from_secs(2));
        let engine = self.clone();
        let (project, _chat) = tokio::task::spawn_blocking(move || engine.store.reset_all("Default", NEW_CHAT, CURRENT))
            .await
            .unwrap_or_else(|e| Err(format!("Umbratic could not reset its data: {e}.")))?;
        self.environments.clear();
        self.emit("environments", &Vec::<crate::model::Environment>::new());
        held(&self.approvals).clear();
        self.emit("approvals", &Value::Null);
        self.changed();
        self.automations_changed();
        self.skills_changed();
        Ok(Project::from(&project))
    }

    /// A new team chat in `project_id` on its folders, copying the stored team setup of the project's newest team chat.
    /// Reuses a still-empty team chat in the project as it is.
    fn create_team_chat(&self, project_id: &str) -> Answer<Channel> {
        let project = self.store.project(project_id)?;
        let data = self.store.snapshot_data(SETTINGS, CURRENT)?;
        if let Some(empty) = data.channels.iter().find(|ch| {
            ch.project_id == project_id
                && ch.kind == ChannelKind::Channel
                && !ch.archived
                && !ch.automation
                && ch.name == NEW_CHAT
                && ch.draft.as_deref().is_none_or(|d| d.trim().is_empty())
                && !ch.draft_images
                && ch.last_seq == 0
        }) {
            return self.single_channel(&empty.id);
        }
        let last = data
            .channels
            .iter()
            .filter(|ch| ch.project_id == project_id && ch.kind == ChannelKind::Channel)
            .max_by_key(|ch| (ch.replied_at.unwrap_or(ch.created_at), ch.created_at));
        let auto_continue = last.is_none_or(|ch| ch.auto_continue);
        let inherited_team = last.and_then(|ch| ch.team.clone());
        let created = self.store.add_channel(project_id, ChannelKind::Channel, NEW_CHAT, project.folder.as_deref(), None, false)?;
        if !project.extra_folders.is_empty() {
            self.store.set_extra_folders(&created.id, &project.extra_folders)?;
        }
        if let Some(team) = inherited_team {
            self.store.set_channel_team(&created.id, &team)?;
        }
        if !auto_continue {
            self.store.set_auto_continue(&created.id, false)?;
        }
        self.changed();
        self.single_channel(&created.id)
    }

    /// A new direct chat in `project_id` on its folders. Without a model, inherits from the project's newest direct
    /// chat, else the newest direct chat anywhere, else the first signed-in CLI's default. Reuses a still-empty direct
    /// chat in the project, updating it to the asked model.
    fn create_direct_chat(&self, params: &Value) -> Answer<Channel> {
        let project_id: String = given(params, "projectId")?;
        let project = self.store.project(&project_id)?;
        let data = self.store.snapshot_data(SETTINGS, CURRENT)?;
        let has_provider = params.get("provider").is_some_and(|v| !v.is_null());
        let has_model = params.get("model").is_some_and(|v| !v.is_null());
        let seat = if has_provider || has_model {
            let provider: ProviderId = given(params, "provider")?;
            let model: String = given(params, "model")?;
            if model.trim().is_empty() {
                return Err("Choose a model.".to_owned());
            }
            let effort = match params["effort"].as_str() {
                Some(effort) => effort.to_owned(),
                None => self.settings()?.efforts.get(&format!("{}/{model}", provider.as_str())).cloned().unwrap_or_else(|| DEFAULT.to_owned()),
            };
            Seat { provider, model, effort, fast: params["fast"].as_bool() == Some(true) }
        } else {
            let newest_in = |only_project: Option<&str>| {
                data.channels
                    .iter()
                    .filter(|ch| {
                        ch.kind == ChannelKind::Dm
                            && !ch.automation
                            && ch.model.is_some()
                            && only_project.is_none_or(|pid| ch.project_id == pid)
                    })
                    .max_by_key(|ch| (ch.replied_at.unwrap_or(ch.created_at), ch.created_at))
                    .and_then(|ch| ch.model.clone())
            };
            let mut seat = newest_in(Some(&project_id)).or_else(|| newest_in(None)).map_or_else(
                || -> Answer<Seat> {
                    let providers = held(&self.providers);
                    let provider = providers
                        .iter()
                        .find(|p| p.installed && p.signed_in)
                        .or_else(|| providers.iter().find(|p| p.signed_in))
                        .ok_or_else(|| "Sign in to a CLI first.".to_owned())?;
                    let model = provider
                        .models
                        .iter()
                        .find(|m| m.default)
                        .or_else(|| provider.models.first())
                        .map(|m| m.id.clone())
                        .unwrap_or_else(|| DEFAULT.to_owned());
                    let effort = self.settings()?.efforts.get(&format!("{}/{model}", provider.id.as_str())).cloned().unwrap_or_else(|| DEFAULT.to_owned());
                    Ok(Seat { provider: provider.id, model, effort, fast: false })
                },
                Ok,
            )?;
            if let Some(effort) = params["effort"].as_str() {
                seat.effort = effort.to_owned();
            }
            if let Some(fast) = params["fast"].as_bool() {
                seat.fast = fast;
            }
            seat
        };
        if let Some(empty) = data.channels.iter().find(|ch| {
            ch.project_id == project_id
                && ch.kind == ChannelKind::Dm
                && !ch.archived
                && !ch.automation
                && ch.name == NEW_CHAT
                && ch.model.as_ref().is_some_and(|m| m.provider == seat.provider && m.model == seat.model)
                && ch.draft.as_deref().is_none_or(|d| d.trim().is_empty())
                && !ch.draft_images
                && ch.last_seq == 0
        }) {
            if empty.model.as_ref() != Some(&seat) {
                self.store.set_channel_model(&empty.id, &seat)?;
                self.changed_channel(&empty.id);
            }
            return self.single_channel(&empty.id);
        }
        let last = data.channels.iter().filter(|ch| ch.project_id == project_id && ch.kind == ChannelKind::Dm && !ch.automation).max_by_key(|ch| (ch.replied_at.unwrap_or(ch.created_at), ch.created_at));
        let created = self.store.add_channel(&project_id, ChannelKind::Dm, NEW_CHAT, project.folder.as_deref(), Some(&seat), false)?;
        if last.is_some_and(|ch| !ch.auto_continue) {
            self.store.set_auto_continue(&created.id, false)?;
        }
        if !project.extra_folders.is_empty() {
            self.store.set_extra_folders(&created.id, &project.extra_folders)?;
        }
        self.changed();
        self.single_channel(&created.id)
    }

    /// Puts a direct chat on another model, only before its first message.
    fn set_direct_model(&self, params: &Value) -> Answer<Channel> {
        let id: String = given(params, "id")?;
        let stored = self.store.channel(&id)?;
        if stored.kind != ChannelKind::Dm {
            return Err("Only a direct chat has a model of its own.".to_owned());
        }
        if self.store.newest(&id)? > 0 {
            return Err("A direct chat keeps the model it started with. Start a new direct chat for another one.".to_owned());
        }
        let provider: ProviderId = given(params, "provider")?;
        let model: String = given(params, "model")?;
        if model.trim().is_empty() {
            return Err("Choose a model.".to_owned());
        }
        let effort = match params["effort"].as_str() {
            Some(effort) => effort.to_owned(),
            None => self.settings()?.efforts.get(&format!("{}/{model}", provider.as_str())).cloned().unwrap_or_else(|| DEFAULT.to_owned()),
        };
        let seat = Seat { provider, model, effort, fast: params["fast"].as_bool() == Some(true) };
        self.store.set_channel_model(&id, &seat)?;
        let channel = self.single_channel(&id)?;
        self.emit_channel(&channel);
        Ok(channel)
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
        // Each on the heap: five of these futures side by side are more than a worker thread's stack holds in a debug build.
        let found = join_all(ProviderId::ALL.map(|id| Box::pin(providers::detect(id, paths)))).await;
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
                        found.limited_until = before.limited_until;
                    }
                }
                found.newer = newer(&found, &newest);
                found
            })
            .collect();
        self.sync_connected_history(&mut next);
        let cacheable: Vec<Provider> = next
            .iter()
            .map(|p| {
                let mut clean = p.clone();
                clean.busy = None;
                clean.link = None;
                clean.needs_code = false;
                clean.sign_in_code = None;
                clean.error = None;
                clean.limits.clear();
                clean.limited_until = None;
                clean
            })
            .collect();
        *known = next;
        drop(known);
        drop(newest);
        drop(jobs);
        if let Ok(raw) = serde_json::to_string(&cacheable) {
            let _ = self.store.set_setting(PROVIDERS_CACHE, &raw);
        }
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
                provider.limited_until = known.limited_until;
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
            engine.read_limits(id).await;
        });
    }

    /// Asks a CLI for its account and its limits now, and shows what it said.
    async fn read_limits(&self, id: ProviderId) {
        held(&self.asked).insert(id, (Some(Instant::now()), false));
        let (account, limits) = providers::account(id, self.paths()).await;
        let mut changed = false;
        {
            let mut providers = held(&self.providers);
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
            self.changed();
        }
    }

    /// Tells the windows what a dictation wrote so far, or all of it and how it ended.
    fn dictated(&self, dictated: &crate::model::Dictated) {
        self.emit("dictation", dictated);
    }

    /// Tells the windows where the local models stand, and when one became ready or went, lists OpenCode's anew.
    fn local_changed(&self, ready_changed: bool) {
        self.emit("local", &self.local.list());
        if ready_changed {
            self.provider(ProviderId::OpenCode, crate::local::list_in);
        }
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

    // ---- Usage limits

    /// Until when a CLI is at its usage limit, while it is.
    fn limited_until(&self, id: ProviderId) -> Option<i64> {
        let now = crate::store::now();
        held(&self.providers).iter().find(|known| known.id == id).and_then(|known| known.limited_until).filter(|until| *until > now)
    }

    /// Whether a turn of `provider` that failed with `error` stopped at the account's usage limit: its CLI says so, or a
    /// window of its limits is full. Then the CLI is at its limit until it resets (an hour when nothing says when), its
    /// limits are asked again then, and that time is returned.
    fn hit_limit(self: &Arc<Self>, provider: ProviderId, error: &str) -> Option<i64> {
        let now = crate::store::now();
        let said = providers::usage_limit(provider, error, now / 1000);
        let full: Option<Option<i64>> = {
            let providers = held(&self.providers);
            let limits = providers.iter().find(|known| known.id == provider).map(|known| known.limits.clone()).unwrap_or_default();
            let full: Vec<&Limit> = limits.iter().filter(|limit| limit.used >= 100.0).collect();
            (!full.is_empty()).then(|| full.iter().filter_map(|limit| limit.resets_at).max())
        };
        if said.is_none() && full.is_none() {
            return None;
        }
        let reset = said.flatten().or(full.flatten()).map(|seconds| seconds * 1000).filter(|at| *at > now);
        let until = reset.unwrap_or(now + LIMIT_WAIT);
        crate::log_info!("engine", "{} is at its usage limit until {until}", provider.as_str());
        self.provider(provider, |known| known.limited_until = Some(known.limited_until.map_or(until, |was| was.max(until))));
        self.wake_at(until);
        Some(until)
    }

    /// Wakes the engine at `at`, in milliseconds since 1970, to go on with what waited for a limit to reset.
    fn wake_at(self: &Arc<Self>, at: i64) {
        let engine = self.clone();
        tokio::spawn(async move {
            until(at, AUTOMATIONS_NAP, crate::store::now).await;
            engine.wake().await;
        });
    }

    /// A limit reset: each CLI whose time is up has its limits asked again, and the tasks and leads paused until now go on.
    async fn wake(self: &Arc<Self>) {
        let now = crate::store::now();
        let reset: Vec<ProviderId> = {
            let mut providers = held(&self.providers);
            let due = providers.iter_mut().filter(|known| known.limited_until.is_some_and(|until| until <= now));
            due.map(|known| {
                known.limited_until = None;
                known.id
            })
            .collect()
        };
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
    fn go_on(self: &Arc<Self>, stored: StoredChannel, by: i64) {
        for kept in self.store.paused_tasks().unwrap_or_default() {
            if kept.task.channel_id == stored.id && kept.task.resumes_at.is_none_or(|at| at <= by) {
                self.resume_task(kept);
            }
        }
        if stored.paused_until.is_some_and(|until| until <= by) {
            self.resume_lead(stored);
        }
    }

    /// Schedules what was paused when the engine last closed: each at its own time, or at once when that has passed.
    fn wake_paused(self: &Arc<Self>) {
        let tasks = self.store.paused_tasks().unwrap_or_default().into_iter().filter_map(|kept| kept.task.resumes_at);
        let channels = self.store.channels().unwrap_or_default().into_iter().filter_map(|stored| stored.paused_until);
        let mut times: Vec<i64> = tasks.chain(channels).collect();
        times.sort_unstable();
        times.dedup();
        for at in times {
            self.wake_at(at);
        }
    }

    /// What a worker on a task is told in a fresh session, on a CLI that has not seen the task: its brief, the thread
    /// so far, and what is changed in its folder already.
    async fn task_handoff(&self, context: &Context, kept: &StoredTask) -> String {
        let (brief, stands) = self.task_so_far(context, kept).await;
        team::carry_on(&brief, &stands)
    }

    /// A task's brief, and where it stands: the thread so far and what is changed in its folder already.
    async fn task_so_far(&self, context: &Context, kept: &StoredTask) -> (String, String) {
        let (cwd, _) = self.task_place(context, kept).await;
        // A skill removed since the task started is left out.
        let folder = self.skills_folder();
        let given: Vec<SkillText> = kept.skills.iter().filter_map(|name| skills::get(&folder, name).ok()).collect();
        let brief = team::worker_brief(&kept.task.handle, &cwd.display().to_string(), &context.extra_folders, kept.worktree.is_some(), kept.task.writes, &self.notes_for(&context.channel_id), &kept.task.request, &given);
        let thread: Vec<Message> = self
            .store
            .thread_messages(&context.channel_id, &kept.task.id)
            .unwrap_or_default()
            .into_iter()
            .filter(|message| !matches!(message.kind, MessageKind::Moved | MessageKind::Task))
            .collect();
        let mut stat = None;
        if kept.task.writes {
            let since: Vec<&str> = ["diff", "--stat"].into_iter().chain(kept.base.as_deref()).collect();
            stat = self.paths().git(&cwd, &since).await.ok().filter(|out| out.success).map(|out| out.stdout);
        }
        let stat = stat.filter(|stat| !stat.trim().is_empty());
        (brief, handoff::build_bounded_handoff(None, &thread, stat.as_deref()))
    }

    /// Pauses a task whose worker is at a usage limit, until `until`, and tells the lead.
    fn pause_task(self: &Arc<Self>, kept: &StoredTask, until: i64) {
        let channel_id = &kept.task.channel_id;
        let _ = self.store.pause_task(channel_id, &kept.task.id, until);
        self.task_changed(channel_id, &kept.task.id);
        self.tell_lead_later(channel_id, team::task_paused(&kept.task.handle, &team::named_task(&kept.task.id, &kept.task.title)));
        self.wake_at(until);
        self.changed_channel(channel_id);
    }

    /// A paused task goes on: its worker, on the seat it has now, starts a fresh session from where the task stands.
    fn resume_task(self: &Arc<Self>, kept: StoredTask) {
        let (channel_id, id) = (kept.task.channel_id.clone(), kept.task.id.clone());
        let Ok(Some(now)) = self.store.task(&channel_id, &id) else { return };
        if now.task.status != TaskStatus::Paused || held(&self.workers).contains_key(&(channel_id.clone(), id.clone())) {
            return;
        }
        let (Ok(stored), Ok(settings)) = (self.store.channel(&channel_id), self.settings()) else { return };
        let _ = self.store.set_task_status(&channel_id, &id, TaskStatus::Working);
        let _ = self.store.set_task_session(&channel_id, &id, None);
        let folder = self.folder_of(&stored);
        let context = self.context(stored, folder, &settings, task_run(&id));
        // On the seat its handle has now: one on Auto is seated again by the limits as they are.
        if let Some(agent) = context.agent(&now.task.handle) {
            let _ = self.store.set_task_seat(&channel_id, &id, None, &Author::from(agent));
        }
        let Ok(Some(kept)) = self.store.task(&channel_id, &id) else { return };
        let engine = self.clone();
        tokio::spawn(async move {
            let prompt = engine.task_handoff(&context, &kept).await;
            engine.tell_worker(context, &kept, prompt, Vec::new(), true);
        });
    }

    /// Pauses a channel's lead at its CLI's usage limit: what it was to read waits with the channel until
    /// that limit resets.
    fn pause_lead(self: &Arc<Self>, channel_id: &str, lead: ProviderId, until: i64, items: Vec<(String, bool)>) {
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
        self.start_run(&mut runs, stored, folder, &settings, run_id, items);
        drop(runs);
        self.changed_channel(&channel_id);
    }

    // ---- A run

    /// The person writes in a channel, or with `thread` in the thread of one of its tasks. While the lead is at work,
    /// `queue` says whether the message waits for the lead's answer (`true`) or steers the lead as it works (`false`);
    /// without it the `queueMessages` setting says.
    fn send(self: &Arc<Self>, channel_id: &str, body: &str, attachments: &[ImageAttachment], thread: Option<&str>, queue: Option<bool>) -> Answer<Message> {
        let body = body.trim();
        if body.is_empty() && attachments.is_empty() {
            return Err("There is nothing to send.".to_owned());
        }
        let mut stored = self.store.channel(channel_id)?;
        if let Some(task_id) = thread {
            return self.send_to_task(stored, task_id, body, attachments);
        }
        let settings = self.settings()?;
        let images = self.store.save_images(channel_id, attachments)?;
        // Writing in an archived chat brings it back.
        if stored.archived {
            self.store.set_archived(std::slice::from_ref(&stored.id), false)?;
            self.changed_channel(channel_id);
        }
        // A chat begins with its first message, which names it: one opened and left empty a day ago is from now.
        if self.store.newest(channel_id)? == 0 {
            let name = if stored.name == NEW_CHAT { chat_name(body) } else { None };
            self.store.begin_chat(channel_id, name.as_deref())?;
            if let Some(name) = name {
                stored.name = name;
            }
        }
        let folder = self.folder_of(&stored);
        if stored.folder.is_none() {
            std::fs::create_dir_all(&folder).map_err(|error| format!("Could not make a scratch folder: {error}."))?;
        }
        let direct = stored.kind == ChannelKind::Dm;
        // What the lead reads of it: a DM's agent the words themselves, a channel's lead who wrote them and where. A
        // command of its CLI's goes as written, as the CLI takes it only first.
        let text = if direct || team::is_command(body) { body.to_owned() } else { team::from_person(&team::user_handle(&settings.user_name), &stored.name, body) };

        let mut runs = held(&self.runs);
        let message = match runs.get_mut(channel_id) {
            // The lead is at work. What opens with the handle of a DM's subagent at work is for that subagent's next
            // turn. Anything else is the lead's: its CLI reads it as its turn runs if it can, and otherwise it is
            // what the lead reads next. With messages queued it is always next.
            Some(run) => {
                let mut draft = written(channel_id, &run.id, body, images.clone());
                let subagent = team::addressed(body).filter(|handle| run.asked.contains_key(handle));
                if let Some(handle) = &subagent {
                    draft.to = vec![handle.clone()];
                }
                let message = self.store.post(draft)?;
                match subagent.and_then(|handle| run.asked.get_mut(&handle)) {
                    Some(inbox) => inbox.push((body.to_owned(), images)),
                    None => {
                        let want_queue = queue.unwrap_or(settings.queue_messages);
                        let said = if direct { team::followup_prompt(&[body.to_owned()]) } else { text.clone() };
                        let read =
                            !want_queue && run.live.as_ref().is_some_and(|live| live.write(&message.id, &said, &text, &images));
                        if !read {
                            let item = if want_queue {
                                Item::plain(text, images, true, Some(message.id.clone()))
                            } else {
                                Item::steered(text, images, message.id.clone())
                            };
                            run.waiting.push(item);
                            // Steering on a CLI without live stdin intake interrupts the running turn as soon as its session can resume.
                            if !want_queue {
                                if run.resumes {
                                    run.interrupt.notify_waiters();
                                } else {
                                    run.interrupt_when_ready = true;
                                }
                            }
                        }
                    }
                }
                message
            }
            None => {
                let run_id = random_id(8);
                let message = self.store.post(written(channel_id, &run_id, body, images.clone()))?;
                // Writing to a lead paused at a usage limit has it try again, with what it was to read.
                let mut items: Vec<Item> = stored.paused_items.iter().map(|(text, person)| Item::plain(text.clone(), Vec::new(), *person, None)).collect();
                if stored.paused_until.is_some() {
                    self.store.set_channel_paused(channel_id, None, &[], &[])?;
                }
                items.push(Item::plain(text, images, true, None));
                self.start_run(&mut runs, stored, folder, &settings, run_id, items);
                message
            }
        };
        drop(runs);
        self.emit("message", &message);
        self.changed_channel(channel_id);
        Ok(message)
    }

    /// The person's messages that wait for the lead's next turn go to it now: written to its CLI, in order, while it
    /// reads as it works; otherwise (or when steered messages are still unread on a live CLI) its turn under way ends
    /// early and the next starts on them in the same session. Tasks' workers work on.
    fn send_now(&self, channel_id: &str) -> Answer<()> {
        let direct = self.store.channel(channel_id)?.kind == ChannelKind::Dm;
        let mut runs = held(&self.runs);
        let Some(run) = runs.get_mut(channel_id) else { return Ok(()) };
        match run.live.clone() {
            Some(live) => {
                let had_waiting = run.waiting.iter().any(|item| item.message.is_some());
                if had_waiting {
                    let mut writing = true;
                    let mut wrote_any = false;
                    run.waiting.retain(|item| {
                        let Some(id) = item.message.as_deref().filter(|_| writing) else { return true };
                        let said = if direct { team::followup_prompt(std::slice::from_ref(&item.text)) } else { item.text.clone() };
                        writing = live.write(id, &said, &item.text, &item.images);
                        if writing {
                            wrote_any = true;
                        }
                        !writing
                    });
                    if !wrote_any && run.resumes {
                        run.interrupt.notify_waiters();
                    }
                } else if !live.written().0.is_empty() && run.resumes {
                    // Unread steered messages are waiting in Claude's stdin: interrupt the current turn so
                    // `Live::drop` moves them into `run.waiting` and the next turn starts on them immediately.
                    run.interrupt.notify_waiters();
                } else {
                    return Ok(());
                }
            }
            None => {
                if !run.waiting.iter().any(|item| item.message.is_some()) {
                    return Ok(());
                }
                if run.resumes {
                    run.interrupt.notify_waiters();
                } else {
                    run.interrupt_when_ready = true;
                }
            }
        }
        drop(runs);
        self.changed_channel(channel_id);
        Ok(())
    }

    /// Removes one queued user message before the lead reads it, deletes its chat entry, and returns its original body
    /// so the UI can optionally place it back in the composer for editing.
    fn cancel_queued(&self, channel_id: &str, message_id: Option<&str>) -> Answer<Option<String>> {
        let removed_id = {
            let mut runs = held(&self.runs);
            let Some(run) = runs.get_mut(channel_id) else { return Ok(None) };
            let index = match message_id {
                Some(wanted) => run.waiting.iter().position(|item| item.message.as_deref() == Some(wanted)),
                None => run.waiting.iter().rposition(|item| item.message.is_some()),
            };
            let Some(index) = index else { return Ok(None) };
            let removed = run.waiting.remove(index);
            if !run.waiting.iter().any(|item| item.message.is_some()) {
                run.interrupt_when_ready = false;
            }
            removed.message
        };
        let Some(id) = removed_id else { return Ok(None) };
        let body = self.store.delete_message(channel_id, &id)?;
        self.emit("messageremoved", &json!({"channelId": channel_id, "messageId": id}));
        self.changed_channel(channel_id);
        Ok(body)
    }

    /// The person writes in a task's thread: its worker reads it in its session, and the lead hears of it.
    fn send_to_task(self: &Arc<Self>, stored: StoredChannel, task_id: &str, body: &str, attachments: &[ImageAttachment]) -> Answer<Message> {
        let kept = self.task_to_go_on(&stored.id, task_id)?;
        let settings = self.settings()?;
        let person = team::user_handle(&settings.user_name);
        let images = self.store.save_images(&stored.id, attachments)?;
        let run_id = task_run(&kept.task.id);
        let draft = Draft {
            channel_id: &stored.id,
            run_id: &run_id,
            from: USER,
            to: vec![kept.task.handle.clone()],
            kind: MessageKind::Message,
            main: false,
            body,
            images: images.clone(),
            verdict: None,
            author: None,
            thread: Some(&kept.task.id),
        };
        let message = self.store.post(draft)?;
        self.emit("message", &message);
        self.task_changed(&stored.id, &kept.task.id);
        let named = team::named_task(&kept.task.id, &kept.task.title);
        let channel_id = stored.id.clone();
        let folder = self.folder_of(&stored);
        let context = self.context(stored, folder, &settings, run_id);
        self.tell_worker(context, &kept, team::task_message(&person, body), images, false);
        self.tell_lead(&channel_id, Item::plain(team::from_person_in_task(&person, &named, body), Vec::new(), false, None));
        Ok(message)
    }

    /// Starts a channel's lead, or a DM's agent, on what reached it. Called with `runs` held, so the run is there
    /// before it can end.
    fn start_run(self: &Arc<Self>, runs: &mut HashMap<String, Run>, stored: StoredChannel, folder: PathBuf, settings: &Settings, run_id: String, items: Vec<Item>) {
        let channel_id = stored.id.clone();
        let context = self.context(stored, folder, settings, run_id.clone());
        let (cancel, interrupt) = (Arc::new(Notify::new()), Arc::new(Notify::new()));
        let task = tokio::spawn(self.clone().run(context, items, cancel.clone(), interrupt.clone()));
        let run = Run {
            id: run_id,
            task,
            waiting: Vec::new(),
            live: None,
            asked: HashMap::new(),
            started: Vec::new(),
            read: Vec::new(),
            cancel,
            interrupt,
            resumes: false,
            interrupt_when_ready: false,
        };
        runs.insert(channel_id, run);
    }

    /// The run a lead goes on with when no new request starts it: the one of the chat's newest message, so what it does
    /// with its workers' reports stays with the request they are for.
    fn run_to_go_on(&self, channel_id: &str) -> String {
        self.store.newest_main_run(channel_id).ok().flatten().unwrap_or_else(|| random_id(8))
    }

    /// Puts what reached a channel's lead in its inbox, and starts the lead on it when it is not at work.
    fn tell_lead(self: &Arc<Self>, channel_id: &str, item: Item) {
        let mut runs = held(&self.runs);
        if let Some(run) = runs.get_mut(channel_id) {
            run.waiting.push(item);
            return;
        }
        let (Ok(stored), Ok(settings)) = (self.store.channel(channel_id), self.settings()) else { return };
        let folder = self.folder_of(&stored);
        let run_id = self.run_to_go_on(channel_id);
        self.start_run(&mut runs, stored, folder, &settings, run_id, vec![item]);
        drop(runs);
        self.changed_channel(channel_id);
    }

    /// Puts a line in a channel's lead's inbox without waking it: it reads it in its next turn.
    fn tell_lead_later(&self, channel_id: &str, text: String) {
        if let Some(run) = held(&self.runs).get_mut(channel_id) {
            run.waiting.push(Item::plain(text, Vec::new(), false, None));
            return;
        }
        held(&self.later).entry(channel_id.to_owned()).or_default().push(text);
    }

    /// What the lead told the person after the message `seq`.
    fn told_since(&self, channel_id: &str, seq: i64) -> String {
        let told = self.store.main_messages_between(channel_id, seq, i64::MAX, 50).unwrap_or_default();
        told.into_iter().filter(|message| message.from == LEAD && message.kind == MessageKind::Message).map(|message| message.body).collect::<Vec<_>>().join("\n\n")
    }

    /// What a run knows from its start: the team as it is now, and the settings it works by.
    fn context(&self, stored: StoredChannel, folder: PathBuf, settings: &Settings, run_id: String) -> Arc<Context> {
        let Team { agents: team, access } = self.team_now(&stored);
        let mut extra_folders = stored.extra_folders.clone();
        let kept = self.store.automation_files(&stored.id);
        if kept.is_dir() {
            extra_folders.push(kept.display().to_string());
        }
        Arc::new(Context {
            direct: stored.kind == ChannelKind::Dm,
            want_worktrees: Self::isolated(&stored),
            channel_id: stored.id,
            run_id,
            team_cwd: folder.clone(),
            folder,
            extra_folders,
            worktree: None,
            team,
            access,
            browser: settings.browser.clone(),
            browser_command: self.browser_command(&settings.browser),
            computer: settings.computer.clone(),
            copy_ignored: settings.copy_ignored.clone(),
            channel_name: stored.name,
            person: team::user_handle(&settings.user_name),
            bridge: None,
            internet: settings.local_internet,
        })
    }

    /// Stops a channel's lead and every task of it. `say` leaves a line in the chat where the work was cut off.
    async fn stop(&self, channel_id: &str, say: bool) {
        let run = held(&self.runs).remove(channel_id);
        let workers: Vec<Worker> = {
            let mut workers = held(&self.workers);
            let keys: Vec<TaskKey> = workers.keys().filter(|(channel, _)| channel == channel_id).cloned().collect();
            keys.iter().filter_map(|key| workers.remove(key)).collect()
        };
        let reviews: Vec<ActiveReview> = {
            let mut reviews = held(&self.reviews);
            let keys: Vec<TaskKey> = reviews.keys().filter(|(channel, _)| channel == channel_id).cloned().collect();
            keys.iter().filter_map(|key| reviews.remove(key)).collect()
        };
        let open: Vec<StoredTask> = self.store.tasks(channel_id).unwrap_or_default().into_iter().filter(|kept| unfinished(kept.task.status)).collect();
        let paused = self.store.channel(channel_id).is_ok_and(|stored| stored.paused_until.is_some());
        if paused {
            let _ = self.store.set_channel_paused(channel_id, None, &[], &[]);
        }
        if run.is_none() && workers.is_empty() && reviews.is_empty() && open.is_empty() && !paused {
            return;
        }
        let lead_author = if say {
            self.store.channel(channel_id).ok().and_then(|stored| self.team_now(&stored).agents.first().map(Author::from))
        } else {
            None
        };
        held(&self.bridge_grants).retain(|_, grant| grant.context.channel_id != channel_id);
        let mut stopping: Vec<JoinHandle<()>> = Vec::new();
        if let Some(run) = &run {
            run.cancel.notify_waiters();
        }
        let run_id = run.as_ref().map(|run| run.id.clone()).unwrap_or_else(|| random_id(8));
        if let Some(run) = run {
            run.task.abort();
            stopping.push(run.task);
        }
        for worker in workers {
            worker.cancel.notify_waiters();
            worker.task.abort();
            stopping.push(worker.task);
        }
        for review in reviews {
            review.cancel.notify_waiters();
            review.task.abort();
            stopping.push(review.task);
        }
        // Their turns end as they are dropped: each CLI is stopped and its agent shown as idle. Bound the wait so
        // Stop can never hang the interface even if a subprocess takes a moment to unwind.
        let _ = tokio::time::timeout(Duration::from_secs(3), join_all(stopping)).await;
        let cleared: Vec<Activity> = {
            let mut activity = held(&self.activity);
            let mut removed = Vec::new();
            activity.retain(|item| {
                if item.channel_id == channel_id {
                    removed.push(Activity {
                        channel_id: item.channel_id.clone(),
                        handle: item.handle.clone(),
                        working: false,
                        note: String::new(),
                        author: None,
                        speed: None,
                    });
                    false
                } else {
                    true
                }
            });
            removed
        };
        for idle in cleared {
            self.emit_activity(&idle);
        }
        for kept in &open {
            self.end_task(kept, TaskStatus::Stopped);
        }
        if let Some(author) = lead_author {
            let draft = Draft {
                channel_id,
                run_id: &run_id,
                from: LEAD,
                to: vec![USER.to_owned()],
                kind: MessageKind::Error,
                main: true,
                body: team::STOPPED,
                images: Vec::new(),
                verdict: None,
                author: Some(author),
                thread: None,
            };
            if let Ok(message) = self.store.post(draft) {
                self.emit("message", &message);
            }
        }
        self.changed_channel(channel_id);
    }

    /// Ends a run, unless something reached the lead meanwhile: then that is what it reads next.
    fn finish(self: &Arc<Self>, channel_id: &str) -> Vec<Item> {
        let (waiting, finished) = {
            let mut runs = held(&self.runs);
            let waiting = match runs.get_mut(channel_id) {
                Some(run) => {
                    let waiting = std::mem::take(&mut run.waiting);
                    run.interrupt_when_ready = false;
                    run.read.extend(waiting.iter().filter_map(|item| item.message.clone()));
                    waiting
                }
                None => Vec::new(),
            };
            let finished = if waiting.is_empty() { runs.remove(channel_id) } else { None };
            (waiting, finished)
        };
        if waiting.is_empty() {
            held(&self.bridge_grants).retain(|_, grant| grant.context.channel_id != channel_id);
            let engine = self.clone();
            let ch = channel_id.to_owned();
            let keep_run = finished.map(|run| run.id);
            if let Ok(handle) = tokio::runtime::Handle::try_current() {
                handle.spawn_blocking(move || {
                    engine.flush_steps_sync(Duration::from_secs(2));
                    let _ = engine.store.prune_steps(&ch, keep_run.as_deref(), 4_000);
                });
            } else {
                engine.flush_steps_sync(Duration::from_secs(2));
                let _ = engine.store.prune_steps(&ch, keep_run.as_deref(), 4_000);
            }
        }
        waiting
    }

    /// What the person wrote to a subagent since it last looked. With nothing there it stops listening: what is
    /// written to it from then on is the lead's to read.
    fn asked(&self, channel_id: &str, run_id: &str, handle: &str) -> Vec<(String, Vec<MessageImage>)> {
        let mut runs = held(&self.runs);
        let Some(run) = runs.get_mut(channel_id).filter(|run| run.id == run_id) else { return Vec::new() };
        match run.asked.get_mut(handle) {
            Some(inbox) if !inbox.is_empty() => std::mem::take(inbox),
            _ => {
                run.asked.remove(handle);
                Vec::new()
            }
        }
    }

    fn has_waiting(&self, channel_id: &str) -> bool {
        held(&self.runs).get(channel_id).is_some_and(|run| !run.waiting.is_empty())
    }

    /// Shows the landing card for what the channel's branch holds now, when `wt` changed since it was opened.
    async fn finalize_run_landing(&self, channel_id: &str, run_id: &str, wt: &ActiveWorktree) {
        let changed = worktrees::diff_since(self.paths(), &wt.team_dir, &wt.run_base_commit).await.ok().flatten().is_some();
        if !changed {
            return;
        }
        let Ok(summary) = worktrees::landing_summary(self.paths(), &wt.repo_root, &wt.branch, &wt.base_branch, &wt.base_commit, run_id).await else {
            return;
        };
        let _ = self.store.set_channel_landing(channel_id, summary.as_ref());
    }

    /// Acts on a DM's landing card: what its worktree's branch holds goes to the folder's branch, to its remote, or
    /// stays apart. A channel's tasks land by themselves.
    async fn land_channel(self: &Arc<Self>, id: &str, action: LandingAction, paths: &Paths) -> Answer<Channel> {
        if held(&self.runs).contains_key(id) {
            return Err("Wait for the team to finish before applying changes.".to_owned());
        }
        let stored = self.store.channel(id)?;
        if stored.kind != ChannelKind::Dm {
            return Err("A channel's changes land as each task is done.".to_owned());
        }
        let settings = self.settings()?;
        let folder_path = self.folder_of(&stored);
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
            return Err("There are no changes to apply for this channel.".to_owned());
        };

        let conflicts: Option<(Vec<String>, String)> = {
            let merge_lock = self.merge_lock(id);
            let _merge = merge_lock.lock().await;
            if held(&self.runs).contains_key(id) {
                return Err("Wait for the team to finish before applying changes.".to_owned());
            }
            let repo_lock = self.repo_lock(&repo_root);
            let _repo = repo_lock.lock().await;
            let branch = landing.branch.clone();
            let base_branch = landing.base_branch.clone();
            let message = format!("Merge {}", stored.name);
            let apply = worktrees::Apply::Merge { branch: &branch, message: &message };
            let base_refspec = format!("refs/heads/{base_branch}");

            match action {
                LandingAction::Keep => {
                    landing.status = if landing.status == LandingStatus::PushBlocked { LandingStatus::AppliedLocal } else { LandingStatus::KeptSeparate };
                    landing.error = None;
                    None
                }
                LandingAction::Apply => {
                    let applied = worktrees::apply_to_base(paths, &repo_root, &team_dir, Some(&base_branch), &settings.copy_ignored, apply).await?;
                    landing = Self::dm_applied(landing, applied, worktrees::live_remote_label(paths, &repo_root, Some(&base_branch)).await);
                    None
                }
                LandingAction::Push => {
                    let pushed = worktrees::push_branch_to_remote(paths, &repo_root, &base_branch, &base_refspec, &base_branch).await?;
                    landing = Self::dm_pushed(landing, pushed, false, worktrees::live_remote_label(paths, &repo_root, Some(&base_branch)).await);
                    None
                }
                LandingAction::ApplyAndPush => {
                    let applied = worktrees::apply_to_base(paths, &repo_root, &team_dir, Some(&base_branch), &settings.copy_ignored, apply).await?;
                    let label = worktrees::live_remote_label(paths, &repo_root, Some(&base_branch)).await;
                    landing = Self::dm_applied(landing, applied, label.clone());
                    if landing.status == LandingStatus::AppliedLocal && label.is_some() {
                        let pushed = worktrees::push_branch_to_remote(paths, &repo_root, &base_branch, &base_refspec, &base_branch).await?;
                        landing = Self::dm_pushed(landing, pushed, false, label);
                    }
                    None
                }
                LandingAction::PushBranch => {
                    if team_dir.is_dir() && paths.git(&team_dir, &["rev-parse", "--is-inside-work-tree"]).await.is_ok_and(|out| out.success) {
                        worktrees::snapshot_seat(paths, &team_dir, None, "umbratic: final edits", &settings.copy_ignored).await?;
                    }
                    let refspec = format!("refs/heads/{branch}:refs/heads/{branch}");
                    let pushed = worktrees::push_branch_to_remote(paths, &repo_root, &base_branch, &refspec, &branch).await?;
                    landing = Self::dm_pushed(landing, pushed, true, worktrees::live_remote_label(paths, &repo_root, Some(&base_branch)).await);
                    None
                }
                LandingAction::ResolveConflicts => {
                    // A folder that has moved to another branch is asked about again, before anything of the
                    // branch the card named is merged into the agent's work.
                    if let Some(asked) = worktrees::moved(paths, &repo_root, &landing).await {
                        landing = asked;
                        None
                    } else {
                        match worktrees::prepare_conflict_resolution(paths, &team_dir, &repo_root, &base_branch, &settings.copy_ignored).await? {
                            worktrees::ConflictPrep::Clean => {
                                let applied =
                                    worktrees::apply_to_base(paths, &repo_root, &team_dir, Some(&base_branch), &settings.copy_ignored, apply).await?;
                                landing = Self::dm_applied(landing, applied, worktrees::live_remote_label(paths, &repo_root, Some(&base_branch)).await);
                                None
                            }
                            worktrees::ConflictPrep::NeedsTeam { files } => Some((files, base_branch.clone())),
                        }
                    }
                }
            }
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
            let _ = self.send(id, &prompt, &[], None, None)?;
            return self.single_channel(id);
        }

        // The branch of the folder the changes are for is kept with them: it may be another than the last run's.
        if stored.base_branch.as_deref() != Some(landing.base_branch.as_str()) {
            self.store.set_channel_git(id, &landing.branch, &landing.base_branch, stored.base_commit.as_deref().unwrap_or_default())?;
        }
        self.store.set_channel_landing(id, Some(&landing))?;
        let channel = self.single_channel(id)?;
        self.emit_channel(&channel);
        Ok(channel)
    }

    /// A DM's card after Apply.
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

    /// A DM's card after an upload: of its folder's branch, or of its own branch on its own (`separate`).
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

    /// Snapshots uncommitted changes a DM's agent made in its worktree under `merge_lock` -> `turns[(ws_id, lead)]`.
    async fn snapshot_team(&self, context: &Context) -> Answer<()> {
        let Some(wt) = &context.worktree else {
            return Ok(());
        };
        let merge_lock = self.merge_lock(&context.channel_id);
        let _merge = merge_lock.lock().await;
        let lead_turn = held(&self.turns).entry((context.channel_id.clone(), LEAD.to_owned())).or_default().clone();
        let _lead = lead_turn.lock().await;
        worktrees::snapshot_seat(self.paths(), &wt.team_dir, None, "umbratic: lead edits", &context.copy_ignored)
            .await
            .map(|_| ())
    }

    /// The channel's worktree on its branch: made for `access` that writes, and only found for one that reads.
    /// `None` for a folder that is not a git repository, or one whose channel has no branch yet to read.
    async fn team_worktree(&self, context: &Context, access: Access) -> Answer<Option<ActiveWorktree>> {
        let stored = self.store.channel(&context.channel_id)?;
        let repo_lock = self.repo_lock_for_folder(self.paths(), &context.folder).await;
        let _repo = repo_lock.lock().await;
        worktrees::ensure_team_worktree(
            self.paths(),
            &self.store,
            &self.data_dir,
            &context.folder,
            &context.channel_id,
            &context.channel_name,
            stored.branch.as_deref(),
            stored.base_branch.as_deref(),
            stored.base_commit.as_deref(),
            access,
            &context.copy_ignored,
        )
        .await
    }

    /// Starts the lead of a channel on a fresh session when its seat changed (another CLI or model).
    fn fresh_lead(&self, context: &Context) {
        let lead = &context.team[0];
        let id = &context.channel_id;
        let Ok(data) = self.store.snapshot_data(SETTINGS, CURRENT) else { return };
        let Some(kept) = data.lead_sessions.get(id) else { return };
        let other_cli = kept.iter().any(|provider| provider != lead.provider.as_str());
        let other_model = self.store.session_info(id, LEAD, lead.provider).ok().flatten().is_some_and(|info| info.model != lead.model);
        if !(other_cli || other_model) {
            return;
        }
        let _ = self.store.clear_session(id, LEAD);
        held(&self.handoffs).remove(id);
        let usage = ContextUsage { used: 0, window: self.context_window(lead.provider, &lead.model), cached: 0, compacting: false, has_session: false };
        held(&self.contexts).insert(id.clone(), KeptContext { provider: lead.provider, model: lead.model.clone(), usage: usage.clone() });
        self.emit_context(id, &usage);
    }

    /// What a channel's lead is told at the start of a session: its role, its open tasks and the conversation so far.
    fn lead_brief(&self, context: &Context, cwd: &Path) -> String {
        let id = &context.channel_id;
        let stored = self.store.channel(id).ok();
        let boundary = stored.as_ref().map_or(0, |stored| stored.session_boundary_seq);
        let newest = self.store.newest(id).unwrap_or(0);
        let messages = self.store.main_messages_between(id, boundary, newest, 24).unwrap_or_default();
        let recent = handoff::build_bounded_handoff(None, &messages, None);
        let open_tasks: Vec<String> = self
            .store
            .tasks(id)
            .unwrap_or_default()
            .iter()
            .filter(|kept| unfinished(kept.task.status))
            .map(|kept| {
                let status = match kept.task.status {
                    TaskStatus::Waiting => "waiting",
                    TaskStatus::Paused => "paused at a usage limit",
                    TaskStatus::Queued => "queued",
                    TaskStatus::Reviewing => "reviewing",
                    _ => "working",
                };
                format!("- {}: {}, {status}", team::named_task(&kept.task.id, &kept.task.title), kept.task.handle)
            })
            .collect();
        team::lead_brief(&team::LeadBrief {
            person: &context.person,
            channel: &context.channel_name,
            folder: &cwd.display().to_string(),
            extra_folders: &context.extra_folders,
            team: &context.team,
            open_tasks: &open_tasks,
            recent: &recent,
            skills: &skills::list(&self.skills_folder()),
            offline: &offline(&context.team, context.access, context.internet),
            notes: &self.notes_for(id),
            big_jobs: self.settings().map(|settings| settings.big_jobs).unwrap_or_default(),
        })
    }

    /// The notes of the project a chat is in, as they are now.
    fn notes_for(&self, channel_id: &str) -> String {
        self.store.channel(channel_id).and_then(|stored| self.store.project(&stored.project_id)).map(|project| project.notes).unwrap_or_default()
    }

    /// The pictures a reply shows, each kept with it: files named from the folder the agent works in, or in full.
    fn shown_in(&self, context: &Context, body: &str) -> Vec<MessageImage> {
        let home = providers::home();
        team::pictures(body)
            .into_iter()
            .take(MOST_SHOWN)
            .filter_map(|address| {
                let from_home = address.strip_prefix("~/").map(|rest| home.join(rest));
                let mut places = from_home.into_iter().chain([&context.team_cwd, &context.folder].into_iter().map(|folder| folder.join(&address)));
                let path = places.find(|path| path.is_file())?;
                if crate::videos::is_video(&path) {
                    return self.store.keep_video(&context.channel_id, &path, &address);
                }
                self.store.keep_shown(&context.channel_id, path, &address)
            })
            .collect()
    }

    /// What the person asked of a channel's lead that its tasks worked on, oldest first: what they wrote since the
    /// lead's last message before the request (`asked_since`), follow-ups and automations' prompts among it. Not known
    /// since Umbratic opened, it is what they wrote since the lead last spoke before their newest message. Where the lead
    /// spoke after the request reached it, as when it was sent while the lead worked, it is their newest message.
    fn requested(&self, channel_id: &str) -> Vec<String> {
        let asked_at = self.store.latest_main_seq_before(channel_id, USER, i64::MAX).unwrap_or(0);
        let newest = self.store.newest(channel_id).unwrap_or(0);
        let cached_since = held(&self.asked_since).get(channel_id).copied();
        let since = cached_since.unwrap_or_else(|| self.store.latest_main_seq_before(channel_id, LEAD, asked_at).unwrap_or(0));
        let asked = |since: i64, upto: i64| -> Vec<String> {
            self.store
                .main_messages_between(channel_id, since, upto, 24)
                .unwrap_or_default()
                .into_iter()
                .filter_map(|message| match message.kind {
                    MessageKind::Message if message.from == USER => Some(message.body),
                    MessageKind::Automation => serde_json::from_str::<Value>(&message.body).ok().and_then(|body| body["prompt"].as_str().map(str::to_owned)),
                    _ => None,
                })
                .collect()
        };
        let found = asked(since, newest);
        if found.is_empty() { asked(asked_at - 1, asked_at) } else { found }
    }

    /// The lead at work: one turn on everything that reached it, then another on what reached it meanwhile, until
    /// nothing is left.
    /// `interrupt` ends a turn early: the next one starts on what waits, in the same session.
    async fn run(self: Arc<Self>, context: Arc<Context>, mut items: Vec<Item>, cancel: Arc<Notify>, interrupt: Arc<Notify>) {
        // Ensure the active run entry is always cleared if this task exits or unwinds unexpectedly,
        // so the channel can never stay permanently locked as `working: true`.
        struct RunGuard {
            engine: Arc<Engine>,
            channel_id: String,
            /// Which run it is: one that goes on with a request has the id of the one before it.
            cancel: Arc<Notify>,
        }
        impl Drop for RunGuard {
            fn drop(&mut self) {
                let removed = {
                    let mut runs = held(&self.engine.runs);
                    if runs.get(&self.channel_id).is_some_and(|run| Arc::ptr_eq(&run.cancel, &self.cancel)) {
                        runs.remove(&self.channel_id)
                    } else {
                        None
                    }
                };
                if removed.is_some() {
                    self.engine.changed_channel(&self.channel_id);
                }
            }
        }
        let _run_guard = RunGuard { engine: self.clone(), channel_id: context.channel_id.clone(), cancel: cancel.clone() };

        // A channel lead works directly in the channel's folder (without forcing a separate team worktree), while DMs keep their isolated worktree when enabled.
        let context = if context.direct && context.want_worktrees {
            match self.team_worktree(&context, context.access).await {
                Ok(Some(wt)) => Arc::new(Context { team_cwd: wt.team_cwd(), worktree: Some(wt), ..(*context).clone() }),
                Ok(None) => context,
                Err(error) => {
                    self.say_with_snapshot(&context, LEAD, &[USER], MessageKind::Error, true, &error, None, false);
                    let _ = self.finish(&context.channel_id);
                    self.changed_channel(&context.channel_id);
                    return;
                }
            }
        } else {
            context
        };

        let grant_peer_chain: Arc<Mutex<Vec<String>>> = Arc::new(Mutex::new(Vec::new()));
        let bridge_guard: Option<BridgeGrantGuard>;
        let mut context = match self.ensure_bridge_listener().await {
            Ok(port) => {
                let token = crate::link::fresh_token();
                let next = Arc::new(Context { bridge: Some((port, token.clone())), ..(*context).clone() });
                held(&self.bridge_grants).insert(
                    token.clone(),
                    BridgeGrant {
                        context: next.clone(),
                        cancel: cancel.clone(),
                        subagent_seq: std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0)),
                        peer_chain: grant_peer_chain.clone(),
                    },
                );
                bridge_guard = Some(BridgeGrantGuard { engine: self.clone(), token });
                next
            }
            Err(error) => {
                self.say_with_snapshot(&context, LEAD, &[USER], MessageKind::Error, true, &error, None, false);
                let _ = self.finish(&context.channel_id);
                self.changed();
                return;
            }
        };

        let mut first = true;
        loop {
            let told = held(&self.later).remove(&context.channel_id).unwrap_or_default();
            items.splice(0..0, told.into_iter().map(|text| Item::plain(text, Vec::new(), false, None)));
            let person = items.iter().any(|item| item.person);
            let pending: Vec<(String, bool)> = items.iter().map(|item| (item.text.clone(), item.person)).collect();
            let mut peer_waiters: Vec<tokio::sync::oneshot::Sender<Result<String, String>>> = Vec::new();
            let mut turn_chain: Vec<String> = Vec::new();
            let mut raw_items: Vec<(String, Vec<MessageImage>)> = Vec::with_capacity(items.len());
            for item in items {
                if let Some(tx) = item.peer_reply {
                    peer_waiters.push(tx);
                }
                for hop in item.peer_chain {
                    if !turn_chain.contains(&hop) {
                        turn_chain.push(hop);
                    }
                }
                raw_items.push((item.text, item.images));
            }
            *held(&grant_peer_chain) = turn_chain;
            let (texts, images) = split_waiting(raw_items);
            let prompt = if context.direct {
                if first { texts.join("\n\n") } else { team::followup_prompt(&texts) }
            } else if person {
                // Asked with no task open, it is new work: what the person writes from here on is what it is for.
                let open = self.store.tasks(&context.channel_id).unwrap_or_default().iter().any(|kept| unfinished(kept.task.status));
                if !open {
                    let said = self.store.latest_main_seq_before(&context.channel_id, LEAD, i64::MAX).unwrap_or(0);
                    held(&self.asked_since).insert(context.channel_id.clone(), said);
                }
                texts.join("\n\n")
            } else {
                let active_handles: HashSet<String> = held(&self.activity)
                    .iter()
                    .filter(|doing| doing.channel_id == context.channel_id && doing.working)
                    .map(|doing| doing.handle.clone())
                    .collect();
                let still_working: Vec<String> = self
                    .store
                    .tasks(&context.channel_id)
                    .unwrap_or_default()
                    .into_iter()
                    .filter(|kept| {
                        matches!(kept.task.status, TaskStatus::Paused | TaskStatus::Queued | TaskStatus::Reviewing)
                            || (kept.task.status == TaskStatus::Working && active_handles.contains(&kept.task.handle))
                    })
                    .map(|kept| match kept.task.status {
                        TaskStatus::Queued => format!("- {}: queued", team::named_task(&kept.task.id, &kept.task.title)),
                        TaskStatus::Reviewing => format!("- {}: reviewing", team::named_task(&kept.task.id, &kept.task.title)),
                        _ => format!("- {}: {}", team::named_task(&kept.task.id, &kept.task.title), kept.task.handle),
                    })
                    .collect();
                let asked = if still_working.is_empty() { self.requested(&context.channel_id) } else { Vec::new() };
                team::wake_prompt(&texts.join("\n\n"), &context.person, &still_working, &asked)
            };
            first = false;
            let newest_before = self.store.newest(&context.channel_id).unwrap_or(0);
            if !context.direct {
                let team = self.fresh_team(&context);
                if team != context.team {
                    context = Arc::new(Context { team, ..(*context).clone() });
                    if let Some(guard) = bridge_guard.as_ref() {
                        if let Some(grant) = held(&self.bridge_grants).get_mut(&guard.token) {
                            grant.context = context.clone();
                        }
                    }
                }
            }
            let lead = context.team[0].clone();
            // A channel's lead on a CLI at its limit waits for it without trying.
            let waits = if context.direct { None } else { self.limited_until(lead.provider) };
            let turned = match waits {
                Some(_) => None,
                None => {
                    if !context.direct {
                        self.fresh_lead(&context);
                    }
                    Some(tokio::select! {
                        biased;
                        _ = cancel.notified() => return,
                        // Ended early, the turn says nothing: what it did is in its session.
                        _ = interrupt.notified() => Ok(Turned::default()),
                        turned = self.turn_in(&context, &context.team_cwd, &lead, &prompt, &images) => turned,
                    })
                }
            };
            let turned = match (turned, waits) {
                (_, Some(until)) => {
                    let mut waiting = pending;
                    waiting.extend(self.finish(&context.channel_id).into_iter().map(|item| (item.text, item.person)));
                    return self.pause_lead(&context.channel_id, lead.provider, until, waiting);
                }
                (Some(Err(error)), None) if !context.direct => match self.hit_limit(lead.provider, &error) {
                    Some(until) => {
                        let mut waiting = pending;
                        waiting.extend(self.finish(&context.channel_id).into_iter().map(|item| (item.text, item.person)));
                        return self.pause_lead(&context.channel_id, lead.provider, until, waiting);
                    }
                    None => Err(error),
                },
                (Some(turned), _) => turned,
                (None, None) => return,
            };
            *held(&grant_peer_chain) = Vec::new();
            match turned {
                Ok(Turned { reply, speed, suggestion }) => {
                    // With its answers told as they came, the reply may be empty: they are what the peer hears.
                    if !peer_waiters.is_empty() {
                        let answer = if reply.trim().is_empty() { self.told_since(&context.channel_id, newest_before) } else { reply.clone() };
                        for tx in peer_waiters.drain(..) {
                            let _ = tx.send(Ok(answer.clone()));
                        }
                    }
                    if context.direct {
                        let _ = self.snapshot_team(&context).await;
                    }
                    // A channel's lead says only what the person needs to hear: `NOTHING` is not shown.
                    let spoken = if context.direct { reply.trim().to_owned() } else { team::spoken(&reply) };
                    let said = if spoken.is_empty() {
                        None
                    } else {
                        self.say_written(&context, LEAD, &[USER], MessageKind::Message, true, &spoken, None, false, speed)
                    };
                    if let (Some(said), Some(suggestion)) = (&said, &suggestion) {
                        let _ = self.store.set_suggestion(&context.channel_id, said.seq, suggestion);
                    }
                    let started = held(&self.runs)
                        .get_mut(&context.channel_id)
                        .filter(|run| run.id == context.run_id)
                        .map(|run| std::mem::take(&mut run.started))
                        .unwrap_or_default();
                    // The tasks it started hang under what it said last in this turn: its reply, or what it told the
                    // person as it started them.
                    let root = said.as_ref().map(|said| said.seq).or_else(|| {
                        self.store.latest_main_seq_before(&context.channel_id, LEAD, i64::MAX).ok().filter(|seq| *seq > newest_before)
                    });
                    if let Some(root) = root {
                        for id in started {
                            let _ = self.store.set_task_root(&context.channel_id, &id, root);
                            self.task_changed(&context.channel_id, &id);
                        }
                    }
                    let waits = team::waiting(MessageKind::Message, &reply).is_some();
                    if let (true, false, Some(wt)) = (context.direct, waits || self.has_waiting(&context.channel_id), &context.worktree) {
                        self.finalize_run_landing(&context.channel_id, &context.run_id, wt).await;
                    }
                }
                Err(error) => {
                    for tx in peer_waiters.drain(..) {
                        let _ = tx.send(Err(error.clone()));
                    }
                    self.say_with_snapshot(&context, LEAD, &[USER], MessageKind::Error, true, &error, None, false);
                }
            }
            items = self.finish(&context.channel_id);
            if items.is_empty() {
                return self.changed_channel(&context.channel_id);
            }
            self.changed_channel(&context.channel_id);
        }
    }

    // ---- Skills

    fn skills_folder(&self) -> PathBuf {
        skills::folder(&self.data_dir)
    }

    fn skills_json(all: &[crate::model::UmbraticSkill]) -> Value {
        Value::Array(all.iter().map(|skill| json!({ "name": skill.name, "description": skill.description })).collect())
    }

    fn skill_text_json(skill: &SkillText) -> Value {
        json!({ "name": skill.name, "description": skill.description, "body": skill.body })
    }

    /// Tells every window what saved skills there are now.
    fn skills_changed(&self) {
        let all = skills::list(&self.skills_folder());
        self.emit("skills", &Self::skills_json(&all));
    }

    /// The lead keeps a skill, in place of the one of its name if there is one, and the channel shows a quiet line
    /// saying so.
    fn lead_saves_skill(&self, context: &Context, name: &str, description: &str, body: &str) -> Answer<String> {
        let saved = skills::save(&self.skills_folder(), name, description, body)?;
        self.skills_changed();
        self.say_with_snapshot(context, LEAD, &[USER], MessageKind::Skill, true, &saved.name, None, false);
        Ok(format!("Saved skill {}.", saved.name))
    }

    /// The skills a task's worker is given, by name, each once. A name that is not a skill is refused, with the names
    /// there are.
    fn task_skills(&self, names: &[String]) -> Answer<Vec<SkillText>> {
        let folder = self.skills_folder();
        let mut out: Vec<SkillText> = Vec::new();
        for name in names.iter().map(|name| name.trim()).filter(|name| !name.is_empty()) {
            if !out.iter().any(|skill| skill.name == name) {
                out.push(skills::get(&folder, name)?);
            }
        }
        Ok(out)
    }

    // ---- Automations

    /// Tells every window what automations there are now, and has the one that runs them look again.
    fn automations_changed(&self) {
        if let Ok(all) = self.store.automations() {
            self.emit("automations", &all);
        }
        self.automations_changed.notify_one();
    }

    /// Runs the automations as long as the engine is open: each when it is due, and then sleeps until the next one is,
    /// or until they change. A run missed while the computer slept or Umbratic was closed runs once, as it opens again.
    async fn keep_time(engine: std::sync::Weak<Engine>) {
        let (changed, clock) = match engine.upgrade() {
            Some(engine) => {
                engine.ready().await;
                (engine.automations_changed.clone(), engine.clock.clone())
            }
            None => return,
        };
        loop {
            let next = {
                let Some(engine) = engine.upgrade() else { return };
                engine.run_due_automations();
                engine.store.automations().unwrap_or_default().iter().filter(|kept| !kept.paused).map(|kept| kept.next_run).min()
            };
            // One still due is one whose next time could not be saved, as on a full disk.
            let wait = next.map_or(AUTOMATIONS_NAP, |at| match u64::try_from(at - clock()) {
                Ok(left) if left > 0 => Duration::from_millis(left).min(AUTOMATIONS_NAP),
                _ => AUTOMATIONS_RETRY,
            });
            tokio::select! {
                _ = tokio::time::sleep(wait) => {}
                _ = changed.notified() => {}
            }
        }
    }

    /// Runs every automation that is due and not paused.
    fn run_due_automations(self: &Arc<Self>) {
        let _one = held(&self.firing);
        let now = (self.clock)();
        let due = self.store.automations().unwrap_or_default().into_iter().filter(|kept| !kept.paused && kept.next_run <= now);
        for automation in due {
            let id = automation.id.clone();
            if let Err(error) = self.run_automation(automation, true) {
                crate::log_warn!("engine", "automation {id} could not run: {error}");
            }
        }
    }

    /// Returns whether `dm_id` is exclusively dedicated to `automation.id` (not shared with another automation and
    /// not a personal chat that started with a user message or another automation's trigger).
    fn is_dedicated_automation_dm(&self, automation: &Automation, dm_id: &str) -> bool {
        let shared = self
            .store
            .automations()
            .ok()
            .is_some_and(|list| list.iter().any(|other| other.id != automation.id && other.last_channel_id.as_deref() == Some(dm_id)));
        if shared {
            return false;
        }
        let Ok(messages) = self.store.messages(dm_id) else {
            return false;
        };
        let mut saw_first = false;
        for message in messages.iter().filter(|message| message.main) {
            if !saw_first {
                saw_first = true;
                if message.kind != MessageKind::Automation {
                    return false;
                }
                let id = serde_json::from_str::<Value>(&message.body).ok().and_then(|value| value["id"].as_str().map(str::to_owned));
                if id.as_deref() != Some(automation.id.as_str()) {
                    return false;
                }
            } else if message.kind == MessageKind::Automation {
                let id = serde_json::from_str::<Value>(&message.body).ok().and_then(|value| value["id"].as_str().map(str::to_owned));
                if let Some(other_id) = id.filter(|value| !value.is_empty()) {
                    if other_id != automation.id {
                        return false;
                    }
                }
            }
        }
        true
    }

    /// Reuses this automation's own dedicated direct chat when it still exists and matches `project_id`, `seat` and
    /// `folder`, or creates a fresh dedicated direct chat in `project_id` named after the automation so scheduled runs
    /// never collide with personal chats or with other automations.
    fn ensure_automation_dm(&self, automation: &Automation, project_id: &str, seat: &Seat, folder: Option<&str>) -> Answer<Channel> {
        if let Some(existing_id) = automation.last_channel_id.as_deref() {
            if let Ok(existing) = self.store.channel(existing_id) {
                if existing.kind == ChannelKind::Dm
                    && existing.project_id == project_id
                    && Self::chats_with(&existing, seat.provider, &seat.model)
                    && existing.folder.as_deref() == folder
                    && self.is_dedicated_automation_dm(automation, existing_id)
                {
                    let mut kept_seat = existing.model.clone().unwrap_or_else(|| Seat {
                        provider: seat.provider,
                        model: seat.model.clone(),
                        effort: DEFAULT.to_owned(),
                        fast: false,
                    });
                    let before = kept_seat.clone();
                    if !seat.effort.is_empty() {
                        kept_seat.effort = seat.effort.clone();
                    }
                    kept_seat.fast = seat.fast;
                    if kept_seat != before {
                        self.store.set_channel_model(&existing.id, &kept_seat)?;
                    }
                    return self.single_channel(&existing.id);
                }
            }
        }
        let effort = if !seat.effort.is_empty() {
            seat.effort.clone()
        } else {
            self.settings()?
                .efforts
                .get(&format!("{}/{}", seat.provider.as_str(), seat.model))
                .cloned()
                .unwrap_or_else(|| DEFAULT.to_owned())
        };
        let dm_seat = Seat { provider: seat.provider, model: seat.model.clone(), effort, fast: seat.fast };
        let name = chat_name(&automation.title).unwrap_or_else(|| NEW_CHAT.to_owned());
        let created = self.store.add_automation_chat(project_id, &name, folder, &dm_seat)?;
        self.changed();
        self.single_channel(&created.id)
    }

    /// Makes the folder a chat's automations keep their files in, so that the turn may write there. Returns its path.
    fn make_automation_files(&self, channel_id: &str) -> Answer<String> {
        let folder = self.store.automation_files(channel_id);
        std::fs::create_dir_all(&folder).map_err(|error| format!("Could not make a folder for the automation's files: {error}."))?;
        Ok(folder.display().to_string())
    }

    /// Deletes an automation, and the skills it follows that no other automation does. Returns those skills, or None when
    /// there is no such automation.
    fn delete_automation(&self, id: &str) -> Answer<Option<Vec<String>>> {
        let Ok(automation) = self.store.automation(id) else { return Ok(None) };
        self.store.remove_automation(id)?;
        self.automations_changed();
        let others = self.store.automations()?;
        // The channel's folder for them goes with the last one when nothing was kept in it: `remove_dir` takes only an
        // empty folder.
        if !others.iter().any(|other| other.channel_id == automation.channel_id) {
            let _ = std::fs::remove_dir(self.store.automation_files(&automation.channel_id));
        }
        let mut gone = Vec::new();
        for skill in automation.skills.iter().filter(|skill| !others.iter().any(|other| other.skills.contains(skill))) {
            if skills::remove(&self.skills_folder(), skill)? {
                gone.push(skill.clone());
            }
        }
        if !gone.is_empty() {
            self.skills_changed();
        }
        Ok(Some(gone))
    }

    /// Runs an automation. Run on its schedule, its next run is the first after now, so runs it missed come to one, and
    /// is saved before it starts: one that cannot start waits for its next time. A one-time one is gone once it ran, and
    /// paused when it could not. What went wrong is said in its channel. Run by the person, its schedule stays as it is.
    fn run_automation(self: &Arc<Self>, mut automation: Automation, scheduled: bool) -> Answer<()> {
        let now = (self.clock)();
        let once = matches!(automation.schedule, Schedule::Once { .. });
        if scheduled {
            match automations::next_run_after(&automation.schedule, now, Some(now)).filter(|_| !once) {
                Some(next) => automation.next_run = next,
                None => automation.paused = true,
            }
            self.store.put_automation(&automation)?;
        }
        let started = self.start_automation(&mut automation);
        if started.is_ok() && once {
            self.store.remove_automation(&automation.id)?;
        } else {
            if started.is_ok() {
                automation.last_run = Some(now);
            }
            self.store.put_automation(&automation)?;
        }
        if let (Err(error), true) = (&started, scheduled) {
            let after = if once { " It is paused." } else { "" };
            let body = format!("The automation '{}' could not start: {error}{after}", automation.title);
            if let Ok(message) = self.store.post(Draft {
                channel_id: &automation.channel_id,
                run_id: &random_id(8),
                from: AUTOMATION,
                to: vec![USER.to_owned()],
                kind: MessageKind::Error,
                main: true,
                body: &body,
                images: Vec::new(),
                verdict: None,
                author: None,
                thread: None,
            }) {
                self.emit("message", &message);
                self.changed_channel(&automation.channel_id);
            }
        }
        self.automations_changed();
        started
    }

    /// Runs an automation: when `model` is set and its CLI is available, opens or reuses that automation's own
    /// dedicated DM with that seat in the channel's folder and sends the automation's prompt there using the normal
    /// DM run path (trigger message, queueing when busy, Stop, Clear, steps, attribution). Otherwise sends the prompt
    /// to the channel's lead as the person's would (posting a quiet notice in the channel if falling back from an
    /// unavailable model).
    fn start_automation(self: &Arc<Self>, automation: &mut Automation) -> Answer<()> {
        let stored = self.store.channel(&automation.channel_id)?;
        let (fallback_note, notice_line) = match &automation.model {
            Some(seat) => {
                let providers = held(&self.providers);
                let provider = providers.iter().find(|provider| provider.id == seat.provider);
                let available = providers.is_empty() || provider.is_some_and(|provider| provider.installed && provider.signed_in);
                if available {
                    (None, None)
                } else {
                    let label = provider
                        .and_then(|provider| provider.models.iter().find(|model| model.id == seat.model).map(|model| model.label.as_str()))
                        .unwrap_or(&seat.model);
                    let reason = if provider.is_some_and(|provider| !provider.installed) { "isn't installed" } else { "isn't signed in" };
                    (
                        Some("The model chosen for this automation isn't available, so the team runs it.".to_owned()),
                        Some(format!("{label} {reason}, so the team ran this.")),
                    )
                }
            }
            None => (None, None),
        };
        let mut body_json = json!({"id": automation.id, "title": automation.title, "prompt": automation.prompt, "skills": automation.skills});
        if let Some(seat) = &automation.model {
            body_json["model"] = serde_json::to_value(seat).unwrap_or(Value::Null);
        }
        let body = body_json.to_string();
        if let Some(seat) = automation.model.clone().filter(|_| fallback_note.is_none()) {
            let dm = self.ensure_automation_dm(automation, &stored.project_id, &seat, stored.folder.as_deref())?;
            automation.last_channel_id = Some(dm.id.clone());
            match self.task_skills(&automation.skills) {
                Err(error) => {
                    let run_id = random_id(8);
                    if let Ok(message) = self.store.post(Draft {
                        channel_id: &dm.id,
                        run_id: &run_id,
                        from: AUTOMATION,
                        to: vec![USER.to_owned()],
                        kind: MessageKind::Error,
                        main: true,
                        body: &error,
                        images: Vec::new(),
                        verdict: None,
                        author: None,
                        thread: None,
                    }) {
                        self.emit("message", &message);
                        self.changed_channel(&dm.id);
                    }
                }
                Ok(skills) => {
                    let keep = self.make_automation_files(&dm.id)?;
                    let prompt = team::automation_model_prompt(&automation.title, &stored.name, &automation.prompt, &skills, &keep);
                    self.send_automation_to_dm(&dm.id, &automation.title, &body, &prompt)?;
                }
            }
        } else {
            automation.last_channel_id = None;
            let prompt_text = match &fallback_note {
                Some(note) => format!("{note}\n\n{}", automation.prompt),
                None => automation.prompt.clone(),
            };
            let keep = self.make_automation_files(&stored.id)?;
            let text = team::from_automation(&automation.title, &stored.name, &prompt_text, &automation.skills, &keep);
            let item = Item::plain(text, Vec::new(), true, None);
            let mut runs = held(&self.runs);
            let run_id = runs.get(&stored.id).map_or_else(|| random_id(8), |run| run.id.clone());
            let message = self.store.post(Draft {
                channel_id: &automation.channel_id,
                run_id: &run_id,
                from: AUTOMATION,
                to: vec![LEAD.to_owned()],
                kind: MessageKind::Automation,
                main: true,
                body: &body,
                images: Vec::new(),
                verdict: None,
                author: None,
                thread: None,
            })?;
            let notice = notice_line.and_then(|text| {
                self.store
                    .post(Draft {
                        channel_id: &automation.channel_id,
                        run_id: &run_id,
                        from: AUTOMATION,
                        to: vec![USER.to_owned()],
                        kind: MessageKind::Message,
                        main: true,
                        body: &text,
                        images: Vec::new(),
                        verdict: None,
                        author: None,
                        thread: None,
                    })
                    .ok()
            });
            match runs.get_mut(&stored.id) {
                Some(run) => run.waiting.push(item),
                // A lead paused at a usage limit reads it when it goes on.
                None if stored.paused_until.is_some() => {
                    let mut waiting = stored.paused_items.clone();
                    waiting.push((item.text, true));
                    self.store.set_channel_paused(&stored.id, stored.paused_until, &stored.paused_by, &waiting)?;
                }
                None => {
                    let settings = self.settings()?;
                    let folder = self.folder_of(&stored);
                    if stored.folder.is_none() {
                        std::fs::create_dir_all(&folder).map_err(|error| format!("Could not make a scratch folder: {error}."))?;
                    }
                    self.start_run(&mut runs, stored, folder, &settings, run_id, vec![item]);
                }
            }
            drop(runs);
            self.emit("message", &message);
            if let Some(notice) = notice {
                self.emit("message", &notice);
            }
            self.changed_channel(&automation.channel_id);
        }
        Ok(())
    }

    /// Sends a single-model automation trigger and prompt into a DM using the normal DM run path: unarchives if
    /// archived, names a new chat after the automation, posts a `MessageKind::Automation` trigger, and either queues
    /// behind an active run or starts a new run.
    fn send_automation_to_dm(self: &Arc<Self>, dm_id: &str, title: &str, trigger_body: &str, prompt_text: &str) -> Answer<()> {
        let stored = self.store.channel(dm_id)?;
        let settings = self.settings()?;
        if stored.archived {
            self.store.set_archived(std::slice::from_ref(&stored.id), false)?;
            self.changed_channel(dm_id);
        }
        if self.store.newest(dm_id)? == 0 {
            let name = if stored.name == NEW_CHAT { chat_name(title) } else { None };
            self.store.begin_chat(dm_id, name.as_deref())?;
        }
        let folder = self.folder_of(&stored);
        if stored.folder.is_none() {
            std::fs::create_dir_all(&folder).map_err(|error| format!("Could not make a scratch folder: {error}."))?;
        }
        let mut runs = held(&self.runs);
        let message = match runs.get_mut(dm_id) {
            Some(run) => {
                let message = self.store.post(Draft {
                    channel_id: dm_id,
                    run_id: &run.id,
                    from: AUTOMATION,
                    to: vec![LEAD.to_owned()],
                    kind: MessageKind::Automation,
                    main: true,
                    body: trigger_body,
                    images: Vec::new(),
                    verdict: None,
                    author: None,
                    thread: None,
                })?;
                run.waiting.push(Item::plain(prompt_text.to_owned(), Vec::new(), true, Some(message.id.clone())));
                message
            }
            None => {
                let run_id = random_id(8);
                let message = self.store.post(Draft {
                    channel_id: dm_id,
                    run_id: &run_id,
                    from: AUTOMATION,
                    to: vec![LEAD.to_owned()],
                    kind: MessageKind::Automation,
                    main: true,
                    body: trigger_body,
                    images: Vec::new(),
                    verdict: None,
                    author: None,
                    thread: None,
                })?;
                let mut items: Vec<Item> = stored.paused_items.iter().map(|(text, person)| Item::plain(text.clone(), Vec::new(), *person, None)).collect();
                if stored.paused_until.is_some() {
                    self.store.set_channel_paused(dm_id, None, &[], &[])?;
                }
                items.push(Item::plain(prompt_text.to_owned(), Vec::new(), true, None));
                self.start_run(&mut runs, stored, folder, &settings, run_id, items);
                message
            }
        };
        drop(runs);
        self.emit("message", &message);
        self.changed_channel(dm_id);
        Ok(())
    }

    /// Keeps a new automation of a channel, its next run worked out from now.
    fn add_automation(&self, channel_id: &str, title: &str, prompt: &str, schedule: Schedule, skills: Vec<String>, model: Option<Seat>) -> Answer<Automation> {
        let stored = self.store.channel(channel_id)?;
        if stored.kind != ChannelKind::Channel {
            return Err("Only a channel's lead runs automations.".to_owned());
        }
        let (title, prompt) = automations::check_words(title, prompt)?;
        let schedule = schedule.checked()?;
        let now = (self.clock)();
        let next_run = automations::next_run(&schedule, now).ok_or_else(|| "That time has passed.".to_owned())?;
        let automation = Automation {
            id: random_id(4),
            channel_id: channel_id.to_owned(),
            title,
            prompt,
            schedule,
            skills,
            model,
            last_channel_id: None,
            next_run,
            last_run: None,
            paused: false,
            created_at: now,
        };
        self.store.put_automation(&automation)?;
        self.automations_changed();
        Ok(automation)
    }

    /// The person pauses, resumes or edits an automation. A new schedule, or one resumed, runs next from now.
    fn set_automation(&self, params: &Value) -> Answer<Automation> {
        let mut automation = self.store.automation(&given::<String>(params, "id")?)?;
        let now = (self.clock)();
        let title = params["title"].as_str().unwrap_or(&automation.title).to_owned();
        let prompt = params["prompt"].as_str().unwrap_or(&automation.prompt).to_owned();
        (automation.title, automation.prompt) = automations::check_words(&title, &prompt)?;
        if let Some(model) = params.get("model") {
            automation.model = automations::read_model(model.clone())?;
        }
        let mut schedule_changed = false;
        if !params["schedule"].is_null() {
            let next_schedule = automations::read(params["schedule"].clone())?;
            if next_schedule != automation.schedule {
                automation.schedule = next_schedule;
                schedule_changed = true;
            }
        }
        let mut again = schedule_changed;
        if let Some(paused) = params["paused"].as_bool() {
            again |= automation.paused && !paused;
            automation.paused = paused;
        }
        if again {
            automation.next_run = match automation.schedule {
                // A one-time run resumed after its time runs now.
                Schedule::Once { at, until: None } if !schedule_changed => at,
                Schedule::Once { at, until: Some(end) } if !schedule_changed => {
                    if end <= now {
                        at
                    } else {
                        automations::next_run_after(&automation.schedule, now, automation.last_run).ok_or_else(|| "That time has passed.".to_owned())?
                    }
                }
                _ => automations::next_run_after(&automation.schedule, now, automation.last_run).ok_or_else(|| "That time has passed.".to_owned())?,
            };
        }
        self.store.put_automation(&automation)?;
        self.automations_changed();
        Ok(automation)
    }

    /// The lead schedules work in its channel, with skills for its task, and the channel shows a quiet line saying
    /// so. Says it back in words.
    fn lead_schedules(&self, context: &Context, title: &str, prompt: &str, schedule: Value, skills: &[String], model: Option<Value>) -> Answer<String> {
        let schedule = automations::read(schedule)?;
        let model = model.map(automations::read_model).transpose()?.flatten();
        let skills: Vec<String> = self.task_skills(skills)?.into_iter().map(|skill| skill.name).collect();
        let automation = self.add_automation(&context.channel_id, title, prompt, schedule, skills, model)?;
        let line = json!({"id": automation.id, "title": automation.title}).to_string();
        self.say_with_snapshot(context, LEAD, &[USER], MessageKind::Scheduled, true, &line, None, false);
        Ok(format!("Scheduled {}.", automations::line(&automation)))
    }

    /// The lead removes one of its channel's automations.
    fn lead_unschedules(&self, context: &Context, id: &str) -> Answer<String> {
        let automation = self.store.automation(id).ok().filter(|kept| kept.channel_id == context.channel_id);
        let automation = automation.ok_or_else(|| format!("There is no automation {id} in this channel."))?;
        let skills = self.delete_automation(id)?.unwrap_or_default();
        let also = if skills.is_empty() { String::new() } else { format!(" and its skills {}", skills.join(", ")) };
        Ok(format!("Removed '{}'{also}.", automation.title))
    }

    /// Lists the automations of the lead's channel.
    fn lead_lists_schedules(&self, context: &Context) -> Answer<String> {
        let lines: Vec<String> =
            self.store.automations()?.iter().filter(|kept| kept.channel_id == context.channel_id).map(|kept| format!("- {}", automations::line(kept))).collect();
        Ok(if lines.is_empty() { "This channel has no automations.".to_owned() } else { lines.join("\n") })
    }

    /// The choices for who can run a scheduled automation: Team first, then each signed-in model's label and the
    /// `provider`/`model` values to pass as `schedule`'s `model`.
    fn lead_schedule_models(&self) -> Answer<String> {
        let mut lines = vec!["- Team (omit `model`)".to_owned()];
        for provider in held(&self.providers).iter().filter(|provider| provider.installed && provider.signed_in) {
            for model in &provider.models {
                lines.push(format!("- {} (provider: {}, model: {})", model.label, provider.id.as_str(), model.id));
            }
        }
        Ok(lines.join("\n"))
    }

    // ---- Tasks

    /// Shows a task as it is now.
    fn task_changed(&self, channel_id: &str, id: &str) {
        if self.events.receiver_count() == 0 {
            return;
        }
        if let Ok(Some(kept)) = self.store.task(channel_id, id) {
            self.emit("task", &kept.task);
        }
        self.changed_channel(channel_id);
    }

    /// A task that can still be worked on: one not done and not stopped.
    fn task_to_go_on(&self, channel_id: &str, id: &str) -> Answer<StoredTask> {
        let id = id.trim().trim_start_matches('#');
        let kept = self.store.task(channel_id, id)?.ok_or_else(|| format!("There is no task {id} in this channel."))?;
        if matches!(kept.task.status, TaskStatus::Done | TaskStatus::Stopped) {
            return Err(format!("{} is over: start a new task for more.", team::named_task(&kept.task.id, &kept.task.title)));
        }
        Ok(kept)
    }

    /// Keeps a message in a task's thread and shows it.
    #[allow(clippy::too_many_arguments)]
    fn say_in_task(&self, kept: &StoredTask, from: &str, to: &str, kind: MessageKind, body: &str, verdict: Option<Verdict>, author: Option<Author>) {
        let run_id = task_run(&kept.task.id);
        let draft = Draft {
            channel_id: &kept.task.channel_id,
            run_id: &run_id,
            from,
            to: vec![to.to_owned()],
            kind,
            main: false,
            body,
            images: Vec::new(),
            verdict,
            author,
            thread: Some(&kept.task.id),
        };
        if let Ok(message) = self.store.post(draft) {
            self.emit("message", &message);
            self.task_changed(&kept.task.channel_id, &kept.task.id);
        }
    }

    /// Ends a task: its seat is free again, and what a writing one left in its seat's worktree goes with its next task.
    fn end_task(&self, kept: &StoredTask, status: TaskStatus) {
        let channel_id = &kept.task.channel_id;
        if status != TaskStatus::Done && kept.task.writes && kept.worktree.is_some() {
            let _ = self.store.set_seat_state(channel_id, &kept.task.handle, SeatState::Clean, None);
        }
        held(&self.baselines).remove(&(channel_id.clone(), kept.task.id.clone()));
        let _ = self.store.set_task_status(channel_id, &kept.task.id, status);
        self.task_changed(channel_id, &kept.task.id);
    }

    /// Where a task's worker works, and what it may do there.
    async fn task_place(&self, context: &Context, kept: &StoredTask) -> (PathBuf, Access) {
        if !kept.task.writes {
            let cwd = if context.want_worktrees {
                worktrees::existing_team_cwd(self.paths(), &self.data_dir, &context.folder, &context.channel_id).await
            } else {
                None
            };
            return (cwd.unwrap_or_else(|| context.folder.clone()), Access::Read);
        }
        (kept.worktree.as_ref().map_or_else(|| context.folder.clone(), PathBuf::from), context.access)
    }

    /// The lead starts a task: picks a free worker seat immediately, or enqueues the task when all seats are busy
    /// (with `worker` omitted) so it dispatches automatically as soon as any worker finishes.
    async fn start_task(
        self: &Arc<Self>,
        context: &Arc<Context>,
        title: &str,
        prompt: &str,
        writes: bool,
        worker: Option<&str>,
        skill_names: &[String],
    ) -> Answer<String> {
        let title: String = title.trim().chars().take(80).collect::<String>().trim().to_owned();
        let prompt = prompt.trim();
        if title.is_empty() || prompt.is_empty() {
            return Err("A task needs a title and a prompt.".to_owned());
        }
        let length = prompt.chars().count();
        if length > MAX_TASK_PROMPT {
            return Err(format!(
                "That prompt is {length} characters, and a task's prompt can be at most {MAX_TASK_PROMPT}: keep the context pack focused on the files and lines needed."
            ));
        }
        let team = self.fresh_team(context);
        let workers: Vec<&Agent> = team.iter().filter(|agent| agent.role == Role::Worker).collect();
        if workers.is_empty() {
            return Err("This team has no workers, so it cannot start tasks.".to_owned());
        }
        if writes && context.access == Access::Read {
            return Err("This team only reads, so a task cannot write.".to_owned());
        }
        let task_skills = self.task_skills(skill_names)?;
        let skill_names: Vec<String> = task_skills.iter().map(|skill| skill.name.clone()).collect();
        let tasks = self.store.tasks(&context.channel_id)?;
        let open: Vec<&StoredTask> = tasks.iter().filter(|kept| unfinished(kept.task.status)).collect();
        let seat_busy = |handle: &str| open.iter().find(|kept| kept.task.handle == handle && occupies_seat(kept.task.status));
        let named = |kept: &StoredTask| team::named_task(&kept.task.id, &kept.task.title);

        let chosen = match worker.map(|name| name.trim().trim_start_matches('@').to_ascii_lowercase()) {
            Some(name) => {
                let Some(agent) = workers.iter().find(|agent| agent.handle == name) else {
                    let handles: Vec<&str> = workers.iter().map(|agent| agent.handle.as_str()).collect();
                    return Err(format!("There is no {name} on this team. Its workers are {}.", handles.join(", ")));
                };
                if let Some(kept) = seat_busy(&agent.handle) {
                    return Err(format!("{name} is busy with {}.", named(kept)));
                }
                Some(*agent)
            }
            None => workers.iter().find(|agent| seat_busy(&agent.handle).is_none()).copied(),
        };

        let root = self.store.latest_main_seq_before(&context.channel_id, LEAD, i64::MAX)?;
        let Some(agent) = chosen else {
            // All worker seats are busy: enqueue automatically so the first worker to finish picks it up.
            let queued_count = open.iter().filter(|kept| kept.task.status == TaskStatus::Queued).count();
            let provisional = workers[queued_count % workers.len()];
            let kept = self.store.add_queued_task(
                &context.channel_id,
                &provisional.handle,
                &title,
                writes,
                prompt,
                &Author::from(provisional),
                root,
                &skill_names,
            )?;
            if let Some(run) = held(&self.runs).get_mut(&context.channel_id).filter(|run| run.id == context.run_id) {
                run.started.push(kept.task.id.clone());
            }
            self.task_changed(&context.channel_id, &kept.task.id);
            return Ok(format!(
                "Queued {} (all workers busy; it will start automatically as soon as a worker is free).",
                named(&kept)
            ));
        };

        // A writing task works in a worktree of its own, from the channel's branch. Without git, only one writing
        // task modifies the folder at a time: queue overflow when `worker` is unset, or report when pinned.
        let wt = if writes { self.team_worktree(context, context.access).await? } else { None };
        if writes && wt.is_none() {
            if let Some(existing) = open.iter().find(|kept| kept.task.writes && kept.task.status != TaskStatus::Queued) {
                if worker.is_some() {
                    return Err(format!(
                        "{} is not a git repository, so one writing task works in it at a time, and {} is writing there now.",
                        context.folder.display(),
                        named(existing)
                    ));
                }
                let kept = self.store.add_queued_task(
                    &context.channel_id,
                    &agent.handle,
                    &title,
                    writes,
                    prompt,
                    &Author::from(agent),
                    root,
                    &skill_names,
                )?;
                if let Some(run) = held(&self.runs).get_mut(&context.channel_id).filter(|run| run.id == context.run_id) {
                    run.started.push(kept.task.id.clone());
                }
                self.task_changed(&context.channel_id, &kept.task.id);
                return Ok(format!(
                    "Queued {} (waiting for {} to finish writing in this non-git folder).",
                    named(&kept),
                    named(existing)
                ));
            }
        }

        let kept = self.store.add_task(&context.channel_id, &agent.handle, &title, writes, prompt, &Author::from(agent), root, &skill_names)?;
        if let Some(run) = held(&self.runs).get_mut(&context.channel_id).filter(|run| run.id == context.run_id) {
            run.started.push(kept.task.id.clone());
        }
        if let Err(error) = self.launch_task(context, kept.clone(), agent, wt, &task_skills).await {
            self.end_task(&kept, TaskStatus::Failed);
            return Err(error);
        }
        Ok(format!("Started {} on {}.", named(&kept), agent.handle))
    }

    /// Prepares a task's worktree (if writing), posts its prompt to the task thread, and starts its worker turn.
    async fn launch_task(
        self: &Arc<Self>,
        context: &Arc<Context>,
        mut kept: StoredTask,
        agent: &Agent,
        wt: Option<ActiveWorktree>,
        task_skills: &[SkillText],
    ) -> Answer<()> {
        let mut has_worktree = false;
        if kept.task.writes {
            if let Some(wt) = wt {
                let dir = {
                    let merge_lock = self.merge_lock(&context.channel_id);
                    let _merge = merge_lock.lock().await;
                    let repo_lock = self.repo_lock(&wt.repo_root);
                    let _repo = repo_lock.lock().await;
                    // What the lead or the person committed since the last task is there for this one to build on.
                    worktrees::catch_up(self.paths(), &wt.team_dir, &format!("refs/heads/{}", wt.base_branch)).await;
                    worktrees::prepare_worker_worktree(
                        self.paths(),
                        &self.store,
                        &self.data_dir,
                        &wt.repo_root,
                        &wt.rel_prefix,
                        &context.channel_id,
                        &agent.handle,
                        &wt.branch,
                        &context.copy_ignored,
                    )
                    .await?
                };
                let head = self.paths().git(&dir, &["rev-parse", "HEAD"]).await?;
                let cwd = wt.seat_cwd(&dir).display().to_string();
                let base = head.stdout.trim().to_owned();
                self.store.set_task_worktree(&context.channel_id, &kept.task.id, Some(&cwd), Some(&base))?;
                (kept.worktree, kept.base) = (Some(cwd), Some(base));
                has_worktree = true;
            } else {
                let baseline = worktrees::capture_direct_baseline(self.paths(), &context.folder).await;
                held(&self.baselines).insert((context.channel_id.clone(), kept.task.id.clone()), baseline);
            }
        }
        let lead_author = self.fresh_team(context).first().map(Author::from);
        self.task_changed(&context.channel_id, &kept.task.id);
        self.say_in_task(&kept, LEAD, &agent.handle, MessageKind::Task, &kept.task.request, None, lead_author);

        let (cwd, _) = self.task_place(context, &kept).await;
        let brief = team::worker_brief(&agent.handle, &cwd.display().to_string(), &context.extra_folders, has_worktree, kept.task.writes, &self.notes_for(&context.channel_id), &kept.task.request, task_skills);
        self.tell_worker(context.clone(), &kept, brief, Vec::new(), true);
        Ok(())
    }

    /// Dispatches any queued tasks in `context.channel_id` onto newly freed worker seats, FIFO.
    async fn dispatch_queued(self: &Arc<Self>, context: &Arc<Context>) {
        let team = self.fresh_team(context);
        let workers: Vec<Agent> = team.iter().filter(|agent| agent.role == Role::Worker).cloned().collect();
        if workers.is_empty() {
            return;
        }
        loop {
            let Ok(tasks) = self.store.tasks(&context.channel_id) else { return };
            let open: Vec<&StoredTask> = tasks.iter().filter(|kept| unfinished(kept.task.status)).collect();
            let Some(free_agent) = workers
                .iter()
                .find(|agent| !open.iter().any(|kept| kept.task.handle == agent.handle && occupies_seat(kept.task.status)))
                .cloned()
            else {
                return;
            };
            let queued: Vec<&StoredTask> = open.iter().copied().filter(|kept| kept.task.status == TaskStatus::Queued).collect();
            if queued.is_empty() {
                return;
            }
            let has_active_direct_writer = open.iter().any(|kept| kept.task.writes && kept.task.status != TaskStatus::Queued);
            let mut next_pick = None;
            let mut cached_wt: Option<Option<ActiveWorktree>> = None;
            for candidate in queued {
                if candidate.task.writes {
                    let wt = match &cached_wt {
                        Some(wt) => wt.clone(),
                        None => {
                            let resolved = self.team_worktree(context, context.access).await.ok().flatten();
                            cached_wt = Some(resolved.clone());
                            resolved
                        }
                    };
                    if wt.is_none() && has_active_direct_writer {
                        continue;
                    }
                    next_pick = Some((candidate.clone(), wt));
                    break;
                } else {
                    next_pick = Some((candidate.clone(), None));
                    break;
                }
            }
            let Some((mut picked, wt)) = next_pick else { return };
            let author = Author::from(&free_agent);
            if self.store.assign_task_worker(&context.channel_id, &picked.task.id, &free_agent.handle, &author).is_err() {
                return;
            }
            picked.task.handle = free_agent.handle.clone();
            picked.task.author = author;
            picked.task.status = TaskStatus::Working;
            let task_skills = self.task_skills(&picked.skills).unwrap_or_default();
            if let Err(error) = self.launch_task(context, picked.clone(), &free_agent, wt, &task_skills).await {
                self.say_in_task(&picked, &free_agent.handle, LEAD, MessageKind::Error, &error, None, Some(Author::from(&free_agent)));
                self.end_task(&picked, TaskStatus::Failed);
                self.tell_lead(&context.channel_id, Item::plain(team::worker_failed(&free_agent.handle, &team::named_task(&picked.task.id, &picked.task.title), &context.person), Vec::new(), false, None));
            }
        }
    }

    /// Gives a task's worker what was written to it: in the turn after the one under way, or in a turn of its own
    /// in the task's session. `briefed` when the text holds the task's brief. True when it waits for the turn under way.
    fn tell_worker(self: &Arc<Self>, context: Arc<Context>, kept: &StoredTask, text: String, images: Vec<MessageImage>, briefed: bool) -> bool {
        let key = (kept.task.channel_id.clone(), kept.task.id.clone());
        let mut workers = held(&self.workers);
        if let Some(worker) = workers.get_mut(&key) {
            worker.queued.push((text, images));
            return true;
        }
        if kept.task.status != TaskStatus::Working {
            let _ = self.store.set_task_status(&key.0, &key.1, TaskStatus::Working);
        }
        let cancel = Arc::new(Notify::new());
        let task = tokio::spawn(self.clone().work(context, key.1.clone(), text, images, briefed, cancel.clone()));
        workers.insert(key.clone(), Worker { task, queued: Vec::new(), cancel });
        drop(workers);
        self.task_changed(&key.0, &key.1);
        self.changed_channel(&key.0);
        false
    }

    /// A task's worker at work: a turn on what it was given, then one on what was written to it meanwhile, until
    /// nothing is left. Its last reply is its report to the lead.
    async fn work(self: Arc<Self>, context: Arc<Context>, task_id: String, mut prompt: String, mut images: Vec<MessageImage>, mut briefed: bool, cancel: Arc<Notify>) {
        let channel_id = context.channel_id.clone();
        let key = (channel_id.clone(), task_id.clone());
        /// Frees the task's seat in `workers` however its work ends, unless another worker took the task since.
        struct Done<'a> {
            engine: &'a Engine,
            key: &'a TaskKey,
            cancel: &'a Arc<Notify>,
        }
        impl Done<'_> {
            /// Frees it, unless written to meanwhile: then it takes what was written, for its next turn.
            fn release(&self) -> Vec<(String, Vec<MessageImage>)> {
                self.take(true)
            }

            /// What was written to it meanwhile, letting go of its seat only when `free` and nothing was.
            fn take(&self, free: bool) -> Vec<(String, Vec<MessageImage>)> {
                let mut workers = held(&self.engine.workers);
                let Some(worker) = workers.get_mut(self.key).filter(|worker| Arc::ptr_eq(&worker.cancel, self.cancel)) else { return Vec::new() };
                let queued = std::mem::take(&mut worker.queued);
                if free && queued.is_empty() {
                    workers.remove(self.key);
                    drop(workers);
                    self.engine.changed_channel(&self.key.0);
                }
                queued
            }
        }
        impl Drop for Done<'_> {
            fn drop(&mut self) {
                while !self.release().is_empty() {}
            }
        }
        let done = Done { engine: &self, key: &key, cancel: &cancel };
        loop {
            let Ok(Some(kept)) = self.store.task(&channel_id, &task_id) else { return };
            let named = team::named_task(&kept.task.id, &kept.task.title);
            let Some(mut agent) = context.agent(&kept.task.handle).cloned() else {
                let error = format!("{} is no longer on the team.", kept.task.handle);
                self.say_in_task(&kept, &kept.task.handle, LEAD, MessageKind::Error, &error, None, None);
                self.end_task(&kept, TaskStatus::Failed);
                self.tell_lead(&channel_id, Item::plain(team::worker_failed(&kept.task.handle, &named, &context.person), Vec::new(), false, None));
                return;
            };
            if let Some(seat) = &kept.seat {
                agent = on_seat(&agent, seat);
            }
            // A worker with no session of the task, as when its first turn failed, does not know what it was asked.
            if !briefed && kept.session.as_deref().is_none_or(|session| !self.kept(&agent, session)) {
                let (brief, stands) = self.task_so_far(&context, &kept).await;
                prompt = team::start_over(&brief, &stands, &prompt);
            }
            let (cwd, access) = self.task_place(&context, &kept).await;
            let turned = tokio::select! {
                biased;
                _ = cancel.notified() => return,
                turned = self.task_turn(&context, &kept.task.id, &agent, &cwd, access, kept.session.as_deref(), &prompt, &images) => turned,
            };
            let reply = match turned {
                Ok(reply) => reply,
                Err(error) => {
                    // At a usage limit the worker pauses on its own CLI until the limit resets.
                    if let Some(until) = self.hit_limit(agent.provider, &error) {
                        return self.pause_task(&kept, until);
                    }
                    self.say_in_task(&kept, &agent.handle, LEAD, MessageKind::Error, &error, None, Some(Author::from(&agent)));
                    self.end_task(&kept, TaskStatus::Failed);
                    self.dispatch_queued(&context).await;
                    self.tell_lead(&channel_id, Item::plain(team::worker_failed(&agent.handle, &named, &context.person), Vec::new(), false, None));
                    return;
                }
            };
            if let Some(session) = reply.session.as_deref() {
                let _ = self.store.set_task_session(&channel_id, &task_id, Some(session));
            }
            self.say_in_task(&kept, &agent.handle, LEAD, MessageKind::Report, &reply.text, None, Some(Author::from(&agent).at(reply.speed)));
            // What was written to it meanwhile is its next turn. With nothing, its report wakes the lead and it waits
            // on the lead until finished or written to again.
            let mut queued = done.take(false);
            if queued.is_empty() {
                let asks = team::asks(&reply.text);
                let _ = self.store.set_task_status(&channel_id, &task_id, TaskStatus::Waiting);
                self.task_changed(&channel_id, &task_id);
                self.tell_lead(&channel_id, Item::plain(team::worker_report(&agent.handle, &named, &reply.text, asks), Vec::new(), false, None));
                queued = done.release();
                if queued.is_empty() {
                    return;
                }
                let _ = self.store.set_task_status(&channel_id, &task_id, TaskStatus::Working);
                self.task_changed(&channel_id, &task_id);
            }
            let (texts, next_images) = split_waiting(queued);
            (prompt, images, briefed) = (texts.join("\n\n"), next_images, false);
        }
    }

    /// One turn of a task's worker, or of the reviewer checking it, kept in the task's log.
    #[allow(clippy::too_many_arguments)]
    async fn task_turn(
        self: &Arc<Self>,
        context: &Context,
        task_id: &str,
        agent: &Agent,
        cwd: &Path,
        access: Access,
        session: Option<&str>,
        prompt: &str,
        images: &[MessageImage],
    ) -> Answer<providers::Reply> {
        let one_at_a_time = held(&self.turns).entry((context.channel_id.clone(), agent.handle.clone())).or_default().clone();
        let _turn = one_at_a_time.lock().await;
        let _working = Working::start(self, &context.channel_id, &agent.handle);
        let session = session.filter(|session| self.kept(agent, session));
        let (effort, fast) = self.takes(agent);
        let base_browser = context.browser_for(agent.provider, access);
        let browser_lease = self.prepare_browser(&context.channel_id, &agent.handle, base_browser);
        let browser = browser_lease.as_ref().map(crate::browser::BrowserLease::command).or(base_browser);
        let computer_guard = self.prepare_computer(context.computer_for(agent.provider, access), &context.channel_id, agent, access, true, cwd).await;
        let computer = computer_guard.as_ref().map(ComputerGrantGuard::env);
        let claude_mcp = if (browser.is_some() || computer.is_some()) && agent.provider == ProviderId::Claude {
            let dir = browser_lease.as_ref().map_or(self.data_dir.as_path(), crate::browser::BrowserLease::dir);
            providers::ensure_claude_mcp_config(dir, browser, false, computer.is_some())?
        } else {
            None
        };
        // A fresh session opens with a worker's or the reviewer's brief: it hears of the browser & computer tools after it.
        let writes = writable(cwd, &context.extra_folders, access);
        let briefed = session.is_none().then(|| {
            let b = team::with_computer(team::with_browser(prompt.to_owned(), browser.is_some()), computer.is_some());
            team::with_sandbox(b, sandboxed(agent, access, &writes, context.internet))
        });
        let prompt = briefed.as_deref().unwrap_or(prompt);
        let turn = Turn {
            provider: agent.provider,
            model: &agent.model,
            effort,
            fast,
            access,
            folder: cwd,
            extra_folders: &context.extra_folders,
            session,
            prompt,
            images,
            browser,
            browser_mcp_config: claude_mcp.as_deref(),
            bridge: None,
            computer,
            live: None,
            teammates: false,
            system: None,
            apart: false,
            asks: true,
            sandbox: Some(self.bounds(context)),
        };
        let never = Notify::new();
        let reply = self.agent_turn(&context.channel_id, &task_run(task_id), agent, turn, &never).await;
        // A session the CLI no longer has cannot be continued: retry fresh unless it hit auth or a usage limit.
        let reply = match reply {
            Err(error) if session.is_some() && !providers::is_auth_error(&error) && self.hit_limit(agent.provider, &error).is_none() => {
                let fresh_prompt = team::with_sandbox(team::with_browser(prompt.to_owned(), browser.is_some()), sandboxed(agent, access, &writes, context.internet));
                let fresh_turn = Turn { session: None, prompt: &fresh_prompt, ..turn };
                self.agent_turn(&context.channel_id, &task_run(task_id), agent, fresh_turn, &never).await.map_err(|_| error)
            }
            other => other,
        };
        if let Err(error) = &reply {
            self.recheck_signed_in(agent.provider, error);
        }
        reply
    }

    /// The lead finishes a task: merges a writing task's work into the channel's branch and frees its worker seat
    /// immediately (auto-dispatching any queued task). If the team has a reviewer and there is a diff, review runs in
    /// the background and notifies the lead when it completes; otherwise the task lands and completes immediately.
    async fn finish_task(self: &Arc<Self>, context: &Arc<Context>, task_id: &str) -> Answer<String> {
        let kept = self.task_to_go_on(&context.channel_id, task_id)?;
        let (channel_id, handle) = (&context.channel_id, &kept.task.handle);
        let named = team::named_task(&kept.task.id, &kept.task.title);
        if kept.task.status == TaskStatus::Queued {
            return Err(format!("{named} is still queued and has not started yet."));
        }
        if kept.task.status == TaskStatus::Reviewing {
            return Err(format!("{named} is already being reviewed in the background."));
        }
        if held(&self.workers).contains_key(&(channel_id.clone(), kept.task.id.clone())) {
            return Err(format!("{handle} is still working on {named}: finish it once it reports."));
        }
        let mut diff = None;
        let mut merged: Option<ActiveWorktree> = None;
        let mut brought = false;
        if kept.task.writes {
            match &kept.worktree {
                Some(_) => {
                    let wt = self.team_worktree(context, context.access).await?.ok_or_else(|| "The channel's worktree is gone.".to_owned())?;
                    let dir = worktrees::seat_dir(&self.data_dir, channel_id, handle);
                    let worker_ref = worktrees::seat_ref(channel_id, handle);
                    let (outcome, before) = {
                        let merge_lock = self.merge_lock(channel_id);
                        let _merge = merge_lock.lock().await;
                        let before = self.paths().git(&wt.team_dir, &["rev-parse", "HEAD"]).await?.stdout.trim().to_owned();
                        worktrees::snapshot_seat(self.paths(), &dir, Some(&worker_ref), &format!("umbratic: {handle} work"), &context.copy_ignored).await?;
                        (worktrees::merge_worker_into_team(self.paths(), &wt.team_dir, &dir, &wt.branch, handle, &worker_ref, &context.copy_ignored).await?, before)
                    };
                    match outcome {
                        MergeOutcome::Conflict { files } => {
                            let _ = self.store.set_seat_state(channel_id, handle, SeatState::Dirty, None);
                            let _ = self.store.set_task_status(channel_id, &kept.task.id, TaskStatus::Waiting);
                            self.task_changed(channel_id, &kept.task.id);
                            return Err(format!(
                                "Bringing in {named} hit merge conflicts in {}. {handle}'s worktree has the channel's work merged into it, with conflict markers. \
                                 The task is waiting: ask {handle} with `message_task` to resolve them, then call `finish_task` again.",
                                files.join(", ")
                            ));
                        }
                        MergeOutcome::NoChanges => {
                            let _ = self.store.set_seat_state(channel_id, handle, SeatState::Clean, None);
                        }
                        MergeOutcome::Merged { head } => {
                            let _ = self.store.set_seat_state(channel_id, handle, SeatState::Clean, Some(&head));
                            self.store.set_task_land_range(channel_id, &kept.task.id, &before, &head)?;
                            brought = true;
                        }
                    }
                    if let Some(base) = &kept.base {
                        diff = worktrees::diff_since(self.paths(), &dir, base).await.ok().flatten();
                    }
                    merged = Some(wt);
                }
                None => {
                    let baseline = held(&self.baselines).remove(&(channel_id.clone(), kept.task.id.clone()));
                    if let Some(baseline) = baseline {
                        diff = worktrees::direct_changes_since(self.paths(), &context.folder, &baseline).await.ok().flatten();
                        held(&self.baselines).insert((channel_id.clone(), kept.task.id.clone()), baseline);
                    }
                }
            }
        }
        let direct = if kept.worktree.is_none() { diff.clone() } else { None };
        // A task whose changes git refused, with nothing new since, was reviewed already: it only lands again.
        if kept.task.landing.as_ref().is_some_and(|landing| landing.status == TaskLandingStatus::Blocked) && !brought {
            diff = None;
        }

        if let (Some(_), Some(diff)) = (self.reviewer_now(context), diff) {
            let round = kept.reviews + 1;
            let _ = self.store.set_task_reviews(channel_id, &kept.task.id, round);
            let _ = self.store.set_task_status(channel_id, &kept.task.id, TaskStatus::Reviewing);
            self.task_changed(channel_id, &kept.task.id);
            let cwd = merged.as_ref().map_or_else(|| context.folder.clone(), ActiveWorktree::team_cwd);
            let key = (channel_id.clone(), kept.task.id.clone());
            let cancel = Arc::new(Notify::new());
            let review_task = tokio::spawn(self.clone().run_review(
                context.clone(),
                kept.clone(),
                cwd,
                diff,
                direct,
                round,
                cancel.clone(),
            ));
            held(&self.reviews).insert(key, ActiveReview { task: review_task, cancel });
            self.changed_channel(channel_id);
            self.dispatch_queued(context).await;
            return Ok(format!("Merged {named} and sent its diff to {REVIEWER} in the background. {handle} is free for the next task."));
        }

        let mut said = format!("{named} is done.");
        let mut work = None;
        let landed = if kept.task.writes {
            let fresh = self.store.task(channel_id, &kept.task.id)?.unwrap_or_else(|| kept.clone());
            work.clone_from(&fresh.land_to);
            self.land_task(channel_id, &context.folder, &context.copy_ignored, &fresh, direct.as_ref()).await?
        } else {
            None
        };
        match &landed {
            Some(landing) if landing.status == TaskLandingStatus::Blocked => {
                let _ = self.store.set_task_status(channel_id, &kept.task.id, TaskStatus::Waiting);
                let reason = landing.error.clone().unwrap_or_default();
                said.push_str(&format!("\n\n{}", team::not_applied(&landing.branch, &reason, &context.person, work.as_deref())));
            }
            Some(landing) => {
                self.end_task(&kept, TaskStatus::Done);
                if let Some(commit) = &landing.commit {
                    said.push_str(&format!("\n\n{}", team::applied(&landing.branch, commit)));
                }
            }
            None => self.end_task(&kept, TaskStatus::Done),
        }
        self.changed_channel(channel_id);
        self.dispatch_queued(context).await;
        Ok(said)
    }

    /// Runs a task's review in the background while its worker seat is already free for queued work. Lands the task
    /// on PASS (or final check) and wakes the lead with a concise verdict. A reviewer changed meanwhile starts the
    /// check over; one turned off ends it, and the task lands unchecked.
    #[allow(clippy::too_many_arguments)]
    async fn run_review(
        self: Arc<Self>,
        context: Arc<Context>,
        kept: StoredTask,
        cwd: PathBuf,
        diff: worktrees::DiffReport,
        direct: Option<worktrees::DiffReport>,
        round: u32,
        cancel: Arc<Notify>,
    ) {
        let channel_id = context.channel_id.clone();
        let key = (channel_id.clone(), kept.task.id.clone());
        let handle = kept.task.handle.clone();
        let named = team::named_task(&kept.task.id, &kept.task.title);

        struct ReviewGuard<'a> {
            engine: &'a Engine,
            key: &'a TaskKey,
            cancel: &'a Arc<Notify>,
        }
        impl Drop for ReviewGuard<'_> {
            fn drop(&mut self) {
                let removed = {
                    let mut reviews = held(&self.engine.reviews);
                    if reviews.get(self.key).is_some_and(|entry| Arc::ptr_eq(&entry.cancel, self.cancel)) {
                        reviews.remove(self.key);
                        true
                    } else {
                        false
                    }
                };
                if removed {
                    self.engine.changed_channel(&self.key.0);
                }
            }
        }
        let _guard = ReviewGuard { engine: &self, key: &key, cancel: &cancel };

        let prompt = format!(
            "{}\n\n{}",
            team::reviewer_brief(&cwd.display().to_string(), &context.extra_folders) + &team::project_notes(&self.notes_for(&context.channel_id)),
            team::completion_review_prompt(&kept.task.request, &diff.stat, &diff.diff, round as usize)
        );
        let reviewed = loop {
            let Some(reviewer) = self.reviewer_now(&context) else { break None };
            tokio::select! {
                biased;
                _ = cancel.notified() => return,
                _ = self.reviewer_replaced(&context, &reviewer) => {}
                turned = self.task_turn(&context, &kept.task.id, &reviewer, &cwd, Access::Read, None, &prompt, &[]) => break Some((reviewer, turned)),
            }
        };

        let mut said = match reviewed {
            None => format!("{named} is done; {REVIEWER} was turned off before it had checked it."),
            Some((reviewer, Ok(review))) => {
                let verdict = team::verdict(&review.text);
                self.say_in_task(&kept, REVIEWER, LEAD, MessageKind::Review, &review.text, Some(verdict), Some(Author::from(&reviewer).at(review.speed)));
                if verdict == Verdict::Fail && round < REVIEW_ROUNDS {
                    let _ = self.store.set_task_status(&channel_id, &kept.task.id, TaskStatus::Waiting);
                    self.task_changed(&channel_id, &kept.task.id);
                    self.dispatch_queued(&context).await;
                    self.tell_lead(&channel_id, Item::plain(team::completion_rework_prompt(&review.text, &handle, &named), Vec::new(), false, None));
                    return;
                }
                match verdict {
                    // Keep the lead's context lean on PASS: full review prose stays in the task thread.
                    Verdict::Pass => format!("PASS: {named} is done."),
                    Verdict::Fail => format!("{named} is done after {round} checks, with what {REVIEWER} still found open:\n\n{}", review.text),
                }
            }
            Some((reviewer, Err(error))) => {
                self.say_in_task(&kept, REVIEWER, LEAD, MessageKind::Error, &error, None, Some(Author::from(&reviewer)));
                format!("{named} is done; {REVIEWER} could not check it.")
            }
        };

        let mut work = None;
        let landed = if kept.task.writes {
            let fresh = self.store.task(&channel_id, &kept.task.id).ok().flatten().unwrap_or_else(|| kept.clone());
            work.clone_from(&fresh.land_to);
            match self.land_task(&channel_id, &context.folder, &context.copy_ignored, &fresh, direct.as_ref()).await {
                Ok(landed) => landed,
                Err(error) => {
                    let blocked = match fresh.task.landing.clone() {
                        Some(mut landing) => {
                            landing.status = TaskLandingStatus::Blocked;
                            landing.commit = None;
                            landing.error = Some(error.clone());
                            landing
                        }
                        None => TaskLanding {
                            status: TaskLandingStatus::Blocked,
                            branch: String::new(),
                            commit: None,
                            files_changed: 0,
                            insertions: 0,
                            deletions: 0,
                            files: Vec::new(),
                            remote_label: None,
                            pr_url: None,
                            error: Some(error.clone()),
                        },
                    };
                    let _ = self.store.set_task_landing(&channel_id, &kept.task.id, Some(&blocked));
                    let _ = self.store.set_task_status(&channel_id, &kept.task.id, TaskStatus::Waiting);
                    said.push_str(&format!("\n\n{}", team::not_applied(&blocked.branch, &error, &context.person, fresh.land_to.as_deref())));
                    self.task_changed(&channel_id, &kept.task.id);
                    self.tell_lead(&channel_id, Item::plain(said, Vec::new(), false, None));
                    return;
                }
            }
        } else {
            None
        };
        match &landed {
            Some(landing) if landing.status == TaskLandingStatus::Blocked => {
                let _ = self.store.set_task_status(&channel_id, &kept.task.id, TaskStatus::Waiting);
                let reason = landing.error.clone().unwrap_or_default();
                said.push_str(&format!("\n\n{}", team::not_applied(&landing.branch, &reason, &context.person, work.as_deref())));
            }
            Some(landing) => {
                self.end_task(&kept, TaskStatus::Done);
                if let Some(commit) = &landing.commit {
                    said.push_str(&format!("\n\n{}", team::applied(&landing.branch, commit)));
                }
            }
            None => self.end_task(&kept, TaskStatus::Done),
        }
        self.changed_channel(&channel_id);
        self.dispatch_queued(&context).await;
        self.tell_lead(&channel_id, Item::plain(said, Vec::new(), false, None));
    }

    /// Lands a finished writing task's changes on the branch the person's folder is on, as one commit, and keeps where
    /// they went. In a folder that is not a git repository they are there already: `direct` says what changed.
    async fn land_task(&self, channel_id: &str, folder: &Path, copy_ignored: &[String], kept: &StoredTask, direct: Option<&worktrees::DiffReport>) -> Answer<Option<TaskLanding>> {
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
                    worktrees::apply_to_base(paths, &info.root, &team_dir, None, copy_ignored, squash).await?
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

    /// A task of a channel whose changes landed, with where they went.
    fn landed_task(&self, channel_id: &str, task_id: &str) -> Answer<(StoredTask, TaskLanding)> {
        let id = task_id.trim().trim_start_matches('#');
        let kept = self.store.task(channel_id, id)?.ok_or_else(|| format!("There is no task {id} in this channel."))?;
        let landing = kept.task.landing.clone().ok_or_else(|| format!("{} changed nothing.", team::named_task(&kept.task.id, &kept.task.title)))?;
        Ok((kept, landing))
    }

    /// Keeps where a task's changes are now, and shows it.
    fn keep_landing(&self, kept: &StoredTask, landing: &TaskLanding) -> Answer<Task> {
        self.store.set_task_landing(&kept.task.channel_id, &kept.task.id, Some(landing))?;
        self.task_changed(&kept.task.channel_id, &kept.task.id);
        Ok(self.store.task(&kept.task.channel_id, &kept.task.id)?.map_or_else(|| kept.task.clone(), |fresh| fresh.task))
    }

    /// The git repository the person's folder of a channel is in, for what is done to a task's landed commit.
    async fn landing_repo(&self, channel_id: &str, landing: &TaskLanding) -> Answer<(PathBuf, String)> {
        let commit = landing.commit.clone().ok_or_else(|| "These changes are in a folder that is not a git repository.".to_owned())?;
        let stored = self.store.channel(channel_id)?;
        let folder = self.folder_of(&stored);
        let info = worktrees::inspect_repo(self.paths(), &folder).await?.ok_or_else(|| format!("{} is not a git repository any more.", folder.display()))?;
        Ok((info.root, commit))
    }

    /// Lands a task whose changes git refused, once the person has seen to what stood in the way.
    async fn apply_task(self: &Arc<Self>, channel_id: &str, task_id: &str) -> Answer<Task> {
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
        let landed = self.land_task(channel_id, &folder, &settings.copy_ignored, &kept, None).await?;
        let named = team::named_task(&kept.task.id, &kept.task.title);
        match &landed {
            Some(landing) if landing.status == TaskLandingStatus::Blocked => self.task_changed(channel_id, &kept.task.id),
            _ => {
                if landed.is_none() {
                    self.store.set_task_landing(channel_id, &kept.task.id, None)?;
                }
                self.end_task(&kept, TaskStatus::Done);
                if let Some(TaskLanding { branch, commit: Some(commit), .. }) = &landed {
                    let person = team::user_handle(&settings.user_name);
                    self.tell_lead_later(channel_id, team::person_applied(&person, &named, branch, commit));
                }
                self.changed_channel(channel_id);
            }
        }
        Ok(self.store.task(channel_id, &kept.task.id)?.map_or(kept.task, |fresh| fresh.task))
    }

    /// Takes a task's landed commit off the folder's branch again.
    async fn undo_task(&self, channel_id: &str, task_id: &str) -> Answer<Task> {
        let (kept, mut landing) = self.landed_task(channel_id, task_id)?;
        if !matches!(landing.status, TaskLandingStatus::Applied | TaskLandingStatus::Pushed) {
            return Err(format!("{} is not applied now.", team::named_task(&kept.task.id, &kept.task.title)));
        }
        let (root, commit) = self.landing_repo(channel_id, &landing).await?;
        let undone = {
            let merge_lock = self.merge_lock(channel_id);
            let _merge = merge_lock.lock().await;
            let repo_lock = self.repo_lock(&root);
            let _repo = repo_lock.lock().await;
            worktrees::undo_landing(self.paths(), &root, &worktrees::team_dir(&self.data_dir, channel_id), &landing.branch, &commit).await?
        };
        match undone {
            Ok(()) => {
                landing.status = TaskLandingStatus::Undone;
                landing.error = None;
                let person = team::user_handle(&self.settings()?.user_name);
                self.tell_lead_later(channel_id, team::person_undid(&person, &team::named_task(&kept.task.id, &kept.task.title), &landing.branch));
            }
            Err(reason) => landing.error = Some(reason),
        }
        self.keep_landing(&kept, &landing)
    }

    /// Pushes the folder's branch, with a task's landed commit on it, to its remote.
    async fn push_task(&self, channel_id: &str, task_id: &str) -> Answer<Task> {
        let (kept, mut landing) = self.landed_task(channel_id, task_id)?;
        if !matches!(landing.status, TaskLandingStatus::Applied | TaskLandingStatus::Pushed) {
            return Err(format!("{} is not applied now.", team::named_task(&kept.task.id, &kept.task.title)));
        }
        let (root, _) = self.landing_repo(channel_id, &landing).await?;
        let branch = landing.branch.clone();
        let pushed = {
            let repo_lock = self.repo_lock(&root);
            let _repo = repo_lock.lock().await;
            worktrees::push_branch_to_remote(self.paths(), &root, &branch, &format!("refs/heads/{branch}"), &branch).await?
        };
        landing.remote_label = worktrees::live_remote_place(self.paths(), &root, Some(&branch)).await;
        match pushed {
            worktrees::Pushed::Done => {
                landing.status = TaskLandingStatus::Pushed;
                landing.error = None;
            }
            worktrees::Pushed::NoRemote => landing.error = Some("This folder is not connected to an online repository yet.".to_owned()),
            worktrees::Pushed::Refused(error) => landing.error = Some(error),
        }
        self.keep_landing(&kept, &landing)
    }

    /// Pushes a task's landed commit as a branch of its own and opens a pull request for it into the folder's branch.
    async fn open_task_pr(&self, channel_id: &str, task_id: &str) -> Answer<Task> {
        let (kept, mut landing) = self.landed_task(channel_id, task_id)?;
        if landing.pr_url.is_some() {
            return Ok(kept.task);
        }
        if !matches!(landing.status, TaskLandingStatus::Applied | TaskLandingStatus::Pushed) {
            return Err(format!("{} is not applied now.", team::named_task(&kept.task.id, &kept.task.title)));
        }
        let (root, commit) = self.landing_repo(channel_id, &landing).await?;
        let stored = self.store.channel(channel_id)?;
        let head = format!("umbratic/{}/task-{}", worktrees::branch_slug(&stored.name), kept.task.id);
        let body: String = kept.task.request.trim().chars().take(MAX_PR_BODY).collect();
        let opened = {
            let repo_lock = self.repo_lock(&root);
            let _repo = repo_lock.lock().await;
            worktrees::open_pull_request(self.paths(), &root, &landing.branch, &head, &commit, &kept.task.title, &body).await?
        };
        match opened {
            Ok(Some(url)) => {
                landing.pr_url = Some(url);
                landing.error = None;
            }
            Ok(None) => {
                let place = landing.remote_label.clone().unwrap_or_else(|| "its remote".to_owned());
                landing.error = Some(format!("{head} is on {place}: open a pull request for it there."));
            }
            Err(error) => landing.error = Some(error),
        }
        self.keep_landing(&kept, &landing)
    }

    /// What a task's landed commit changed, as a unified diff; in a folder that is not a git repository, the files.
    async fn task_diff(&self, channel_id: &str, task_id: &str) -> Answer<String> {
        let (_, landing) = self.landed_task(channel_id, task_id)?;
        if landing.commit.is_none() {
            return Ok(landing.files.join("\n"));
        }
        let (root, commit) = self.landing_repo(channel_id, &landing).await?;
        worktrees::commit_diff(self.paths(), &root, &commit).await
    }

    /// Stops a task and its worker (or active background review).
    async fn stop_task(&self, channel_id: &str, task_id: &str) -> Answer<StoredTask> {
        let kept = self.task_to_go_on(channel_id, task_id)?;
        let key = (channel_id.to_owned(), kept.task.id.clone());
        let worker = held(&self.workers).remove(&key);
        if let Some(worker) = worker {
            worker.cancel.notify_waiters();
            worker.task.abort();
            let _ = tokio::time::timeout(Duration::from_secs(3), worker.task).await;
        }
        let review = held(&self.reviews).remove(&key);
        if let Some(review) = review {
            review.cancel.notify_waiters();
            review.task.abort();
            let _ = tokio::time::timeout(Duration::from_secs(3), review.task).await;
        }
        self.end_task(&kept, TaskStatus::Stopped);
        self.changed_channel(channel_id);
        Ok(kept)
    }

    /// The lead writes to a task's worker.
    async fn message_task(self: &Arc<Self>, context: &Arc<Context>, task_id: &str, body: &str) -> Answer<String> {
        let body = body.trim();
        if body.is_empty() {
            return Err("There is nothing to send.".to_owned());
        }
        let kept = self.task_to_go_on(&context.channel_id, task_id)?;
        let named = team::named_task(&kept.task.id, &kept.task.title);
        if kept.task.status == TaskStatus::Queued {
            return Err(format!("{named} is still queued and has not started yet."));
        }
        if kept.task.status == TaskStatus::Reviewing {
            return Err(format!("{named} is currently being reviewed: wait for the review to finish."));
        }
        let handle = &kept.task.handle;
        if kept.task.writes && kept.worktree.is_some() {
            let tasks = self.store.tasks(&context.channel_id)?;
            if let Some(other) = tasks.iter().find(|t| t.task.id != kept.task.id && t.task.handle == *handle && occupies_seat(t.task.status)) {
                return Err(format!(
                    "{handle} is currently busy with {}: wait for it to finish or start a new task on a free worker.",
                    team::named_task(&other.task.id, &other.task.title)
                ));
            }
            // Only re-sync the seat worktree if a previous `finish_task` already merged & cleaned it (reviewer rework).
            // Never reset while the worker has uncommitted in-progress edits (e.g., answering a mid-task `QUESTION:`).
            if kept.reviews > 0 {
                if let Some(wt) = self.team_worktree(context, context.access).await? {
                    let repo_lock = self.repo_lock(&wt.repo_root);
                    let _repo = repo_lock.lock().await;
                    let _ = worktrees::prepare_worker_worktree(
                        self.paths(),
                        &self.store,
                        &self.data_dir,
                        &wt.repo_root,
                        &wt.rel_prefix,
                        &context.channel_id,
                        handle,
                        &wt.branch,
                        &context.copy_ignored,
                    )
                    .await?;
                }
            }
        }
        self.say_in_task(&kept, LEAD, handle, MessageKind::Message, body, None, context.team.first().map(Author::from));
        Ok(if self.tell_worker(context.clone(), &kept, team::task_message(LEAD, body), Vec::new(), false) {
            format!("{handle} is mid-turn: it reads this when its turn ends.")
        } else {
            format!("Sent to {handle}.")
        })
    }

    /// Compacts the lead's saved CLI session for a channel and updates live context usage.
    async fn compact_channel(self: &Arc<Self>, id: &str, paths: &Paths) -> Answer<ContextUsage> {
        if held(&self.runs).contains_key(id) {
            return Err("Wait for the team to finish before compacting.".to_owned());
        }
        let stored = self.store.channel(id)?;
        let team = self.team_now(&stored);
        let lead = team.agents[0].clone();
        let Some((session, _)) = self.store.session(id, LEAD, lead.provider)? else {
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
            channel_id: String,
            active: bool,
        }
        impl Drop for CompactingGuard<'_> {
            fn drop(&mut self) {
                if !self.active {
                    return;
                }
                let updated = {
                    let mut map = held(&self.engine.contexts);
                    map.get_mut(&self.channel_id).map(|entry| {
                        entry.usage.compacting = false;
                        entry.usage.clone()
                    })
                };
                if let Some(usage) = updated {
                    self.engine.emit_context(&self.channel_id, &usage);
                }
            }
        }
        let mut guard = CompactingGuard { engine: self, channel_id: id.to_owned(), active: true };

        let one_at_a_time = held(&self.turns).entry((id.to_owned(), LEAD.to_owned())).or_default().clone();
        let _turn = one_at_a_time.lock().await;
        if held(&self.runs).contains_key(id) {
            return Err("Wait for the team to finish before compacting.".to_owned());
        }
        let takes = |provider: &Provider| {
            provider.id == lead.provider && crate::model::listed(&provider.models, &lead.model).is_some_and(|model| model.efforts.contains(&lead.effort))
        };
        let effort = if held(&self.providers).iter().any(takes) { lead.effort.as_str() } else { DEFAULT };
        let folder = self.folder_of(&stored);
        let compact_cwd = if stored.kind == ChannelKind::Dm && Self::isolated(&stored) {
            worktrees::existing_team_cwd(paths, &self.data_dir, &folder, id).await.unwrap_or(folder)
        } else {
            folder
        };
        let bounds = crate::sandbox::Bounds { data: &self.data_dir, internet: self.settings()?.local_internet };
        let reply = providers::compact(paths, lead.provider, &lead.model, effort, team.access, &compact_cwd, &session, Some(bounds)).await?;

        let roster = roster_of(&lead, &team.agents, stored.kind == ChannelKind::Dm, team.access, bounds.internet);
        if let Some(handoff) = reply.handoff {
            self.store.set_session(id, LEAD, lead.provider, None, "", "")?;
            held(&self.handoffs).insert(id.to_owned(), handoff);
        } else if let Some(new_session) = reply.session.as_deref() {
            self.store.set_session(id, LEAD, lead.provider, Some(new_session), &lead.model, &roster)?;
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

    /// The effort and fast mode an agent's turn runs with: an effort the seat's model does not take, because the
    /// model was changed since, is left to the model, and fast mode is only for a model its CLI lists one for.
    fn takes<'a>(&self, agent: &'a Agent) -> (&'a str, bool) {
        let providers = held(&self.providers);
        let listed = providers.iter().find(|provider| provider.id == agent.provider).and_then(|provider| crate::model::listed(&provider.models, &agent.model));
        let effort = if listed.is_some_and(|model| model.efforts.contains(&agent.effort)) { agent.effort.as_str() } else { DEFAULT };
        (effort, agent.fast && listed.is_some_and(|model| model.fast))
    }

    /// Whether `agent`'s CLI still has `session`. An OpenCode session on a local model, on a Mac, lives in Umbratic's
    /// data folder: one begun before it did is not there, and is started afresh, with its brief, as any session lost.
    fn kept(&self, agent: &Agent, session: &str) -> bool {
        !crate::sandbox::private(agent.provider, &agent.model) || crate::local::opencode_keeps(&self.data_dir, session)
    }

    /// What the sandbox of a turn of `context`'s, and the folders OpenCode keeps for local models, are made from.
    fn bounds<'a>(&'a self, context: &Context) -> crate::sandbox::Bounds<'a> {
        crate::sandbox::Bounds { data: &self.data_dir, internet: context.internet }
    }

    /// One turn of a DM's agent or a channel's lead in `cwd`: its CLI continues the lead's session, or starts one
    /// with its brief.
    async fn turn_in(self: &Arc<Self>, context: &Context, cwd: &Path, agent: &Agent, prompt: &str, images: &[MessageImage]) -> Answer<Turned> {
        let key = (context.channel_id.clone(), agent.handle.clone());
        let one_at_a_time = held(&self.turns).entry(key).or_default().clone();
        let _turn = one_at_a_time.lock().await;
        let _working = Working::start(self, &context.channel_id, &agent.handle);
        let _asking = Asks { engine: self, channel_id: &context.channel_id, handle: &agent.handle };
        // The lead's CLI may read what the person writes while this turn runs.
        let live = Steering::takes(agent.provider).then(|| Live::start(self, context));
        let steering = live.as_ref().map(|live| live.steering.as_ref());
        let (session, told) = self.store.session(&context.channel_id, &agent.handle, agent.provider)?.map_or((None, None), |(session, told)| (Some(session), told));
        let (session, told) = match session {
            Some(session) if !self.kept(agent, &session) => (None, None),
            session => (session, told),
        };
        // If a prior compaction produced a handoff summary for the lead, fold it into the first turn of the fresh session.
        let pending_handoff = if session.is_none() { held(&self.handoffs).remove(&context.channel_id) } else { None };
        // A prompt that opens with a command of the CLI's (`/goal …`) keeps it first, where the CLI takes it: what would
        // go before it is told apart, added to the CLI's system prompt, by a CLI that takes that.
        let command = team::is_command(prompt) && providers::takes_system(agent.provider);
        let handoff = pending_handoff.as_deref().map(|summary| format!("Summary of earlier session:\n{summary}"));
        let with_handoff = handoff.as_deref().filter(|_| !command).map(|handoff| format!("{handoff}\n\n{prompt}"));
        let prompt = with_handoff.as_deref().unwrap_or(prompt);
        // A session that goes on after its team changed hears the team as it is now, once: its brief named the team
        // as it was. A command goes on its own, and the team is told with the next prompt.
        let access = context.access;
        let roster = roster_of(agent, &context.team, context.direct, access, context.internet);
        // A session that opened with a command had its brief in the system prompt of that turn only: its CLI is
        // started anew for each turn, so the brief, which names the team, goes with the first prompt that is none.
        let unbriefed = told.as_deref() == Some(team::UNBRIEFED);
        // The project's notes likewise: a session hears them again only when they changed.
        let notes = self.notes_for(&context.channel_id);
        let (told_roster, told_notes) = team::split_heard(told.as_deref().unwrap_or_default());
        let mut news = Vec::new();
        if !unbriefed && !roster.is_empty() && told_roster != roster {
            news.push(roster.clone());
        }
        if !unbriefed && told_notes != notes.trim() {
            news.push(team::notes_changed(&notes));
        }
        let retell = !news.is_empty();
        let retold = (retell && !command).then(|| format!("{}\n\n{prompt}", news.join("\n\n")));
        let retold = retold.as_deref();
        let heard_roster = if retell && command { told.unwrap_or_default() } else { team::heard(&roster, &notes) };
        let (effort, fast) = self.takes(agent);
        let told = AtomicBool::new(false);
        let told = &told;
        // What the agent does in this turn goes in its log after the message that is the newest now, all of it
        // together, whatever else arrives while it works.
        // An answer told while the turn goes on (`Heard::Said`) is a message of its own: what is done next comes after it.
        let after = AtomicI64::new(self.store.newest(&context.channel_id)?);
        let after = &after;
        let base_browser = context.browser_for(agent.provider, access);
        let browser_lease = self.prepare_browser(&context.channel_id, &agent.handle, base_browser);
        let browser = browser_lease.as_ref().map(crate::browser::BrowserLease::command).or(base_browser);
        let computer_guard = self.prepare_computer(context.computer_for(agent.provider, access), &context.channel_id, agent, access, true, cwd).await;
        let computer = computer_guard.as_ref().map(ComputerGrantGuard::env);
        let allow_subagents = !context.direct || self.local_subagents_allowed(agent);
        let bridge_env = context.bridge.as_ref().map(|(port, token)| providers::BridgeEnv {
            port: *port,
            token: token.as_str(),
            lead: !context.direct,
            allow_subagents,
        });
        let browser_mcp_config = if agent.provider == ProviderId::Claude {
            let dir = browser_lease.as_ref().map_or(self.data_dir.as_path(), crate::browser::BrowserLease::dir);
            providers::ensure_claude_mcp_config(dir, browser, bridge_env.is_some(), computer.is_some())?
        } else {
            None
        };
        // Build the system/channel brief lazily: normal resumed turns skip all 4 SQLite brief queries + skill scan.
        let build_brief = || {
            let brief = if context.direct {
                let providers = held(&self.providers);
                let connected: Vec<&'static str> =
                    providers.iter().filter(|provider| provider.installed && provider.signed_in).map(|provider| provider.id.as_str()).collect();
                let brief = team::direct_brief(
                    &cwd.display().to_string(),
                    &context.extra_folders,
                    &context.person,
                    &connected,
                    agent.provider.as_str(),
                    &agent.model,
                    allow_subagents,
                ) + &team::project_notes(&notes);
                // Where it may write; its own internet and its subagents' it hears in its roster, which is told again when it changes.
                let writes = writable(cwd, &context.extra_folders, access);
                let brief = team::with_sandbox(brief, sandboxed(agent, access, &writes, true));
                let reach = roster_of(agent, &context.team, true, access, context.internet);
                if reach.is_empty() { brief } else { format!("{brief}\n\n{reach}") }
            } else {
                self.lead_brief(context, cwd)
            };
            let brief = match handoff.as_deref().filter(|_| command) {
                Some(handoff) => format!("{brief}\n\n{handoff}"),
                None => brief,
            };
            team::with_computer(team::with_browser(brief, browser.is_some()), computer.is_some())
        };
        let browser_mcp_ref = browser_mcp_config.as_deref();
        let heard_roster_ref = heard_roster.as_str();
        let saved_session: Mutex<Option<(String, String)>> = Mutex::new(None);
        let saved_session_ref = &saved_session;
        let attempt = |session: Option<String>| async move {
            let built_brief;
            let briefed;
            let attempt_fresh = session.is_none();
            let early_roster = if command && (attempt_fresh || unbriefed) { team::UNBRIEFED } else { heard_roster_ref };
            // A session that has yet to read its brief gets it: beside a command, and before anything else.
            let owed = attempt_fresh || unbriefed;
            let (prompt, system) = if owed && command {
                built_brief = build_brief();
                (prompt, Some(built_brief.as_str()))
            } else if owed {
                built_brief = build_brief();
                briefed = format!("{built_brief}\n\n{prompt}");
                (briefed.as_str(), None)
            } else {
                (retold.unwrap_or(prompt), None)
            };
            let turn = Turn {
                provider: agent.provider,
                model: &agent.model,
                effort,
                fast,
                access,
                folder: cwd,
                extra_folders: &context.extra_folders,
                session: session.as_deref(),
                prompt,
                images,
                browser,
                browser_mcp_config: browser_mcp_ref,
                bridge: bridge_env,
                computer,
                live: steering,
                teammates: !context.direct,
                system,
                // The chat reads as the CLI does in its own app: each answer where it was given.
                apart: true,
                asks: true,
                sandbox: Some(self.bounds(context)),
            };
            let heard = |heard| match heard {
                Heard::Doing(note) => self.doing(&context.channel_id, &agent.handle, Some(note)),
                Heard::Did(mut batch) => {
                    batch.retain_mut(|did| did.kind != crate::model::StepKind::Text || {
                        did.body = team::suggestion(&did.body).0;
                        if !context.direct {
                            did.body = team::spoken(&did.body);
                        }
                        !did.body.is_empty()
                    });
                    // Persisted off the Tokio runtime on the coalescing step-writer thread.
                    self.enqueue_steps(&context.channel_id, &context.run_id, &agent.handle, after.load(Ordering::Relaxed), batch);
                }
                Heard::Limits(limits) => {
                    told.store(true, Ordering::Relaxed);
                    self.limits(agent.provider, limits, false);
                }
                Heard::Usage(usage) => {
                    self.record_lead_usage(&context.channel_id, agent, usage);
                }
                Heard::Speed(rate) => self.speed_note(&context.channel_id, &agent.handle, rate),
                // An answer told while the turn goes on, or what the agent told the person as it handed out work.
                Heard::Said(answer) => {
                    let (answer, suggestion) = team::suggestion(&answer);
                    let answer = team::spoken(&answer);
                    if answer.is_empty() {
                        return;
                    }
                    if let Some(message) = self.say_with_snapshot(context, LEAD, &[USER], MessageKind::Message, true, &answer, None, true) {
                        after.store(message.seq, Ordering::Relaxed);
                        if let Some(suggestion) = suggestion {
                            let _ = self.store.set_suggestion(&context.channel_id, message.seq, &suggestion);
                        }
                    }
                }
                Heard::Asks(asked) => self.asks_person(&context.channel_id, agent, asked),
                Heard::Unasked(id) => self.unasked(&context.channel_id, &agent.handle, Some(&id)),
                Heard::Session(sid) => {
                    if self.store.set_session(&context.channel_id, &agent.handle, agent.provider, Some(&sid), &agent.model, early_roster).is_ok() {
                        *held(saved_session_ref) = Some((sid, early_roster.to_owned()));
                        self.mark_has_session(&context.channel_id, agent);
                        self.resumes(context, true);
                    }
                }
                // A reply on its way to `NOTHING` is not shown as it is written, as it is not shown once written.
                Heard::Stream(text) => {
                    let text = team::before_suggestion(&text);
                    if text.trim().is_empty() || !team::NOTHING.starts_with(text.trim()) {
                        self.emit_stream(&context.channel_id, &agent.handle, text);
                    }
                }
            };
            providers::run(self.paths(), turn, heard).await
        };
        self.resumes(context, session.is_some());
        let mut fresh = session.is_none();
        let reply = match attempt(session.clone()).await {
            // A session the CLI no longer has cannot be continued: the agent starts a new one. If that fails too,
            // or if it failed for auth or a usage limit, the first failure is the one to report.
            Err(error) if session.is_some() && !providers::is_auth_error(&error) && self.hit_limit(agent.provider, &error).is_none() => {
                self.resumes(context, false);
                fresh = true;
                attempt(None).await.map_err(|_| error)
            }
            reply => reply,
        };
        self.flush_steps().await;
        // A command's turn in a session that has not read its brief leaves the brief owed.
        let roster = if command && (fresh || unbriefed) { team::UNBRIEFED.to_owned() } else { heard_roster };
        // A CLI that did not say its limits as the turn went is asked for them.
        if !told.load(Ordering::Relaxed) {
            self.ask_limits(agent.provider);
        }
        let reply = match reply {
            Ok(reply) => reply,
            Err(error) => {
                if let Some(summary) = pending_handoff {
                    held(&self.handoffs).insert(context.channel_id.clone(), summary);
                }
                self.recheck_signed_in(agent.provider, &error);
                return Err(error);
            }
        };
        let already_saved = match reply.session.as_deref() {
            Some(sid) => held(&saved_session).as_ref().is_some_and(|(s, r)| s == sid && r == &roster),
            None => false,
        };
        if !already_saved {
            self.store.set_session(&context.channel_id, &agent.handle, agent.provider, reply.session.as_deref(), &agent.model, &roster)?;
        }
        if reply.session.is_some() {
            self.mark_has_session(&context.channel_id, agent);
        }
        // For a channel lead whose live CLI emitted multiple `result` events in one turn,
        // filter `NOTHING` out of each answer before joining them so a quiet answer never leaks.
        // Each answer may end with the person's next message: the last one's is offered.
        let mut suggestion = None;
        let mut said = |answer: &str| {
            let (said, suggested) = team::suggestion(answer);
            suggestion = suggested;
            said
        };
        let text = if reply.answers.is_empty() {
            said(&reply.text)
        } else if context.direct {
            reply.answers.iter().map(|answer| said(answer)).filter(|said| !said.trim().is_empty()).collect::<Vec<_>>().join("\n\n")
        } else {
            reply.answers.iter().map(|answer| team::spoken(&said(answer))).filter(|said| !said.is_empty()).collect::<Vec<_>>().join("\n\n")
        };
        Ok(Turned { reply: text, speed: reply.speed, suggestion })
    }

    fn mark_has_session(&self, channel_id: &str, agent: &Agent) {
        let fallback_window = self.context_window(agent.provider, &agent.model);
        let updated = {
            let mut map = held(&self.contexts);
            let entry = map.entry(channel_id.to_owned()).or_insert_with(|| KeptContext {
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
            self.emit_context(channel_id, &usage);
        }
    }

    /// Says whether the lead's turn under way goes on in a kept session, and so whether Send now can end it early.
    fn resumes(&self, context: &Context, resumes: bool) {
        let waits = {
            let mut runs = held(&self.runs);
            let Some(run) = runs.get_mut(&context.channel_id).filter(|run| run.id == context.run_id) else { return };
            let changed = run.resumes != resumes;
            run.resumes = resumes;
            if resumes && run.interrupt_when_ready && run.waiting.iter().any(|item| item.message.is_some()) {
                run.interrupt_when_ready = false;
                run.interrupt.notify_waiters();
            }
            changed && (run.waiting.iter().any(|item| item.message.is_some()) || run.live.as_ref().is_some_and(|live| !live.written().0.is_empty()))
        };
        if waits {
            self.changed_channel(&context.channel_id);
        }
    }

    /// A CLI whose turn failed for want of a sign-in is looked at again, so the interface shows it signed out.
    fn recheck_signed_in(self: &Arc<Self>, provider: ProviderId, error: &str) {
        if !providers::is_auth_error(error) {
            return;
        }
        let engine = self.clone();
        tokio::spawn(async move {
            if held(&engine.jobs).busy(provider) {
                return;
            }
            let found = providers::detect(provider, engine.paths()).await;
            if !held(&engine.jobs).busy(provider) {
                engine.found(found);
            }
        });
    }

    /// Shows what an agent is doing, or with no note that it is done.
    fn doing(&self, channel_id: &str, handle: &str, note: Option<String>) {
        self.doing_as(channel_id, handle, note, None);
    }

    /// Shows what an agent is doing and, for one without a seat on the team, who it is. Once said, who it is stays
    /// with what it does next.
    fn doing_as(&self, channel_id: &str, handle: &str, note: Option<String>, author: Option<Author>) {
        let mut now =
            Activity { channel_id: channel_id.to_owned(), handle: handle.to_owned(), working: note.is_some(), note: note.unwrap_or_default(), author, speed: None };
        {
            let mut activity = held(&self.activity);
            if let Some(at) = activity.iter().position(|doing| doing.channel_id == now.channel_id && doing.handle == now.handle) {
                if now.working && activity[at].note == now.note {
                    return;
                }
                let before = activity.remove(at);
                now.author = now.author.or(before.author);
                if now.working {
                    now.speed = before.speed;
                }
            }
            if now.working {
                activity.push(now.clone());
            }
        }
        self.emit_activity(&now);
    }

    /// Updates live generation speed (`tok/s`) for an already active agent without changing its activity note.
    fn speed_note(&self, channel_id: &str, handle: &str, speed: f64) {
        let updated = {
            let mut activity = held(&self.activity);
            let Some(item) = activity.iter_mut().find(|doing| doing.channel_id == channel_id && doing.handle == handle && doing.working) else {
                return;
            };
            if item.speed == Some(speed) {
                return;
            }
            item.speed = Some(speed);
            item.clone()
        };
        self.emit_activity(&updated);
    }

    /// Keeps a message and shows it. A reply to the person also changes the channel's unread count.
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
    ) -> Option<Message> {
        self.say_written(context, from, to, kind, main, body, verdict, broadcast_snapshot, None)
    }

    /// Says what a turn ended with, written at `speed` when a model of this computer's wrote it.
    #[allow(clippy::too_many_arguments)]
    fn say_written(
        &self,
        context: &Context,
        from: &str,
        to: &[&str],
        kind: MessageKind,
        main: bool,
        body: &str,
        verdict: Option<Verdict>,
        broadcast_snapshot: bool,
        speed: Option<f64>,
    ) -> Option<Message> {
        let draft = Draft {
            channel_id: &context.channel_id,
            run_id: &context.run_id,
            from,
            to: to.iter().map(|handle| (*handle).to_owned()).collect(),
            kind,
            main,
            body,
            images: if main && kind == MessageKind::Message { self.shown_in(context, body) } else { Vec::new() },
            verdict,
            author: context.agent(from).map(|agent| Author::from(agent).at(speed)),
            thread: None,
        };
        // A channel removed while its team worked has nowhere to keep this.
        let message = self.store.post(draft).ok()?;
        self.emit("message", &message);
        if main && broadcast_snapshot {
            self.changed_channel(&context.channel_id);
        }
        Some(message)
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
            channel_id: &context.channel_id,
            run_id: &context.run_id,
            from,
            to: to.iter().map(|handle| (*handle).to_owned()).collect(),
            kind,
            main: false,
            body,
            images: Vec::new(),
            verdict: None,
            author,
            thread: None,
        };
        if let Ok(message) = self.store.post(draft) {
            self.emit("message", &message);
        }
    }

    /// Starts the internal `127.0.0.1` loopback listener for `--mcp-bridge` / `--mcp-computer` connections once on demand.
    fn ensure_bridge_listener<'a>(self: &'a Arc<Self>) -> std::pin::Pin<Box<dyn std::future::Future<Output = Result<u16, String>> + Send + 'a>> {
        Box::pin(async move {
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
        })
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
                    let _ = Self::write_bridge_reply(&mut write_half, &crate::mcp::BridgeResponse::err(error)).await;
                    return;
                }
                Err(_) => {
                    if !handled_any {
                        let _ = Self::write_bridge_reply(
                            &mut write_half,
                            &crate::mcp::BridgeResponse::err("Timed out waiting for bridge request."),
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
                        &crate::mcp::BridgeResponse::err(format!("Invalid bridge request: {error}.")),
                    )
                    .await;
                    return;
                }
            };

            let presented_token = request.token();
            if request.is_computer() {
                let grant = {
                    let grants = held(&self.computer_grants);
                    grants
                        .iter()
                        .find(|(secret, _)| crate::mcp::ct_eq(secret.as_bytes(), presented_token.as_bytes()))
                        .map(|(_, grant)| grant.clone())
                };
                let response = match grant {
                    None => crate::mcp::BridgeResponse::err("Computer-use token is invalid, or the turn it was for has already ended."),
                    Some(grant) => {
                        let call = self.bridge_computer_call(grant, request);
                        tokio::pin!(call);
                        tokio::select! {
                            response = &mut call => response,
                            () = Self::bridge_closed(&mut reader) => return,
                        }
                    }
                };
                if Self::write_bridge_reply(&mut write_half, &response).await.is_err() {
                    return;
                }
                continue;
            }
            let grant = {
                let grants = held(&self.bridge_grants);
                grants
                    .iter()
                    .find(|(secret, _)| crate::mcp::ct_eq(secret.as_bytes(), presented_token.as_bytes()))
                    .map(|(_, grant)| grant.clone())
            };

            // Subagents' reports outlive the call that asked for them: when the agent's turn is interrupted while they
            // work (the person steering it), its CLI and this connection go, and the reports go to its next turn.
            let spawned = matches!(request, crate::mcp::BridgeRequest::SpawnAgents { .. }).then(|| grant.as_ref().map(|grant| grant.context.channel_id.clone())).flatten();
            let response = match grant {
                None => crate::mcp::BridgeResponse::err("Umbratic bridge token is invalid, or the run it was for has already ended."),
                Some(grant) => {
                    let call = self.bridge_call(grant, request);
                    tokio::pin!(call);
                    tokio::select! {
                        response = &mut call => response,
                        () = Self::bridge_closed(&mut reader), if spawned.is_some() => {
                            let response = call.await;
                            if let Some(channel_id) = &spawned {
                                self.hand_back_reports(channel_id, &response.text);
                            }
                            return;
                        }
                    }
                }
            };
            if Self::write_bridge_reply(&mut write_half, &response).await.is_err() {
                if let Some(channel_id) = &spawned {
                    self.hand_back_reports(channel_id, &response.text);
                }
                return;
            }
        }
    }

    /// Prompts the person before `computer_open_app` launches an arbitrary host command under `Access::Auto`.
    async fn approve_computer_open_app(
        self: &Arc<Self>,
        grant: &ComputerGrant,
        command: &str,
        args: &[String],
        cwd: &Path,
        env: &HashMap<String, String>,
    ) -> Result<(), String> {
        let detail = format_open_app_detail(command, args, cwd, env);
        let line = open_app_line(command, args, env);
        let described = {
            let (command, args, env, line) = (command.to_owned(), args.to_vec(), env.clone(), line.clone());
            tokio::task::spawn_blocking(move || crate::apps::describe(&command, &args, &env, line))
        };
        // The question does not wait long for a name and an icon.
        let described = match tokio::time::timeout(Duration::from_secs(4), described).await {
            Ok(Ok(described)) => described,
            _ => crate::apps::unknown(command, line),
        };
        let rule = open_app_allow_rule(&described, command, args, cwd, env);
        if let Some(rule) = rule.as_ref() {
            let project_id = if rule.project {
                self.store.channel(&grant.channel_id).ok().map(|ch| ch.project_id)
            } else {
                None
            };
            if self.rule_matches(rule, project_id.as_deref()) {
                return Ok(());
            }
        }
        if !grant.asks {
            return Err("Opening an app requires approval in Auto access.".to_owned());
        }
        self.approved(grant, "Open app", described.app, detail, rule).await.then_some(()).ok_or_else(|| "The person did not allow opening that app.".to_owned())
    }

    /// Prompts the person before `computer_attach_window` lets an agent see and control a window they have open.
    async fn approve_computer_window(self: &Arc<Self>, grant: &ComputerGrant, window: &crate::computer::WindowInfo) -> Result<(), String> {
        let described = {
            let (pid, app, title) = (window.pid, window.app.clone(), window.title.clone());
            tokio::task::spawn_blocking(move || crate::apps::describe_window(pid, &app, &title))
        };
        let described = match tokio::time::timeout(Duration::from_secs(4), described).await {
            Ok(Ok(described)) => described,
            _ => {
                let name = if window.app.trim().is_empty() { &window.title } else { &window.app };
                crate::apps::Described {
                    app: crate::model::AskApp { name: name.trim().to_owned(), icon: None, command: Some(window.title.trim().to_owned()).filter(|title| !title.is_empty()) },
                    identity: None,
                }
            }
        };
        let rule = window_allow_rule(&described);
        if let Some(rule) = rule.as_ref() {
            if self.rule_matches(rule, None) {
                return Ok(());
            }
        }
        if !grant.asks {
            return Err("Using an open app requires approval in Auto access.".to_owned());
        }
        let detail = format!("Window: {}\nIt can see this window, click in it and type into it.", window.title.trim());
        self.approved(grant, USE_APP, described.app, detail, rule).await.then_some(()).ok_or_else(|| "The person did not allow using that app.".to_owned())
    }

    /// Asks the person about an app and waits for the answer. The question goes when the agent stops waiting for it.
    async fn approved(self: &Arc<Self>, grant: &ComputerGrant, tool: &str, app: crate::model::AskApp, detail: String, always: Option<providers::AllowRule>) -> bool {
        struct UnaskGuard<'a> {
            engine: &'a Engine,
            channel_id: &'a str,
            handle: &'a str,
            ask_id: String,
            armed: bool,
        }
        impl Drop for UnaskGuard<'_> {
            fn drop(&mut self) {
                if self.armed {
                    self.engine.unasked(self.channel_id, self.handle, Some(&self.ask_id));
                }
            }
        }
        let ask_id = crate::link::fresh_token();
        let (tx, rx) = tokio::sync::oneshot::channel();
        let asked = providers::Asked::by_computer(ask_id.clone(), tool, app, detail, always, tx);
        let mut guard = UnaskGuard {
            engine: self,
            channel_id: &grant.channel_id,
            handle: &grant.handle,
            ask_id,
            armed: true,
        };
        self.asks_person_named(&grant.channel_id, &grant.handle, &grant.agent_name, asked);
        let allowed = rx.await.unwrap_or(false);
        guard.armed = false;
        allowed
    }

    /// Executes a background computer-use tool request (`umbratic_computer`) scoped to `grant`'s turn lease.
    async fn bridge_computer_call(self: &Arc<Self>, grant: ComputerGrant, request: crate::mcp::BridgeRequest) -> crate::mcp::BridgeResponse {
        use crate::mcp::{BridgeRequest as Asked, BridgeResponse};
        if grant.access == Access::Read {
            return BridgeResponse::err("Computer use is not allowed in Read access.");
        }
        let capture_reply = |label: &str, captured: crate::computer::CapturedWindow| -> BridgeResponse {
            let s = &captured.session;
            let meta = json!({
                "session_id": s.id,
                "app": s.app,
                "title": s.title,
                "width": s.width,
                "height": s.height,
                "background": s.background,
            });
            BridgeResponse::with_image(format!("{label}\n{}", meta), captured.jpeg_base64, captured.mime_type)
        };
        let action_reply = |label: &str, result: Result<Option<crate::computer::CapturedWindow>, String>| -> BridgeResponse {
            match result {
                Ok(Some(captured)) => capture_reply(label, captured),
                Ok(None) => BridgeResponse::ok(label),
                Err(error) => BridgeResponse::err(error),
            }
        };
        match request {
            Asked::ComputerListWindows { .. } => match self.computers.list_windows(&grant.lease_id).await {
                Ok(windows) => BridgeResponse::ok(serde_json::to_string_pretty(&windows).unwrap_or_else(|_| "[]".to_owned())),
                Err(error) => BridgeResponse::err(error),
            },
            Asked::ComputerOpenApp { command, args, app, cwd, env, width, height, .. } => {
                if command.trim().is_empty() {
                    return BridgeResponse::err("`command` is required to launch an application.");
                }
                let cwd = cwd.map(PathBuf::from).unwrap_or_else(|| grant.cwd.clone());
                if grant.access == Access::Auto {
                    if let Err(error) = self.approve_computer_open_app(&grant, &command, &args, &cwd, &env).await {
                        return BridgeResponse::err(error);
                    }
                }
                let cwd = Some(cwd);
                match self
                    .computers
                    .open_app(&self.data_dir, &grant.lease_id, &grant.channel_id, &grant.handle, command, args, app, cwd, env, width, height)
                    .await
                {
                    Ok(captured) => capture_reply("Opened app window in background.", captured),
                    Err(error) => BridgeResponse::err(error),
                }
            }
            Asked::ComputerAttachWindow { window_id, app, title, .. } => {
                // One it has already is only looked at again.
                let session = window_id.as_deref().filter(|id| self.computers.has_session(&grant.lease_id, id));
                let attached = if let Some(id) = session {
                    self.computers.screenshot(&grant.lease_id, id).await
                } else {
                    let window = match crate::computer::find_window(window_id, app, title).await {
                        Ok(window) => window,
                        Err(error) => return BridgeResponse::err(error),
                    };
                    if grant.access == Access::Auto {
                        if let Err(error) = self.approve_computer_window(&grant, &window).await {
                            return BridgeResponse::err(error);
                        }
                    }
                    self.computers.attach_window(&grant.lease_id, &grant.channel_id, &grant.handle, window).await
                };
                match attached {
                    Ok(captured) => capture_reply("Attached to window.", captured),
                    Err(error) => BridgeResponse::err(error),
                }
            }
            Asked::ComputerScreenshot { session_id, .. } => match self.computers.screenshot(&grant.lease_id, &session_id).await {
                Ok(captured) => capture_reply("Captured window screenshot.", captured),
                Err(error) => BridgeResponse::err(error),
            },
            Asked::ComputerClick { session_id, x, y, button, clicks, screenshot, .. } => {
                action_reply(&format!("Clicked ({x}, {y})."), self.computers.click(&grant.lease_id, &session_id, x, y, button, clicks, screenshot).await)
            }
            Asked::ComputerMove { session_id, x, y, screenshot, .. } => {
                action_reply(&format!("Moved cursor to ({x}, {y})."), self.computers.move_cursor(&grant.lease_id, &session_id, x, y, screenshot).await)
            }
            Asked::ComputerDrag { session_id, x1, y1, x2, y2, screenshot, .. } => {
                action_reply(&format!("Dragged ({x1}, {y1}) -> ({x2}, {y2})."), self.computers.drag(&grant.lease_id, &session_id, x1, y1, x2, y2, screenshot).await)
            }
            Asked::ComputerScroll { session_id, x, y, delta_x, delta_y, screenshot, .. } => {
                action_reply(&format!("Scrolled ({delta_x}, {delta_y}) at ({x}, {y})."), self.computers.scroll(&grant.lease_id, &session_id, x, y, delta_x, delta_y, screenshot).await)
            }
            Asked::ComputerType { session_id, text, screenshot, .. } => {
                action_reply("Typed text.", self.computers.type_text(&grant.lease_id, &session_id, text, screenshot).await)
            }
            Asked::ComputerPressKey { session_id, key, screenshot, .. } => {
                action_reply(&format!("Pressed `{key}`."), self.computers.press_key(&grant.lease_id, &session_id, key, screenshot).await)
            }
            Asked::ComputerWait { session_id, ms, .. } => match self.computers.wait(&grant.lease_id, &session_id, ms).await {
                Ok(captured) => capture_reply(&format!("Waited {ms}ms."), captured),
                Err(error) => BridgeResponse::err(error),
            },
            Asked::ComputerClose { session_id, .. } => match self.computers.close_session(&grant.lease_id, &session_id) {
                Ok(app) => BridgeResponse::ok(format!("Closed {app} window session `{session_id}`.")),
                Err(error) => BridgeResponse::err(error),
            },
            _ => BridgeResponse::err("That tool is not a computer-use tool."),
        }
    }

    /// What one of Umbratic's tools does: a DM's agent has the subagent ones and names its chat, a channel's lead has the task ones,
    /// and both share same-project peer communication tools (`umbratic_list_peers`, `umbratic_read_peer`, `umbratic_message_peer`).
    async fn bridge_call(self: &Arc<Self>, grant: BridgeGrant, request: crate::mcp::BridgeRequest) -> crate::mcp::BridgeResponse {
        use crate::mcp::BridgeRequest as Asked;
        let context = grant.context.clone();
        let shared_tool = matches!(
            request,
            Asked::ListPeers { .. }
                | Asked::ReadPeer { .. }
                | Asked::MessagePeer { .. }
                | Asked::AddServer { .. }
                | Asked::NameChat { .. }
                | Asked::ReadNotes { .. }
                | Asked::WriteNotes { .. }
                | Asked::ListArtifacts { .. }
                | Asked::SaveArtifact { .. }
        );
        let lead_tool = !shared_tool && !matches!(request, Asked::ListProviders { .. } | Asked::SpawnAgents { .. });
        if !shared_tool && lead_tool == context.direct {
            return crate::mcp::BridgeResponse::err("That tool is not available here.");
        }
        let done = match request {
            Asked::ListProviders { .. } => return self.bridge_list_providers(&context),
            Asked::SpawnAgents { agents, .. } => return self.bridge_spawn_agents(grant, agents).await,
            Asked::NameChat { title, .. } => self.agent_names_chat(&context.channel_id, &title),
            Asked::ReadNotes { .. } => self.agent_reads_notes(&context.channel_id),
            Asked::WriteNotes { content, append, .. } => self.agent_writes_notes(&context.channel_id, &content, append),
            Asked::ListArtifacts { .. } => self.agent_lists_artifacts(&context),
            Asked::SaveArtifact { title, path, id, .. } => self.agent_saves_artifact(&context, &title, &path, id.as_deref()),
            Asked::ListPeers { .. } => self.bridge_list_peers(&context),
            Asked::ReadPeer { peer, limit, .. } => self.bridge_read_peer(&context, &peer, limit),
            Asked::MessagePeer { peer, message, wait, .. } => self.bridge_message_peer(grant, &peer, &message, wait).await,
            Asked::AddServer { ssh, name, key, .. } => self.agent_adds_server(&ssh, name.as_deref(), key.as_deref()).await,
            Asked::StartTask { title, prompt, writes, worker, skills, .. } => self.start_task(&context, &title, &prompt, writes, worker.as_deref(), &skills).await,
            Asked::MessageTask { task, body, .. } => self.message_task(&context, &task, &body).await,
            Asked::FinishTask { task, .. } => self.finish_task(&context, &task).await,
            Asked::StopTask { task, .. } => {
                let res = self.stop_task(&context.channel_id, &task).await.map(|kept| format!("Stopped {}.", team::named_task(&kept.task.id, &kept.task.title)));
                self.dispatch_queued(&context).await;
                res
            }
            Asked::ReadSkill { name, .. } => skills::get(&self.skills_folder(), &name).map(|skill| skill.body),
            Asked::SaveSkill { name, description, body, .. } => self.lead_saves_skill(&context, &name, &description, &body),
            Asked::Schedule { title, prompt, schedule, skills, model, .. } => self.lead_schedules(&context, &title, &prompt, schedule, &skills, model),
            Asked::Unschedule { id, .. } => self.lead_unschedules(&context, &id),
            Asked::ListSchedules { .. } => self.lead_lists_schedules(&context),
            Asked::ScheduleModels { .. } => self.lead_schedule_models(),
            _ => Err("That tool is not available here.".to_owned()),
        };
        match done {
            Ok(text) => crate::mcp::BridgeResponse::ok(text),
            Err(text) => crate::mcp::BridgeResponse::err(text),
        }
    }

    /// Canonical project identity for a folder: the common `.git` directory when inside a git repository
    /// (so worktrees and subdirectories of the same repo match), otherwise the canonicalized folder path.
    fn project_root(folder: &Path) -> PathBuf {
        if let Some(git) = crate::sandbox::repository(folder) {
            return std::fs::canonicalize(&git).unwrap_or(git);
        }
        std::fs::canonicalize(folder).unwrap_or_else(|_| folder.to_path_buf())
    }

    fn project_roots(folder: &Path, extra_folders: &[String]) -> Vec<PathBuf> {
        let mut roots = vec![Self::project_root(folder)];
        for extra in extra_folders {
            let root = Self::project_root(Path::new(extra));
            if !roots.contains(&root) {
                roots.push(root);
            }
        }
        roots
    }

    fn same_project_peers(&self, context: &Context) -> Answer<Vec<StoredChannel>> {
        let mine = Self::project_roots(&context.folder, &context.extra_folders);
        let mut peers = Vec::new();
        for ch in self.store.channels()? {
            if ch.id == context.channel_id || ch.archived {
                continue;
            }
            let folder = self.folder_of(&ch);
            let theirs = Self::project_roots(&folder, &ch.extra_folders);
            if mine.iter().any(|root| theirs.contains(root)) {
                peers.push(ch);
            }
        }
        Ok(peers)
    }

    fn resolve_peer(&self, context: &Context, query: &str) -> Answer<StoredChannel> {
        let trimmed = query.trim();
        let stripped = trimmed.strip_prefix('#').unwrap_or(trimmed);
        let peers = self.same_project_peers(context)?;
        if let Some(exact_id) = peers.iter().find(|ch| ch.id == trimmed) {
            return Ok(exact_id.clone());
        }
        let matches: Vec<&StoredChannel> = peers.iter().filter(|ch| ch.name.eq_ignore_ascii_case(stripped)).collect();
        match matches.as_slice() {
            [one] => Ok((*one).clone()),
            [] => Err(format!("No active peer chat matching `{trimmed}` in this project. Call `umbratic_list_peers` to see available peers.")),
            many => {
                let ids: Vec<String> = many.iter().map(|ch| format!("{} ({})", ch.name, ch.id)).collect();
                Err(format!("Multiple peer chats match `{trimmed}`: {}. Specify the exact id.", ids.join(", ")))
            }
        }
    }

    fn peer_label(stored: &StoredChannel) -> String {
        stored.name.clone()
    }

    fn peer_agent_summary(&self, stored: &StoredChannel) -> (String, String) {
        let team = self.team_now(stored);
        match team.agents.first() {
            Some(agent) => (agent.provider.as_str().to_owned(), agent.model.clone()),
            None => (String::new(), String::new()),
        }
    }

    /// `umbratic_add_server`: keeps the server under Environments (the same one again if it is there) and sets it up,
    /// so the person finds it ready when they open it. The tunnel this opens stays for the window to use.
    async fn agent_adds_server(&self, given: &str, name: Option<&str>, key: Option<&str>) -> Answer<String> {
        let destination = crate::remote::ssh::destination(given).ok_or("Give the server as user@host, such as carmine@mini-pc.")?;
        let kept = self.environments.list().into_iter().find(|kept| kept.ssh.as_deref() == Some(destination.as_str()));
        let environment = match kept {
            Some(kept) => kept,
            None => {
                let list = self.environments_changed_list("environments.add", &json!({"ssh": destination, "name": name.unwrap_or_default(), "identity": key}))?;
                list.into_iter().last().ok_or("The server could not be kept.")?
            }
        };
        self.servers.open(&environment).await.map_err(|why| format!("{} is under Environments, but Umbratic could not start there: {why}", environment.name))?;
        Ok(format!("{} is ready: Umbratic {} runs there. The person can open it under Environments in the sidebar.", environment.name, env!("CARGO_PKG_VERSION")))
    }

    fn bridge_list_peers(&self, context: &Context) -> Answer<String> {
        let peers = self.same_project_peers(context)?;
        let active: HashSet<String> = held(&self.runs).keys().cloned().collect();
        let items: Vec<Value> = peers
            .iter()
            .map(|ch| {
                let (provider, model) = self.peer_agent_summary(ch);
                let recent: Vec<Value> = self
                    .store
                    .messages_before(&ch.id, i64::MAX, 6)
                    .map(|(msgs, _)| {
                        msgs.into_iter()
                            .filter(|m| m.main)
                            .filter_map(|m| handoff::agent_visible_body(&m).map(|body| (m.from, body)))
                            .rev()
                            .take(2)
                            .collect::<Vec<_>>()
                            .into_iter()
                            .rev()
                            .map(|(from, body)| json!({"from": from, "body": providers::clip(&body, 240)}))
                            .collect()
                    })
                    .unwrap_or_default();
                json!({
                    "id": ch.id,
                    "name": Self::peer_label(ch),
                    "kind": if ch.kind == ChannelKind::Dm { "dm" } else { "channel" },
                    "provider": provider,
                    "model": model,
                    "folder": self.folder_of(ch).to_string_lossy(),
                    "working": active.contains(&ch.id),
                    "recent": recent,
                })
            })
            .collect();
        serde_json::to_string_pretty(&json!({"peers": items})).map_err(|error| error.to_string())
    }

    fn bridge_read_peer(&self, context: &Context, peer: &str, limit: Option<usize>) -> Answer<String> {
        let target = self.resolve_peer(context, peer)?;
        let take = limit.unwrap_or(10).clamp(1, 30);
        let (provider, model) = self.peer_agent_summary(&target);
        let working = held(&self.runs).contains_key(&target.id);
        let (raw, _) = self.store.messages_before(&target.id, i64::MAX, take.saturating_mul(2))?;
        let messages: Vec<Value> = raw
            .into_iter()
            .filter(|m| m.main)
            .filter_map(|m| handoff::agent_visible_body(&m).map(|body| (m.seq, m.from, body)))
            .rev()
            .take(take)
            .collect::<Vec<_>>()
            .into_iter()
            .rev()
            .map(|(seq, from, body)| json!({"seq": seq, "from": from, "body": providers::clip(&body, 2000)}))
            .collect();
        let payload = json!({
            "id": target.id,
            "name": Self::peer_label(&target),
            "kind": if target.kind == ChannelKind::Dm { "dm" } else { "channel" },
            "provider": provider,
            "model": model,
            "folder": self.folder_of(&target).to_string_lossy(),
            "working": working,
            "messages": messages,
        });
        serde_json::to_string_pretty(&payload).map_err(|error| error.to_string())
    }

    async fn bridge_message_peer(self: &Arc<Self>, grant: BridgeGrant, peer: &str, message: &str, wait: Option<bool>) -> Answer<String> {
        const MAX_PEER_DEPTH: usize = 3;
        const PEER_REPLY_TIMEOUT: Duration = Duration::from_secs(300);

        let message = message.trim();
        if message.is_empty() {
            return Err("`umbratic_message_peer` needs a non-empty `message`.".to_owned());
        }
        let context = grant.context.clone();
        let target = self.resolve_peer(&context, peer)?;
        let target_label = Self::peer_label(&target);

        let chain = held(&grant.peer_chain).clone();
        if chain.contains(&target.id) {
            return Err(format!(
                "Cannot message {target_label} ({}) because it is already waiting in this peer conversation chain (cycle avoided). Reply directly instead.",
                target.id
            ));
        }
        if chain.len() >= MAX_PEER_DEPTH {
            return Err(format!(
                "Peer message depth limit ({MAX_PEER_DEPTH}) reached; reply directly instead."
            ));
        }
        let mut next_chain = chain;
        next_chain.push(context.channel_id.clone());

        let current_name = self.store.channel(&context.channel_id).map(|ch| ch.name).unwrap_or_else(|_| context.channel_name.clone());
        let sender_author = context.team.first().map(Author::from);
        let sender_label = if current_name == NEW_CHAT {
            context.team.first().map(|a| a.name.clone()).unwrap_or(current_name)
        } else {
            current_name
        };
        let sender_cli = context
            .team
            .first()
            .map(|a| format!("{} ({})", a.name, a.model))
            .unwrap_or_else(|| "Agent".to_owned());
        let posted_body = format!("[From {sender_label}]: {message}");
        let target_prompt = format!(
            "Message from peer chat {sender_label} ({sender_cli}, id: {}) working in the same project:\n{message}",
            context.channel_id
        );

        let settings = self.settings()?;
        if self.store.newest(&target.id)? == 0 {
            let name = if target.name == NEW_CHAT { chat_name(message) } else { None };
            self.store.begin_chat(&target.id, name.as_deref())?;
        }
        let target_folder = self.folder_of(&target);
        if target.folder.is_none() {
            std::fs::create_dir_all(&target_folder).map_err(|error| format!("Could not make a scratch folder: {error}."))?;
        }

        let wait_reply = wait.unwrap_or(true);
        let (tx, rx) = if wait_reply {
            let (tx, rx) = tokio::sync::oneshot::channel();
            (Some(tx), Some(rx))
        } else {
            (None, None)
        };

        // For the lead, and after it the chat it came from, which the chat links to.
        let peer_to = vec![LEAD.to_owned(), context.channel_id.clone()];
        let posted = {
            let mut runs = held(&self.runs);
            match runs.get_mut(&target.id) {
                Some(run) => {
                    let draft = Draft {
                        channel_id: &target.id,
                        run_id: &run.id,
                        from: "peer",
                        to: peer_to.clone(),
                        kind: MessageKind::Message,
                        main: true,
                        body: &posted_body,
                        images: Vec::new(),
                        verdict: None,
                        author: sender_author,
                        thread: None,
                    };
                    let msg = self.store.post(draft)?;
                    // It steers the turn under way, as the person's steered message does: its CLI reads it as it works
                    // where it can, unless a reply is awaited, which only a turn of its own gives; otherwise the turn
                    // ends early and the next starts on it.
                    let said = if target.kind == ChannelKind::Dm {
                        team::followup_prompt(std::slice::from_ref(&target_prompt))
                    } else {
                        target_prompt.clone()
                    };
                    let read = tx.is_none() && run.live.as_ref().is_some_and(|live| live.write(&msg.id, &said, &target_prompt, &[]));
                    if !read {
                        run.waiting.push(Item {
                            text: target_prompt,
                            images: Vec::new(),
                            person: true,
                            message: Some(msg.id.clone()),
                            steered: true,
                            peer_reply: tx,
                            peer_chain: next_chain,
                        });
                        if run.resumes {
                            run.interrupt.notify_waiters();
                        } else {
                            run.interrupt_when_ready = true;
                        }
                    }
                    msg
                }
                None => {
                    let run_id = random_id(8);
                    let draft = Draft {
                        channel_id: &target.id,
                        run_id: &run_id,
                        from: "peer",
                        to: peer_to,
                        kind: MessageKind::Message,
                        main: true,
                        body: &posted_body,
                        images: Vec::new(),
                        verdict: None,
                        author: sender_author,
                        thread: None,
                    };
                    let msg = self.store.post(draft)?;
                    let mut items: Vec<Item> = target
                        .paused_items
                        .iter()
                        .map(|(text, person)| Item::plain(text.clone(), Vec::new(), *person, None))
                        .collect();
                    if target.paused_until.is_some() {
                        self.store.set_channel_paused(&target.id, None, &[], &[])?;
                    }
                    items.push(Item {
                        text: target_prompt,
                        images: Vec::new(),
                        person: true,
                        message: Some(msg.id.clone()),
                        steered: false,
                        peer_reply: tx,
                        peer_chain: next_chain,
                    });
                    self.start_run(&mut runs, target.clone(), target_folder, &settings, run_id, items);
                    msg
                }
            }
        };
        self.emit("message", &posted);
        self.changed_channel(&target.id);

        let Some(rx) = rx else {
            return Ok(format!("Delivered to {target_label} ({}).", target.id));
        };
        tokio::select! {
            biased;
            _ = grant.cancel.notified() => Err("Cancelled while waiting for peer reply.".to_owned()),
            res = rx => match res {
                Ok(Ok(reply)) => Ok(format!("Reply from {target_label} ({}):\n{reply}", target.id)),
                Ok(Err(error)) => Err(format!("{target_label} could not reply: {error}")),
                Err(_) => Err(format!("{target_label} stopped before replying.")),
            },
            _ = tokio::time::sleep(PEER_REPLY_TIMEOUT) => Err(format!("Timed out waiting for a reply from {target_label}.")),
        }
    }

    /// A DM's agent names its chat, once: only while the chat is still called what its first message made it, so a
    /// name the person gave, or one it gave before, stays.
    fn agent_names_chat(&self, channel_id: &str, title: &str) -> Answer<String> {
        let title = chat_title(title).ok_or_else(|| "A title needs a few words.".to_owned())?;
        let stored = self.store.channel(channel_id)?;
        let first = self.store.first_body(channel_id, USER)?;
        if stored.name != first.as_deref().and_then(chat_name).as_deref().unwrap_or(NEW_CHAT) {
            return Ok(format!("This chat is already named {}, and keeps that name.", stored.name));
        }
        self.store.rename_channel(channel_id, &title)?;
        self.changed_channel(channel_id);
        Ok("Done.".to_owned())
    }

    fn agent_reads_notes(&self, channel_id: &str) -> Answer<String> {
        let stored = self.store.channel(channel_id)?;
        let project = self.store.project(&stored.project_id)?;
        if project.notes.trim().is_empty() {
            Ok("The project's Notes are currently empty.".to_owned())
        } else {
            Ok(project.notes)
        }
    }

    fn agent_writes_notes(&self, channel_id: &str, content: &str, append: bool) -> Answer<String> {
        let stored = self.store.channel(channel_id)?;
        let project = self.store.project(&stored.project_id)?;
        let next = if append {
            let existing = project.notes.trim_end();
            let added = content.trim();
            if added.is_empty() {
                project.notes.clone()
            } else if existing.is_empty() {
                added.to_owned()
            } else {
                format!("{existing}\n\n{added}")
            }
        } else {
            content.trim().to_owned()
        };
        if next.chars().count() > MOST_NOTES {
            return Err(format!("Notes can be at most {MOST_NOTES} characters."));
        }
        self.store.set_project_notes(&project.id, &next)?;
        self.changed();
        if next.is_empty() {
            Ok("Cleared the project's Notes.".to_owned())
        } else {
            Ok("Updated the project's Notes.".to_owned())
        }
    }

    fn agent_lists_artifacts(&self, context: &Context) -> Answer<String> {
        let project = self.store.channel(&context.channel_id)?.project_id;
        let listed = crate::artifacts::list(&self.data_dir, &project);
        if listed.is_empty() {
            return Ok("This project has no artifacts yet.".to_owned());
        }
        Ok(listed.iter().map(|item| format!("- {} (id {}): {}", item.title, item.id, item.path)).collect::<Vec<_>>().join("\n"))
    }

    fn agent_saves_artifact(&self, context: &Context, title: &str, path: &str, id: Option<&str>) -> Answer<String> {
        let project = self.store.channel(&context.channel_id)?.project_id;
        let mut within = vec![context.folder.clone(), context.team_cwd.clone(), std::env::temp_dir(), worktrees::team_dir(&self.data_dir, &context.channel_id)];
        within.extend(context.extra_folders.iter().map(PathBuf::from));
        within.push(self.store.scratch(&context.channel_id));
        within.push(self.data_dir.join("tmp"));
        let provider = context.team.first().map(|agent| agent.provider);
        let kept = crate::artifacts::save(&self.data_dir, &project, &context.channel_id, provider, title, &context.team_cwd.join(path), id, &within)?;
        crate::previews::warm_file(self.previews.clone(), self.data_dir.clone(), PathBuf::from(&kept.path), vec![false, true]);
        self.emit("artifacts", &json!({"projectId": project}));
        Ok(format!("Kept as artifact {}, at {}", kept.id, kept.path))
    }

    /// An artifact's file as the viewer shows it: a page whole, however long.
    async fn artifact_file(&self, path: &Path) -> Answer<FileView> {
        if !crate::artifacts::holds(&self.data_dir, path) {
            return Err("That artifact is no longer here.".to_owned());
        }
        let folder = path.parent().ok_or("That artifact is no longer here.")?;
        let file = find_file(folder, &path.display().to_string())?;
        if let Some(kind) = documents::kind(&file.path) {
            let shown = documents::view(kind, &file.path, file.size, &self.documents_dir()).await;
            return Ok(FileView { document: Some(shown), ..file.empty(true) });
        }
        let file_path = file.path.clone();
        let file_name = file.name.clone();
        let (content, lines) = tokio::task::spawn_blocking(move || {
            let bytes = std::fs::read(&file_path).map_err(|error| format!("{file_name} could not be read: {error}."))?;
            let content = String::from_utf8_lossy(&bytes).into_owned();
            let lines = content.lines().count();
            Ok::<_, String>((content, lines))
        })
        .await
        .map_err(|error| format!("{} could not be read: {error}.", file.name))??;
        Ok(FileView { lines, content, ..file.empty(false) })
    }

    /// Ends when the tool's side of a bridge connection has gone: it sends nothing while it waits for an answer, so
    /// anything it does send stays unread for the next request.
    async fn bridge_closed<R: tokio::io::AsyncBufRead + Unpin>(reader: &mut R) {
        use tokio::io::AsyncBufReadExt;
        match reader.fill_buf().await {
            Ok([]) | Err(_) => {}
            Ok(_) => std::future::pending().await,
        }
    }

    /// Subagents' reports whose call was cut off: the agent that asked reads them in its next turn.
    fn hand_back_reports(self: &Arc<Self>, channel_id: &str, reports: &str) {
        self.tell_lead(channel_id, Item::plain(format!("{}\n\n{reports}", team::reports_cut_off()), Vec::new(), false, None));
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

    /// The CLIs a DM's agent can start subagents on, and their models: one a subagent on which would have no internet
    /// says so.
    fn bridge_list_providers(&self, context: &Context) -> crate::mcp::BridgeResponse {
        let providers = held(&self.providers).clone();
        let offline = |provider: &Provider, model: &str| crate::sandbox::offline(provider.id, model, context.access, context.internet);
        let summary: Vec<Value> = providers
            .iter()
            .map(|provider| {
                let models: Vec<Value> = provider
                    .models
                    .iter()
                    .map(|model| {
                        let mut entry = json!({ "id": model.id, "label": model.label });
                        if !model.efforts.is_empty() {
                            entry["efforts"] = json!(model.efforts);
                        }
                        if offline(provider, &model.id) {
                            entry["internet"] = json!(false);
                        }
                        entry
                    })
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
                    provider
                        .models
                        .iter()
                        .take(6)
                        .map(|model| if offline(provider, &model.id) { format!("{} (no internet)", model.id) } else { model.id.clone() })
                        .collect::<Vec<_>>()
                        .join(", ")
                };
                format!("- {} ({}): {} — models: {}", provider.id.as_str(), provider.name, status, model_list)
            })
            .collect();
        let text = format!("{}\n\n{}", lines.join("\n"), serde_json::to_string_pretty(&summary).unwrap_or_default());
        crate::mcp::BridgeResponse::ok(text)
    }

    fn resolve_provider_id(name: &str) -> Option<ProviderId> {
        match name.trim().to_ascii_lowercase().as_str() {
            "claude" | "claude code" => Some(ProviderId::Claude),
            "codex" | "openai" => Some(ProviderId::Codex),
            "antigravity" | "agy" => Some(ProviderId::Antigravity),
            "grok" | "grok build" => Some(ProviderId::Grok),
            "opencode" | "open code" => Some(ProviderId::OpenCode),
            _ => None,
        }
    }

    /// Whether an agent on a local model is allowed to spawn subagents in direct messages (`LocalModelSettings::subagents`).
    fn local_subagents_allowed(&self, agent: &Agent) -> bool {
        if agent.provider != ProviderId::OpenCode {
            return true;
        }
        crate::local::named(&agent.model).is_none_or(|id| self.local.subagents_allowed(id))
    }

    async fn bridge_spawn_agents(
        self: &Arc<Self>,
        grant: BridgeGrant,
        specs: Vec<crate::mcp::SpawnAgentSpec>,
    ) -> crate::mcp::BridgeResponse {
        if specs.is_empty() {
            return crate::mcp::BridgeResponse::err("`agents` must contain at least one subagent.");
        }
        if specs.len() > crate::mcp::MAX_AGENTS_PER_CALL {
            return crate::mcp::BridgeResponse::err(format!("At most {} subagents can be spawned per call.", crate::mcp::MAX_AGENTS_PER_CALL));
        }

        let context = grant.context.clone();
        let Some(lead_agent) = context.team.first().cloned() else {
            return crate::mcp::BridgeResponse::err("Direct session is missing its lead seat.");
        };
        if !self.local_subagents_allowed(&lead_agent) {
            return crate::mcp::BridgeResponse::err("Subagent spawning is disabled for this local model in Settings › Local models.");
        }
        let parent_local = (lead_agent.provider == ProviderId::OpenCode)
            .then(|| crate::local::named(&lead_agent.model).map(str::to_owned))
            .flatten();
        let lead_author = Some(Author::from(&lead_agent));
        let providers = held(&self.providers).clone();

        let mut planned: Vec<(Agent, crate::mcp::SpawnAgentSpec)> = Vec::with_capacity(specs.len());
        for spec in specs {
            if spec.prompt.trim().is_empty() {
                return crate::mcp::BridgeResponse::err("Every subagent must include a non-empty `prompt`.");
            }
            let provider_id = match spec.provider.as_deref().map(str::trim).filter(|name| !name.is_empty()) {
                Some(name) => match Self::resolve_provider_id(name) {
                    Some(id) => id,
                    None => {
                        return crate::mcp::BridgeResponse::err(format!("Unknown provider `{name}`. Available providers: claude, codex, antigravity, grok, opencode."));
                    }
                },
                None => lead_agent.provider,
            };
            let Some(provider_info) = providers.iter().find(|provider| provider.id == provider_id) else {
                return crate::mcp::BridgeResponse::err(format!("Provider `{}` is unavailable.", provider_id.as_str()));
            };
            if !provider_info.installed {
                return crate::mcp::BridgeResponse::err(format!("{} is not installed on this computer.", provider_info.name));
            }
            if !provider_info.signed_in {
                return crate::mcp::BridgeResponse::err(format!("{} is not signed in. Reconnect it in Connections first.", provider_info.name));
            }

            let (model, effort, fast) = match resolve_subagent_seat(&lead_agent, provider_id, &provider_info.models, spec.model.as_deref(), spec.effort.as_deref()) {
                Ok(seat) => seat,
                Err(text) => return crate::mcp::BridgeResponse::err(text),
            };
            if let Some(parent_id) = parent_local.as_deref() {
                if provider_id == ProviderId::OpenCode {
                    if let Some(target_id) = crate::local::named(&model) {
                        if target_id != parent_id {
                            return crate::mcp::BridgeResponse::err("Only one local model can be loaded at a time, so a local model cannot spawn a subagent on a different local model.");
                        }
                    }
                }
            }
            let num = grant.subagent_seq.fetch_add(1, std::sync::atomic::Ordering::SeqCst) + 1;
            let handle = format!("subagent-{num}");
            let agent = Agent {
                handle,
                role: Role::Worker,
                name: provider_info.name.clone(),
                provider: provider_id,
                model,
                effort,
                fast,
            };
            planned.push((agent, spec));
        }

        let runs = planned
            .into_iter()
            .map(|(agent, spec)| self.clone().run_mcp_subagent(context.clone(), lead_author.clone(), agent, spec, grant.cancel.clone()));
        let results = join_all(runs).await;
        let ok = results.iter().any(|item| item.succeeded);
        let reports = results
            .into_iter()
            .map(|item| item.summary)
            .collect::<Vec<_>>()
            .join("\n\n---\n\n");
        crate::mcp::BridgeResponse { ok, text: format!("{}\n\n{reports}", team::subagent_reports(&context.person)), image: None }
    }

    /// One turn of an agent of a channel that keeps no session of the channel's (a subagent, a task's worker, the
    /// reviewer), with what it does kept in its log under `run_id`. It ends when `cancel` is notified.
    async fn agent_turn(self: &Arc<Self>, channel_id: &str, run_id: &str, agent: &Agent, turn: Turn<'_>, cancel: &Notify) -> Answer<providers::Reply> {
        let after = self.store.newest(channel_id).unwrap_or(0);
        let told = AtomicBool::new(false);
        let _asking = Asks { engine: self, channel_id, handle: &agent.handle };
        let reply = tokio::select! {
            biased;
            _ = cancel.notified() => Err("Stopped before finishing.".to_owned()),
            outcome = providers::run(self.paths(), turn, |heard| match heard {
                Heard::Doing(note) => self.doing(channel_id, &agent.handle, Some(note)),
                Heard::Did(batch) => {
                    self.enqueue_steps(channel_id, run_id, &agent.handle, after, batch);
                }
                Heard::Limits(limits) => {
                    told.store(true, Ordering::Relaxed);
                    self.limits(agent.provider, limits, false);
                }
                // What it told by itself, as it asked the person something, stays in its log.
                Heard::Said(text) => self.enqueue_steps(channel_id, run_id, &agent.handle, after, vec![providers::Did::wrote(text)]),
                Heard::Usage(_) | Heard::Session(_) | Heard::Stream(_) => {}
                Heard::Speed(rate) => self.speed_note(channel_id, &agent.handle, rate),
                Heard::Asks(asked) => self.asks_person(channel_id, agent, asked),
                Heard::Unasked(id) => self.unasked(channel_id, &agent.handle, Some(&id)),
            }) => outcome,
        };
        self.flush_steps().await;
        // A CLI that did not say its limits as the turn went is asked for them.
        if !told.load(Ordering::Relaxed) {
            self.ask_limits(agent.provider);
        }
        reply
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
                run.waiting.extend(unread.into_iter().map(|(text, images)| Item::plain(text, images, true, None)));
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
            ws_id: &context.channel_id,
            handle: &agent.handle,
        };
        // It can be written to from before it is shown at work, so whoever sees it working can already write to it.
        if let Some(run) = held(&self.runs).get_mut(&context.channel_id).filter(|run| run.id == context.run_id) {
            run.asked.insert(agent.handle.clone(), Vec::new());
        }
        let _asked_guard = AskedGuard {
            engine: &self,
            ws_id: &context.channel_id,
            run_id: &context.run_id,
            handle: &agent.handle,
        };
        let starting_note = label.as_ref().map(|label| format!("Working on {label}…")).unwrap_or_default();
        self.doing_as(&context.channel_id, &agent.handle, Some(starting_note), Some(Author::from(&agent)));

        let access = if spec.read_only { Access::Read } else { context.access };
        // It works where the agent that started it does: in the folder itself.
        let cwd = &context.team_cwd;
        let brief = team::subagent_brief(&agent.handle, &cwd.display().to_string(), spec.read_only) + &team::project_notes(&self.notes_for(&context.channel_id));
        let base_browser = context.browser_for(agent.provider, access);
        let browser_lease = self.prepare_browser(&context.channel_id, &agent.handle, base_browser);
        let browser = browser_lease.as_ref().map(crate::browser::BrowserLease::command).or(base_browser);
        let computer_guard = self.prepare_computer(context.computer_for(agent.provider, access), &context.channel_id, &agent, access, true, cwd).await;
        let computer = computer_guard.as_ref().map(ComputerGrantGuard::env);
        let brief = team::with_computer(team::with_browser(brief, browser.is_some()), computer.is_some());
        let writes = writable(cwd, &context.extra_folders, access);
        let brief = team::with_sandbox(brief, sandboxed(&agent, access, &writes, context.internet));
        let full_prompt = format!("{brief}\n\n{}", spec.prompt);
        let claude_mcp = if (browser.is_some() || computer.is_some()) && agent.provider == ProviderId::Claude {
            let dir = browser_lease.as_ref().map_or(self.data_dir.as_path(), crate::browser::BrowserLease::dir);
            match providers::ensure_claude_mcp_config(dir, browser, false, computer.is_some()) {
                Ok(cfg) => cfg,
                Err(error) => {
                    self.post_internal_message(&context, &agent.handle, &[LEAD], MessageKind::Error, &error, Some(Author::from(&agent)));
                    return SubagentOutcome::err(&agent, label.as_deref(), &error);
                }
            }
        } else {
            None
        };

        // Its first turn. Those after it differ only in the session they continue and what they are told.
        let first = Turn {
            provider: agent.provider,
            model: &agent.model,
            effort: &agent.effort,
            fast: agent.fast,
            access,
            folder: cwd,
            extra_folders: &context.extra_folders,
            session: None,
            prompt: &full_prompt,
            images: &[],
            browser,
            browser_mcp_config: claude_mcp.as_deref(),
            bridge: None,
            computer,
            live: None,
            teammates: false,
            system: None,
            apart: false,
            asks: true,
            sandbox: Some(self.bounds(&context)),
        };
        if !held(&self.runs).contains_key(&context.channel_id) {
            let error = "Stopped before finishing.".to_owned();
            self.post_internal_message(&context, &agent.handle, &[LEAD], MessageKind::Error, &error, Some(Author::from(&agent)));
            return SubagentOutcome::err(&agent, label.as_deref(), &error);
        }
        let reply = self.agent_turn(&context.channel_id, &context.run_id, &agent, first, &cancel).await;

        let reply = match reply {
            Ok(reply) => reply,
            Err(error) => {
                self.recheck_signed_in(agent.provider, &error);
                self.post_internal_message(&context, &agent.handle, &[LEAD], MessageKind::Error, &error, Some(Author::from(&agent)));
                return SubagentOutcome::err(&agent, label.as_deref(), &error);
            }
        };

        let mut final_report = reply.text;
        let mut sub_session = reply.session;

        // What the person wrote to it meanwhile is its next turn, in the same session, until there is no more: its
        // report to the lead says what was asked of it and what it did about it.
        loop {
            let written = self.asked(&context.channel_id, &context.run_id, &agent.handle);
            if written.is_empty() {
                break;
            }
            let (bodies, images) = split_waiting(written);
            let asked = bodies.join("\n\n");
            let prompt = team::subagent_followup_prompt(&bodies);
            let next = Turn { session: sub_session.as_deref(), prompt: &prompt, images: &images, ..first };
            match self.agent_turn(&context.channel_id, &context.run_id, &agent, next, &cancel).await {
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

/// The handles of a channel's agents that have no internet (`sandbox::offline`).
fn offline(team: &[Agent], access: Access, internet: bool) -> Vec<String> {
    team.iter().filter(|agent| crate::sandbox::offline(agent.provider, &agent.model, access, internet)).map(|agent| agent.handle.clone()).collect()
}

/// What an agent's session is told again whenever it changes: a lead its team and who on it has no internet
/// (`team::roster`), a DM's agent its own internet and its subagents' (`team::direct_reach`).
fn roster_of(agent: &Agent, team: &[Agent], direct: bool, access: Access, internet: bool) -> String {
    if !direct {
        return team::roster(agent, team, &offline(team, access, internet));
    }
    let own = if !crate::sandbox::applies(agent.provider, access) || crate::local::named(&agent.model).is_none() {
        team::Reach::Unbounded
    } else if internet {
        team::Reach::Online
    } else {
        team::Reach::Offline
    };
    let subagents = !internet && crate::sandbox::applies(ProviderId::OpenCode, access) && crate::local::shared().is_some_and(|local| !local.ready_models().is_empty());
    team::direct_reach(own, subagents)
}

/// The folders a turn on `access` may change: the one it works in and the channel's others, or none on Read.
fn writable(cwd: &Path, extra_folders: &[String], access: Access) -> Vec<String> {
    if access == Access::Read {
        return Vec::new();
    }
    std::iter::once(cwd.display().to_string()).chain(extra_folders.iter().cloned()).collect()
}

/// What an agent's turn is told of its sandbox, when it runs in one (`sandbox.rs`).
fn sandboxed<'a>(agent: &Agent, access: Access, writes: &'a [String], internet: bool) -> Option<team::Sandboxed<'a>> {
    crate::sandbox::applies(agent.provider, access)
        .then(|| team::Sandboxed { writes, internet: !crate::sandbox::offline(agent.provider, &agent.model, access, internet) })
}

/// What a lead's turn came to: its reply, the speed a model of this computer's wrote it at, and the next message it
/// suggests to the person.
#[derive(Default)]
struct Turned {
    reply: String,
    speed: Option<f64>,
    suggestion: Option<String>,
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
fn written<'a>(channel_id: &'a str, run_id: &'a str, body: &'a str, images: Vec<MessageImage>) -> Draft<'a> {
    Draft { channel_id, run_id, from: USER, to: vec![LEAD.to_owned()], kind: MessageKind::Message, main: true, body, images, verdict: None, author: None, thread: None }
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
    channel_id: &'a str,
    run_id: &'a str,
    steering: Arc<Steering>,
}

impl<'a> Live<'a> {
    /// Each message the CLI reads updates the channel, so the person sees it read.
    fn start(engine: &'a Arc<Engine>, context: &'a Context) -> Self {
        let (weak, channel_id) = (Arc::downgrade(engine), context.channel_id.clone());
        let steering = Arc::new(Steering::told(move || {
            if let Some(engine) = weak.upgrade() {
                engine.changed_channel(&channel_id);
            }
        }));
        if let Some(run) = held(&engine.runs).get_mut(&context.channel_id).filter(|run| run.id == context.run_id) {
            run.live = Some(steering.clone());
        }
        Live { engine, channel_id: &context.channel_id, run_id: &context.run_id, steering }
    }
}

impl Drop for Live<'_> {
    fn drop(&mut self) {
        let (unread, read) = self.steering.end();
        let mut runs = held(&self.engine.runs);
        let Some(run) = runs.get_mut(self.channel_id).filter(|run| run.id == self.run_id) else { return };
        run.live = None;
        run.read.extend(read);
        let unread = unread.into_iter().map(|written| Item::steered(written.body, written.images, written.id));
        run.waiting.splice(0..0, unread);
    }
}

struct Working<'a> {
    engine: &'a Engine,
    channel_id: &'a str,
    handle: &'a str,
}

/// What an agent's CLI asks the person in a turn, asked no longer once the turn is over, however it ends.
struct Asks<'a> {
    engine: &'a Engine,
    channel_id: &'a str,
    handle: &'a str,
}

impl Drop for Asks<'_> {
    fn drop(&mut self) {
        self.engine.unasked(self.channel_id, self.handle, None);
    }
}

impl<'a> Working<'a> {
    fn start(engine: &'a Engine, channel_id: &'a str, handle: &'a str) -> Working<'a> {
        engine.doing(channel_id, handle, Some("Working".to_owned()));
        Working { engine, channel_id, handle }
    }
}

impl Drop for Working<'_> {
    fn drop(&mut self) {
        self.engine.emit_stream(self.channel_id, self.handle, "");
        self.engine.doing(self.channel_id, self.handle, None);
    }
}

/// Resolves the `(model, effort, fast)` of a DM subagent: inherits the parent DM's seat when no model is explicitly
/// specified and the provider matches, or resolves an explicit model id/name against `provider_info.models`. Its
/// effort is the one asked for, which its model must take, else the parent's when its model takes that, else the
/// CLI's own.
fn resolve_subagent_seat(
    lead_agent: &Agent,
    provider_id: ProviderId,
    models: &[crate::model::Model],
    requested_model: Option<&str>,
    requested_effort: Option<&str>,
) -> Result<(String, String, bool), String> {
    let explicit = requested_model
        .map(str::trim)
        .filter(|model| !model.is_empty() && !model.eq_ignore_ascii_case(DEFAULT));
    let model = match explicit {
        Some(raw) => crate::model::listed(models, raw)
            .or_else(|| models.iter().find(|m| m.label.eq_ignore_ascii_case(raw)))
            .map(|m| m.id.clone())
            .unwrap_or_else(|| raw.to_owned()),
        None if provider_id == lead_agent.provider => lead_agent.model.clone(),
        None => DEFAULT.to_owned(),
    };
    let same_seat = provider_id == lead_agent.provider && model == lead_agent.model;
    let fast = same_seat && lead_agent.fast;
    let listed = if model == DEFAULT { models.iter().find(|m| m.default) } else { crate::model::listed(models, &model) };
    let asked = requested_effort.map(str::trim).filter(|effort| !effort.is_empty() && !effort.eq_ignore_ascii_case(DEFAULT));
    let effort = match asked {
        Some(raw) => {
            let effort = raw.to_ascii_lowercase();
            match listed {
                Some(m) if m.efforts.is_empty() => return Err(format!("{} takes no reasoning effort; leave out `effort`.", m.label)),
                Some(m) if !m.efforts.contains(&effort) => {
                    return Err(format!("{} takes the efforts {}, not `{raw}`.", m.label, m.efforts.join(", ")));
                }
                _ if !effort.chars().all(|letter| letter.is_ascii_alphanumeric()) => return Err(format!("`{raw}` is not an effort.")),
                _ => effort,
            }
        }
        None if same_seat || listed.is_some_and(|m| m.efforts.contains(&lead_agent.effort)) => lead_agent.effort.clone(),
        None => DEFAULT.to_owned(),
    };
    Ok((model, effort, fast))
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

/// A file the file viewer may show: found inside a channel's folder.
struct WorkspaceFile {
    path: PathBuf,
    given: String,
    relative_path: String,
    name: String,
    size: u64,
}

impl WorkspaceFile {
    fn empty(&self, binary: bool) -> FileView {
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
}

/// Finds a workspace file for the in-app file viewer, rejecting paths outside `root`.
fn find_file(root: &Path, reference: &str) -> Answer<WorkspaceFile> {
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
    let relative_path = canonical_file
        .strip_prefix(&canonical_root)
        .map(|rel| rel.components().map(|c| c.as_os_str().to_string_lossy()).collect::<Vec<_>>().join("/"))
        .unwrap_or_else(|_| cleaned.to_owned());
    let name = canonical_file.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_else(|| relative_path.clone());
    Ok(WorkspaceFile { path: canonical_file, given: cleaned.to_owned(), relative_path, name, size })
}

#[cfg(test)]
fn read_file(root: &Path, reference: &str) -> Answer<FileView> {
    find_file(root, reference)?.text()
}

impl WorkspaceFile {
    /// The file as text, capped, or marked binary.
    fn text(&self) -> Answer<FileView> {
    let cleaned = &self.given;
    let mut handle = std::fs::File::open(&self.path).map_err(|_| format!("{cleaned} could not be opened."))?;
    let mut bytes = Vec::with_capacity((self.size as usize).min(MAX_FILE_BYTES + 1));
    handle.by_ref().take((MAX_FILE_BYTES + 1) as u64).read_to_end(&mut bytes).map_err(|_| format!("{cleaned} could not be read."))?;

    let binary = bytes[..bytes.len().min(8192)].contains(&0);
    if binary {
        return Ok(self.empty(true));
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
    Ok(FileView { content, lines, truncated, ..self.empty(false) })
    }
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::Ordering;
    use std::time::{Duration, Instant};

    use serde_json::{json, Value};

    use super::{held, read_file, sign_in_signals, strip_line_suffix, Engine, Kept, KeptContext, SignInSignal, MAX_FILE_BYTES};
    use crate::automations::Schedule;
    use crate::model::{Author, ContextUsage, Extensions, MessageKind, ProviderId, Skill, ANSWERS, AUTOMATION, DEFAULT, LEAD};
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

        // `codex login --device-auth`, which a server without a screen runs.
        let mut codex = String::from(
            "1. Open this link in your browser and sign in to your account\n   \x1b[94mhttps://auth.openai.com/codex/device\x1b[0m\n\n2. Enter this one-time code \x1b[90m(expires in 15 minutes)\x1b[0m\n   \x1b[94mQ7RT-K2M9X\x1b[0m\n",
        );
        assert_eq!(
            sign_in_signals(&mut codex, false),
            vec![SignInSignal::Link("https://auth.openai.com/codex/device".to_owned()), SignInSignal::DeviceCode("Q7RT-K2M9X".to_owned())]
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

    /// Starts an engine on a fresh data folder, with a project folder beside it.
    async fn started() -> (tempfile::TempDir, std::path::PathBuf, std::sync::Arc<Engine>) {
        let scratch = tempfile::tempdir().unwrap();
        let project = scratch.path().join("project");
        std::fs::create_dir_all(&project).unwrap();
        let engine = Engine::start(&scratch.path().join("data"), false).unwrap();
        engine.ready().await;
        (scratch, project, engine)
    }

    async fn project_in(engine: &std::sync::Arc<Engine>, name: &str, folder: Option<&std::path::Path>) -> String {
        let created = engine.call("projects.create", &json!({"name": name, "folder": folder})).await.unwrap();
        created["id"].as_str().unwrap().to_owned()
    }

    async fn channel_in(engine: &std::sync::Arc<Engine>, folder: &std::path::Path) -> String {
        let project_id = project_in(engine, "general", Some(folder)).await;
        let created = engine.call("channels.create", &json!({"projectId": project_id})).await.unwrap();
        created["id"].as_str().unwrap().to_owned()
    }

    fn run() -> super::Run {
        super::Run {
            id: "r1".to_owned(),
            task: tokio::spawn(async {}),
            waiting: Vec::new(),
            live: None,
            asked: Default::default(),
            started: Vec::new(),
            read: Vec::new(),
            cancel: Default::default(),
            interrupt: Default::default(),
            resumes: false,
            interrupt_when_ready: false,
        }
    }

    /// Projects keep the order they are put in across restarts; unnamed and new ones go after.
    #[tokio::test]
    async fn projects_keep_the_order_they_are_put_in() {
        let data = tempfile::tempdir().unwrap();
        let engine = Engine::start(data.path(), false).unwrap();
        let mut ids = Vec::new();
        for name in ["one", "two", "three"] {
            ids.push(engine.call("projects.create", &json!({"name": name})).await.unwrap()["id"].as_str().unwrap().to_owned());
        }
        let names = || async {
            let snapshot = engine.call("snapshot", &json!({"fast": true})).await.unwrap();
            snapshot["projects"].as_array().unwrap().iter().filter_map(|p| p["name"].as_str().map(str::to_owned)).collect::<Vec<_>>()
        };
        assert_eq!(names().await, ["one", "two", "three"]);
        engine.call("projects.reorder", &json!({"ids": [ids[2], "no-such-project", ids[0]]})).await.unwrap();
        // The one not named comes after, and so does one made since.
        engine.call("projects.create", &json!({"name": "four"})).await.unwrap();
        assert_eq!(names().await, ["three", "one", "two", "four"]);
        drop(engine);
        let again = Engine::start(data.path(), false).unwrap();
        let kept: Vec<String> = again.store.projects().unwrap().into_iter().map(|p| p.name).collect();
        assert_eq!(kept, ["three", "one", "two", "four"]);
    }

    #[tokio::test]
    async fn a_phone_dictation_needs_the_model() {
        let data = tempfile::tempdir().unwrap();
        let engine = Engine::start(data.path(), false).unwrap();
        let refused = engine.call("dictation.feed", &json!({"audio": "AAAA"})).await.unwrap_err();
        assert!(refused.contains("Turn it on in Settings"), "{refused}");
        assert_eq!(engine.call("dictation.feed", &json!({"id": 3, "audio": "*"})).await.unwrap_err(), "Recording could not be decoded.");
        assert!(engine.call("dictation.feed", &json!({"id": 3, "audio": "AAAAAA=="})).await.unwrap_err().contains("over"));
    }

    #[tokio::test]
    async fn channels_are_made_in_a_folder_or_a_scratch_one() {
        let (scratch, project, engine) = started().await;
        let proj = project_in(&engine, "general", Some(&project)).await;
        let mut events = engine.events();

        let created = engine.call("channels.create", &json!({"projectId": proj})).await.unwrap();
        let ev: Value = serde_json::from_str(&events.try_recv().unwrap()).unwrap();
        assert_eq!(ev["event"], "snapshot");
        assert!(events.try_recv().is_err(), "channels.create should emit only one snapshot event");
        assert!(ev["data"]["channels"].as_array().unwrap().contains(&created));
        assert_eq!(created["kind"], "channel");
        assert_eq!(created["projectId"], proj);
        assert_eq!(created["name"], super::NEW_CHAT);
        assert_eq!(created["folder"], project.display().to_string());
        assert_eq!(created["model"], Value::Null);
        assert!(!scratch.path().join("data/scratch").join(created["id"].as_str().unwrap()).exists());

        let loose_proj = project_in(&engine, "ideas", None).await;
        let loose = engine.call("channels.create", &json!({"projectId": loose_proj})).await.unwrap();
        let id = loose["id"].as_str().unwrap();
        assert_eq!(loose["folder"], Value::Null);
        let own = scratch.path().join("data/scratch").join(id);
        assert!(own.is_dir());

        // The snapshot has one team for every channel, the person's or the engine's choice.
        let snap = engine.call("snapshot", &json!({})).await.unwrap();
        assert_eq!(snap["channels"].as_array().unwrap().len(), 2);
        let agents = snap["team"]["agents"].as_array().unwrap();
        assert_eq!(agents.iter().map(|agent| agent["handle"].as_str().unwrap()).collect::<Vec<_>>(), ["lead", "worker-1", "reviewer"]);
        assert!(agents.iter().all(|agent| agent.get("auto").is_none() && agent["fast"] == false));
        assert_eq!(snap["team"]["access"], "auto");

        // A channel's scratch folder goes with it.
        engine.call("channels.remove", &json!({"id": id})).await.unwrap();
        assert!(!own.exists());
        let snap = engine.call("snapshot", &json!({})).await.unwrap();
        assert_eq!(snap["channels"].as_array().unwrap().len(), 1);
    }

    /// A project made with extra folders passes them to its new chats (each once and none its own); `channels.setFolder`
    /// updates extra folders on both team chats and direct chats without clearing sessions, telling the agent on its next turn.
    #[tokio::test]
    async fn a_channel_has_extra_folders() {
        let (scratch, project, engine) = started().await;
        let (docs, api) = (scratch.path().join("docs"), scratch.path().join("api"));
        std::fs::create_dir_all(&docs).unwrap();
        std::fs::create_dir_all(&api).unwrap();
        let (docs, api) = (docs.display().to_string(), api.display().to_string());

        let missing = scratch.path().join("nowhere");
        assert!(engine.call("projects.create", &json!({"name": "general", "folder": project, "extraFolders": [missing]})).await.is_err());
        let proj = engine
            .call("projects.create", &json!({"name": "general", "folder": project, "extraFolders": [docs, project, api, docs]}))
            .await
            .unwrap();
        assert_eq!(proj["folder"], project.display().to_string());
        assert_eq!(proj["extraFolders"], json!([docs, api]));
        let created = engine.call("channels.create", &json!({"projectId": proj["id"]})).await.unwrap();
        assert_eq!(created["folder"], project.display().to_string());
        assert_eq!(created["extraFolders"], json!([docs, api]));
        let id = created["id"].as_str().unwrap().to_owned();

        let settings = engine.settings().unwrap();
        let context = engine.context(engine.store.channel(&id).unwrap(), project.clone(), &settings, "r1".into());
        assert_eq!(context.extra_folders, [docs.clone(), api.clone()]);
        let brief = engine.lead_brief(&context, &project);
        assert!(brief.contains(&format!("The folders {docs}, {api} are part of the job too.")), "{brief}");

        // Moving the chat clears its session and keeps extra folders (dropping one that became its main folder).
        engine.store.set_session(&id, crate::model::LEAD, ProviderId::Claude, Some("sess-1"), "m", "").unwrap();
        let moved = engine.call("channels.setFolder", &json!({"id": id, "folder": docs})).await.unwrap();
        assert_eq!((moved["folder"].as_str(), moved["extraFolders"].clone()), (Some(docs.as_str()), json!([api])));
        assert!(!engine.store.has_session(&id, crate::model::LEAD, ProviderId::Claude).unwrap());

        // Changing only extraFolders keeps the CLI session and queues a `later` line for the next turn.
        engine.store.set_session(&id, crate::model::LEAD, ProviderId::Claude, Some("sess-2"), "m", "").unwrap();
        let changed = engine.call("channels.setFolder", &json!({"id": id, "folder": docs, "extraFolders": [project]})).await.unwrap();
        assert_eq!(changed["extraFolders"], json!([project.display().to_string()]));
        assert!(engine.store.has_session(&id, crate::model::LEAD, ProviderId::Claude).unwrap());
        let later_lines = held(&engine.later).remove(&id).unwrap_or_default();
        assert_eq!(later_lines.len(), 1);
        assert!(later_lines[0].contains(&project.display().to_string()), "{later_lines:?}");

        let cleared = engine.call("channels.setFolder", &json!({"id": id, "folder": docs, "extraFolders": []})).await.unwrap();
        assert_eq!(cleared["extraFolders"], json!([]));
        assert_eq!(engine.store.channel(&id).unwrap().extra_folders, Vec::<String>::new());

        // A direct chat also inherits extra folders, and can update them even after messages without losing its session.
        let dm = engine.call("dms.create", &json!({"projectId": proj["id"], "provider": "claude", "model": "opus"})).await.unwrap();
        let dm_id = dm["id"].as_str().unwrap().to_owned();
        assert_eq!(dm["extraFolders"], json!([docs, api]));
        engine.store.post(super::written(&dm_id, "r1", "hello", Vec::new())).unwrap();
        engine.store.set_session(&dm_id, crate::model::LEAD, ProviderId::Claude, Some("dm-sess"), "opus", "").unwrap();
        // Changing its main folder after a message is still refused.
        assert!(engine.call("channels.setFolder", &json!({"id": dm_id, "folder": docs})).await.is_err());
        // Changing only extraFolders after a message succeeds, keeps the session, and queues a `later` line.
        let dm_updated = engine.call("channels.setFolder", &json!({"id": dm_id, "folder": project, "extraFolders": [api]})).await.unwrap();
        assert_eq!(dm_updated["extraFolders"], json!([api]));
        assert!(engine.store.has_session(&dm_id, crate::model::LEAD, ProviderId::Claude).unwrap());
        let dm_later = held(&engine.later).remove(&dm_id).unwrap_or_default();
        assert_eq!(dm_later.len(), 1);
        assert!(dm_later[0].contains(&api), "{dm_later:?}");
    }

    #[tokio::test]
    async fn a_channel_moves_only_to_a_folder_on_this_computer() {
        let (scratch, project, engine) = started().await;
        let id = channel_in(&engine, &project).await;
        engine.store.set_session(&id, crate::model::LEAD, ProviderId::Claude, Some("sess-1"), "m", "").unwrap();

        let missing = scratch.path().join("nowhere");
        let error = engine.call("channels.setFolder", &json!({"id": id, "folder": missing})).await.unwrap_err();
        assert_eq!(error, format!("{} is not a folder on this computer.", missing.display()));
        assert!(engine.call("channels.setFolder", &json!({"id": id, "folder": "relative/path"})).await.is_err());
        let file = scratch.path().join("file.txt");
        std::fs::write(&file, "x").unwrap();
        assert!(engine.call("channels.setFolder", &json!({"id": id, "folder": file})).await.is_err());
        assert!(engine.store.has_session(&id, crate::model::LEAD, ProviderId::Claude).unwrap());

        // To scratch: its agents start over there.
        let moved = engine.call("channels.setFolder", &json!({"id": id, "folder": null})).await.unwrap();
        assert_eq!(moved["folder"], Value::Null);
        assert!(scratch.path().join("data/scratch").join(&id).is_dir());
        assert!(!engine.store.has_session(&id, crate::model::LEAD, ProviderId::Claude).unwrap());

        let back = engine.call("channels.setFolder", &json!({"id": id, "folder": project})).await.unwrap();
        assert_eq!(back["folder"], project.display().to_string());
    }

    #[tokio::test]
    async fn what_needs_the_clis_waits_for_them_at_the_start() {
        for (method, params) in [
            ("channels.autoContinue", json!({"id": "gone", "on": true})),
            ("team.set", json!({"lead": null, "workers": [null], "reviewer": null, "review": true, "access": "auto"})),
        ] {
            let scratch = tempfile::tempdir().unwrap();
            let engine = Engine::start(scratch.path(), false).unwrap();
            engine.call_wire(&json!(1), method, &params).await;
            assert!(engine.paths.initialized(), "{method}");
        }
    }

    #[tokio::test]
    async fn the_team_is_kept_and_seats_left_to_auto_are_the_engines() {
        let (scratch, _project, engine) = started().await;
        let pinned = json!({"provider": "codex", "model": "gpt-6.2-astra", "effort": "high", "fast": true});
        let team = json!({"lead": pinned, "workers": [null, pinned], "reviewer": null, "review": false, "access": "full"});
        let mut events = engine.events();
        let set = engine.call("team.set", &team).await.unwrap();
        let ev: Value = serde_json::from_str(&events.try_recv().unwrap()).unwrap();
        assert_eq!(ev["event"], "snapshot");
        assert_eq!(ev["data"]["team"], set);

        let agents = set["agents"].as_array().unwrap();
        assert_eq!(agents.iter().map(|agent| agent["handle"].as_str().unwrap()).collect::<Vec<_>>(), ["lead", "worker-1", "worker-2"]);
        assert_eq!((agents[0]["model"].as_str(), agents[0]["fast"].as_bool()), (Some("gpt-6.2-astra"), Some(true)));
        assert_eq!((agents[1]["provider"].as_str(), agents[1]["model"].as_str(), agents[1]["fast"].as_bool()), (Some("codex"), Some("gpt-6.2-astra"), Some(true)));
        assert!(agents.iter().all(|agent| agent.get("auto").is_none()));
        assert_eq!(set["access"], "full");

        assert!(engine.call("team.set", &json!({"lead": null, "workers": [], "reviewer": null, "review": true, "access": "auto"})).await.is_err());
        let nine: Vec<Value> = vec![Value::Null; 9];
        assert!(engine.call("team.set", &json!({"lead": null, "workers": nine, "reviewer": null, "review": true, "access": "auto"})).await.is_err());

        // It is there on the next start.
        drop(engine);
        let again = Engine::start(&scratch.path().join("data"), false).unwrap();
        again.ready().await;
        let snap = again.call("snapshot", &json!({})).await.unwrap();
        assert_eq!(snap["team"], set);
    }

    #[tokio::test]
    async fn per_channel_teams_stay_isolated() {
        let (scratch, project, engine) = started().await;
        let one = channel_in(&engine, &project).await;
        let two = channel_in(&engine, &project).await;
        let seat = |provider, model| json!({"provider": provider, "model": model, "effort": "high", "fast": false});
        let custom = json!({
            "channelId": one,
            "lead": seat("codex", "gpt-5.4"),
            "workers": [seat("claude", "sonnet"), seat("codex", "gpt-5.4")],
            "reviewer": null,
            "review": false,
            "access": "auto"
        });
        let updated = engine.call("team.set", &custom).await.unwrap();
        assert_eq!(updated["agents"].as_array().unwrap().len(), 3);
        let snap = engine.call("snapshot", &json!({})).await.unwrap();
        let ch1 = snap["channels"].as_array().unwrap().iter().find(|c| c["id"] == one).unwrap();
        let ch2 = snap["channels"].as_array().unwrap().iter().find(|c| c["id"] == two).unwrap();
        assert_eq!(ch1["team"]["agents"][0]["provider"], "codex");
        assert_eq!(ch1["team"]["agents"].as_array().unwrap().len(), 3);
        // The other channel keeps the usual team, whichever CLIs this computer has.
        assert_eq!(ch2["team"]["agents"], snap["team"]["agents"]);
        assert_ne!(ch2["team"]["agents"], ch1["team"]["agents"]);
        // Changing global access propagates to channels with custom teams without overwriting their roster.
        engine.call("team.set", &json!({"lead": null, "workers": [null], "reviewer": null, "review": true, "access": "read"})).await.unwrap();
        let snap2 = engine.call("snapshot", &json!({})).await.unwrap();
        let ch1_after = snap2["channels"].as_array().unwrap().iter().find(|c| c["id"] == one).unwrap();
        assert_eq!(ch1_after["team"]["access"], "read");
        assert_eq!(ch1_after["team"]["agents"][0]["provider"], "codex");
        assert_eq!(ch1_after["team"]["agents"].as_array().unwrap().len(), 3);

        // Per-channel teams persist across restarts.
        drop(engine);
        let again = Engine::start(&scratch.path().join("data"), false).unwrap();
        again.ready().await;
        let snap3 = again.call("snapshot", &json!({})).await.unwrap();
        let ch1_restarted = snap3["channels"].as_array().unwrap().iter().find(|c| c["id"] == one).unwrap();
        assert_eq!(ch1_restarted["team"]["access"], "read");
        assert_eq!(ch1_restarted["team"]["agents"][0]["provider"], "codex");
        assert_eq!(ch1_restarted["team"]["agents"].as_array().unwrap().len(), 3);
    }

    #[tokio::test]
    async fn a_dm_opens_its_latest_chat_and_starts_new_ones() {
        let (scratch, project, engine) = started().await;
        let scratch_proj = project_in(&engine, "Scratch", None).await;
        let repo_proj = project_in(&engine, "Repo", Some(&project)).await;
        let first = engine.call("dms.create", &json!({"projectId": scratch_proj, "provider": "claude", "model": "opus"})).await.unwrap();
        assert_eq!(first["kind"], "dm");
        assert_eq!(first["projectId"], scratch_proj);
        assert_eq!(first["name"], "New chat");
        assert_eq!(first["folder"], Value::Null);
        assert_eq!(first["worktree"], false);
        assert_eq!(first["model"], json!({"provider": "claude", "model": "opus", "effort": "default", "fast": false}));
        let id = first["id"].as_str().unwrap().to_owned();
        assert!(scratch.path().join("data/scratch").join(&id).is_dir());

        // Calling dms.create again for the same model while an empty direct chat exists reuses it and updates effort;
        // asking for a different model opens its own empty chat rather than hijacking the first model's chat.
        let reused = engine.call("dms.create", &json!({"projectId": scratch_proj, "provider": "claude", "model": "opus", "effort": "low"})).await.unwrap();
        assert_eq!(reused["id"], first["id"]);
        assert_eq!(reused["model"]["model"], "opus");
        assert_eq!(reused["model"]["effort"], "low");
        let other = engine.call("dms.create", &json!({"projectId": scratch_proj, "provider": "claude", "model": "haiku"})).await.unwrap();
        assert_ne!(other["id"], first["id"]);
        assert_eq!(other["model"]["model"], "haiku");
        engine.call("channels.remove", &json!({"id": other["id"]})).await.unwrap();

        // dms.setModel changes the model before the first message.
        let switched = engine.call("dms.setModel", &json!({"id": id, "provider": "claude", "model": "opus", "effort": "default"})).await.unwrap();
        assert_eq!(switched["model"], json!({"provider": "claude", "model": "opus", "effort": "default", "fast": false}));

        // Its workspace is chosen before its first message, and its effort and speed at any time.
        let isolated = engine.call("dms.setWorkspace", &json!({"id": id, "worktree": true})).await.unwrap();
        assert_eq!(isolated["worktree"], true);
        let faster = engine.call("dms.setEffort", &json!({"id": id, "effort": "high", "fast": true})).await.unwrap();
        assert_eq!(faster["model"], json!({"provider": "claude", "model": "opus", "effort": "high", "fast": true}));
        let channel = engine.call("channels.create", &json!({"projectId": repo_proj})).await.unwrap()["id"].as_str().unwrap().to_owned();
        assert!(engine.call("dms.setWorkspace", &json!({"id": channel, "worktree": true})).await.is_err());
        assert!(engine.call("dms.setModel", &json!({"id": channel, "provider": "claude", "model": "opus"})).await.is_err());

        // After its first message, it keeps its model, folder and workspace, and dms.create makes a fresh chat inheriting its model.
        engine.store.post(crate::store::Draft {
            channel_id: &id,
            run_id: "r1",
            from: crate::model::USER,
            to: vec![crate::model::LEAD.to_owned()],
            kind: crate::model::MessageKind::Message,
            main: true,
            body: "x",
            images: Vec::new(),
            verdict: None,
            author: None,
            thread: None,
        })
        .unwrap();
        assert!(engine.call("dms.setWorkspace", &json!({"id": id, "worktree": false})).await.is_err());
        assert!(engine.call("dms.setModel", &json!({"id": id, "provider": "claude", "model": "haiku"})).await.is_err());
        assert!(engine.call("channels.setFolder", &json!({"id": id, "folder": project})).await.is_err());

        let inherited = engine.call("dms.create", &json!({"projectId": scratch_proj})).await.unwrap();
        assert_ne!(inherited["id"], first["id"]);
        assert_eq!(inherited["model"], faster["model"]);

        // Another project with no direct chats yet inherits from the newest direct chat anywhere.
        let elsewhere = engine.call("dms.create", &json!({"projectId": repo_proj})).await.unwrap();
        assert_ne!(elsewhere["id"], first["id"]);
        assert_eq!(elsewhere["folder"], project.display().to_string());
        assert_eq!(elsewhere["model"], faster["model"]);
    }

    /// Archiving works on both kinds; writing in an archived chat brings it back for both kinds.
    /// A removed chat goes with its messages and its scratch folder.
    #[tokio::test]
    async fn chats_are_archived_brought_back_and_removed() {
        let (scratch, project, engine) = started().await;
        let scratch_proj = project_in(&engine, "Scratch", None).await;
        let first = engine.call("dms.create", &json!({"projectId": scratch_proj, "provider": "claude", "model": "opus"})).await.unwrap()["id"].as_str().unwrap().to_owned();
        engine.store.post(super::written(&first, "r0", "hi", Vec::new())).unwrap();
        let second = engine.call("dms.create", &json!({"projectId": scratch_proj, "provider": "claude", "model": "opus"})).await.unwrap()["id"].as_str().unwrap().to_owned();
        let channel = channel_in(&engine, &project).await;

        let mut events = engine.events();
        engine.call("dms.archive", &json!({"ids": [second, channel]})).await.unwrap();
        // Two chats changed -> broadcasts a snapshot with both archived.
        let heard: Value = serde_json::from_str(&events.try_recv().unwrap()).unwrap();
        assert_eq!(heard["event"], "snapshot");
        assert!(engine.store.channel(&second).unwrap().archived);
        assert!(engine.store.channel(&channel).unwrap().archived);

        // Unarchived it is back; writing in an archived chat brings it back for both kinds.
        engine.call("dms.unarchive", &json!({"ids": [first]})).await.unwrap();
        assert!(!engine.store.channel(&first).unwrap().archived);
        held(&engine.runs).insert(second.clone(), run());
        engine.call("send", &json!({"channelId": second, "body": "one more thing", "queue": true})).await.unwrap();
        assert!(!engine.store.channel(&second).unwrap().archived);
        held(&engine.runs).remove(&second);

        held(&engine.runs).insert(channel.clone(), run());
        engine.call("send", &json!({"channelId": channel, "body": "back again", "queue": true})).await.unwrap();
        assert!(!engine.store.channel(&channel).unwrap().archived);
        held(&engine.runs).remove(&channel);

        // Removed, a chat goes with what it had.
        assert_eq!(engine.store.messages(&second).unwrap().len(), 1);
        engine.call("channels.remove", &json!({"id": second})).await.unwrap();
        assert!(engine.store.channel(&second).is_err());
        assert!(engine.store.messages(&second).unwrap().is_empty());
        assert!(!scratch.path().join("data/scratch").join(&second).exists());
        assert!(engine.call("dms.archive", &json!({})).await.is_err());
    }

    #[test]
    fn a_chat_is_named_by_its_first_line() {
        assert_eq!(super::chat_name("\n  Fix the login page\nIt breaks on Safari.").as_deref(), Some("Fix the login page"));
        assert_eq!(super::chat_name("\n\n  "), None);
        assert_eq!(super::chat_name(&"x".repeat(80)).unwrap().chars().count(), 60);
    }

    #[test]
    fn a_title_is_kept_clean() {
        let title = |given: &str| super::chat_title(given);
        assert_eq!(title("  Compressed   pasted\timage ").as_deref(), Some("Compressed pasted image"));
        assert_eq!(title("\"Compressed pasted image.\"").as_deref(), Some("Compressed pasted image"));
        assert_eq!(title("“Login timeout retries”.").as_deref(), Some("Login timeout retries"));
        assert_eq!(title("'`Fix the parser`'").as_deref(), Some("Fix the parser"));
        assert_eq!(title("**Dark mode toggle**").as_deref(), Some("Dark mode toggle"));
        assert_eq!(title("Loading…").as_deref(), Some("Loading…"));
        assert_eq!(title("Waiting...").as_deref(), Some("Waiting..."));
        assert_eq!(title("\n\nSKU regex\nIt matches three capitals and four digits.").as_deref(), Some("SKU regex"));
        assert_eq!(title("Immagine incollata compressa").as_deref(), Some("Immagine incollata compressa"));
        // Too long, it is cut at a word, without what would hang at the end.
        let long = title("Why the image we pasted into the chat looks so compressed, and what to do").unwrap();
        assert_eq!(long, "Why the image we pasted into the chat looks so");
        assert!(long.chars().count() <= 50);
        assert_eq!(title(&"x".repeat(80)).unwrap().chars().count(), 50);
        assert_eq!(title(&format!("{}, and then", "a".repeat(49))).as_deref(), Some("a".repeat(49).as_str()));
        for empty in ["", "  \n ", "\"\"", ".", "“ ”"] {
            assert_eq!(title(empty), None, "{empty:?}");
        }
    }

    /// A DM's agent names its chat once, over its bridge, and everyone is told; a name the person gave stays, before
    /// and after; a channel's lead may not name its channel.
    #[tokio::test]
    async fn a_dms_agent_names_its_chat_once_and_a_persons_name_stays() {
        use crate::mcp::{BridgeRequest, BridgeResponse};
        let (_scratch, project, engine) = started().await;
        let grant = |id: &str| {
            let stored = engine.store.channel(id).unwrap();
            let settings = engine.settings().unwrap();
            let context = engine.context(stored, project.clone(), &settings, "r1".to_owned());
            super::BridgeGrant { context, cancel: Default::default(), subagent_seq: Default::default(), peer_chain: Default::default() }
        };
        let name = |title: &str| BridgeRequest::NameChat { token: "t".to_owned(), title: title.to_owned() };
        let named = |id: &str| engine.store.channel(id).unwrap().name;
        // A chat written in, as `send` does it, its turn yet to run.
        let written = |id: String, body: &'static str| {
            let engine = engine.clone();
            async move {
                held(&engine.runs).insert(id.clone(), run());
                engine.call("send", &json!({"channelId": id, "body": body, "queue": true})).await.unwrap();
                held(&engine.runs).remove(&id);
            }
        };
        let first = "1. it looks super compressed here the image we pasted\n2. and the send button sits too low";

        let scratch_proj = project_in(&engine, "Scratch", None).await;
        let dm = engine.call("dms.create", &json!({"projectId": scratch_proj, "provider": "claude", "model": "opus"})).await.unwrap()["id"].as_str().unwrap().to_owned();
        written(dm.clone(), first).await;
        assert_eq!(named(&dm), "1. it looks super compressed here the image we pasted");
        let mut events = engine.events();
        let BridgeResponse { ok, text, .. } = engine.bridge_call(grant(&dm), name("\"Compressed pasted image.\"")).await;
        assert!(ok, "{text}");
        assert_eq!(named(&dm), "Compressed pasted image");
        let heard: Value = serde_json::from_str(&events.try_recv().unwrap()).unwrap();
        assert_eq!((heard["event"].as_str(), heard["data"]["id"].as_str(), heard["data"]["name"].as_str()), (Some("channel"), Some(dm.as_str()), Some("Compressed pasted image")));
        // Once: a second title changes nothing, and says so calmly.
        let again = engine.bridge_call(grant(&dm), name("Send button placement")).await;
        assert!(again.ok && again.text.contains("already named Compressed pasted image"), "{}", again.text);
        assert_eq!(named(&dm), "Compressed pasted image");
        // A title with no words is refused.
        assert!(!engine.bridge_call(grant(&dm), name(" \"\" ")).await.ok);

        // Renamed by the person before the agent names it, the chat keeps the person's name.
        let renamed = engine.call("dms.create", &json!({"projectId": scratch_proj, "provider": "claude", "model": "opus"})).await.unwrap()["id"].as_str().unwrap().to_owned();
        written(renamed.clone(), "Why does the build take so long on CI?").await;
        engine.call("channels.rename", &json!({"id": renamed, "name": "CI speed"})).await.unwrap();
        assert!(engine.bridge_call(grant(&renamed), name("Slow CI builds")).await.ok);
        assert_eq!(named(&renamed), "CI speed");
        // And after: the person's rename of what the agent named holds too.
        engine.call("channels.rename", &json!({"id": dm, "name": "Image quality"})).await.unwrap();
        engine.bridge_call(grant(&dm), name("Compressed pasted image")).await;
        assert_eq!(named(&dm), "Image quality");

        // A chat whose first message was only a picture is still "New chat" until its agent names it.
        let pictured = engine.call("dms.create", &json!({"projectId": scratch_proj, "provider": "claude", "model": "opus"})).await.unwrap()["id"].as_str().unwrap().to_owned();
        engine.store.post(super::written(&pictured, "r1", "", Vec::new())).unwrap();
        assert_eq!(named(&pictured), super::NEW_CHAT);
        engine.bridge_call(grant(&pictured), name("Screenshot of the login page")).await;
        assert_eq!(named(&pictured), "Screenshot of the login page");

        // A team chat is also named by its first message, and its lead may name it once, never over a person's rename.
        let channel = channel_in(&engine, &project).await;
        assert_eq!(named(&channel), super::NEW_CHAT);
        written(channel.clone(), "Refactor auth middleware").await;
        assert_eq!(named(&channel), "Refactor auth middleware");
        let named_by_lead = engine.bridge_call(grant(&channel), name("Auth middleware cleanup")).await;
        assert!(named_by_lead.ok, "{}", named_by_lead.text);
        assert_eq!(named(&channel), "Auth middleware cleanup");
        let second_try = engine.bridge_call(grant(&channel), name("Another name")).await;
        assert!(second_try.ok && second_try.text.contains("already named Auth middleware cleanup"), "{}", second_try.text);
        assert_eq!(named(&channel), "Auth middleware cleanup");
    }

    #[tokio::test]
    async fn context_usage_tracks_session_and_compact_requires_session() {
        let (_scratch, project, engine) = started().await;
        let id = channel_in(&engine, &project).await;
        let snap = engine.call("snapshot", &json!({})).await.unwrap();
        let lead_provider: ProviderId = serde_json::from_value(snap["team"]["agents"][0]["provider"].clone()).unwrap();
        let lead_model = snap["team"]["agents"][0]["model"].as_str().unwrap().to_owned();

        // Snapshot populates initial lead context with a positive window and no session yet.
        let initial = &snap["channels"][0]["context"];
        assert!(initial["window"].as_u64().unwrap() > 0);
        assert_eq!(initial["used"], 0);
        assert_eq!(initial["hasSession"], false);

        // Compacting without an active lead session fails cleanly.
        assert!(engine.call("channels.compact", &json!({"id": id})).await.is_err());

        // Simulate an active lead session with live context usage.
        engine.store.set_session(&id, crate::model::LEAD, lead_provider, Some("sess-1"), "m", "").unwrap();
        engine.record_lead_usage(
            &id,
            &crate::model::Agent {
                handle: crate::model::LEAD.to_owned(),
                role: crate::model::Role::Lead,
                name: "Lead".to_owned(),
                provider: lead_provider,
                model: lead_model,
                effort: DEFAULT.to_owned(),
                fast: false,
            },
            crate::providers::TurnUsage { context_tokens: 42_000, cached_tokens: 38_000, context_window: Some(200_000) },
        );

        let snap2 = engine.call("snapshot", &json!({})).await.unwrap();
        assert_eq!(snap2["channels"][0]["context"]["used"], 42_000);
        assert_eq!(snap2["channels"][0]["context"]["cached"], 38_000);
        assert_eq!(snap2["channels"][0]["context"]["hasSession"], true);

        // Saved theme is readable immediately on startup for flash-free host window chrome.
        assert_eq!(engine.initial_theme(), crate::model::Theme::System);
        engine.call("settings.set", &json!({"theme": "dark"})).await.unwrap();
        assert_eq!(engine.initial_theme(), crate::model::Theme::Dark);

        // Settings saved with legacy `dmModels` still load cleanly.
        let loaded: crate::model::Settings = serde_json::from_value(json!({
            "userName": "Ada",
            "dmModels": [{"provider": "claude", "model": "opus", "effort": "default", "fast": false}]
        }))
        .unwrap();
        assert_eq!(loaded.user_name, "Ada");
    }

    /// A paired computer sees where this computer's updater stands and asks its window to act; with no window that
    /// reported one, it is told to open Umbratic there.
    #[tokio::test]
    async fn a_window_reports_its_updater_and_hears_what_is_asked() {
        let (_scratch, _project, engine) = started().await;
        assert!(engine.call("updates.get", &json!({})).await.unwrap().is_null());
        assert!(engine.call("updates.ask", &json!({"do": "check"})).await.is_err());
        let mut events = engine.events();
        let state = json!({"build": {"version": "0.3.10"}, "native": {"status": "idle"}});
        engine.call("updates.report", &json!({"state": state})).await.unwrap();
        let heard: Value = serde_json::from_str(&events.try_recv().unwrap()).unwrap();
        assert_eq!((heard["event"].as_str(), &heard["data"]), (Some("updatestate"), &state));
        assert_eq!(engine.call("updates.get", &json!({})).await.unwrap(), state);
        engine.call("updates.ask", &json!({"do": "prepare"})).await.unwrap();
        let asked: Value = serde_json::from_str(&events.try_recv().unwrap()).unwrap();
        assert_eq!((asked["event"].as_str(), &asked["data"]), (Some("updateasked"), &json!({"do": "prepare"})));
        assert!(engine.call("updates.ask", &json!({"do": "rm"})).await.is_err());
    }

    /// What opens with the handle of a DM's subagent at work is that subagent's to read, once; anything else is the
    /// agent's.
    #[tokio::test]
    async fn a_message_that_opens_with_a_working_subagents_handle_is_for_it() {
        let (_scratch, _project, engine) = started().await;
        let proj = project_in(&engine, "Scratch", None).await;
        let id = engine.call("dms.create", &json!({"projectId": proj, "provider": "claude", "model": "opus"})).await.unwrap()["id"].as_str().unwrap().to_owned();
        let mut at_work = run();
        at_work.asked = [("subagent-1".to_owned(), Vec::new())].into();
        held(&engine.runs).insert(id.clone(), at_work);

        let to_it = engine.send(&id, "@Subagent-1, use blue instead", &[], None, None).unwrap();
        assert_eq!(to_it.to, ["subagent-1"]);
        assert!(to_it.main);
        // One that is not at work, and one that is only spoken of, leave the message with the agent.
        assert_eq!(engine.send(&id, "@subagent-2 use red", &[], None, None).unwrap().to, ["lead"]);
        assert_eq!(engine.send(&id, "What is @subagent-1 doing?", &[], None, None).unwrap().to, ["lead"]);
        assert_eq!(held(&engine.runs)[&id].waiting.len(), 2);

        // Another run's subagent of the same name reads nothing of it.
        assert!(engine.asked(&id, "r0", "subagent-1").is_empty());
        let read = engine.asked(&id, "r1", "subagent-1");
        assert_eq!(read.iter().map(|(body, _)| body.as_str()).collect::<Vec<_>>(), ["@Subagent-1, use blue instead"]);
        // With nothing more to read it stops listening: the next one is the agent's.
        assert!(engine.asked(&id, "r1", "subagent-1").is_empty());
        assert_eq!(engine.send(&id, "@subagent-1 and add a test", &[], None, None).unwrap().to, ["lead"]);
        assert_eq!(held(&engine.runs)[&id].waiting.len(), 3);
    }

    /// A DM's changes are for the branch its folder is on. Found on another than the card names, the folder is
    /// asked about again with that branch named, and applying leaves it on that branch. A channel has no card.
    #[tokio::test]
    async fn changes_go_to_the_branch_the_folder_is_on() {
        use crate::model::{ChannelKind, Landing, LandingStatus, Seat};

        let (_scratch, project, engine) = started().await;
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
        git(&["checkout", "-b", "umbratic/general"]).await;
        std::fs::write(project.join("notes.txt"), "Notes\nhello\n").unwrap();
        git(&["commit", "--no-verify", "-am", "work"]).await;
        git(&["checkout", "-b", "feature/next", "main"]).await;

        let channel = channel_in(&engine, &project).await;
        let proj_id = engine.store.channel(&channel).unwrap().project_id;
        let refused = engine.call("channels.land", &json!({"id": channel, "action": "apply"})).await.unwrap_err();
        assert_eq!(refused, "A channel's changes land as each task is done.");
        let seat = Seat { provider: ProviderId::Claude, model: "opus".to_owned(), effort: "default".to_owned(), fast: false };
        let id = engine.store.add_channel(&proj_id, ChannelKind::Dm, super::NEW_CHAT, Some(&project.to_string_lossy()), Some(&seat), true).unwrap().id;
        engine.store.set_channel_git(&id, "umbratic/general", "main", &main).unwrap();
        let landing = Landing {
            status: LandingStatus::Ready,
            run_id: "r1".to_owned(),
            branch: "umbratic/general".to_owned(),
            base_branch: "main".to_owned(),
            remote_label: None,
            files_changed: 1,
            insertions: 1,
            deletions: 0,
            error: None,
        };
        engine.store.set_channel_landing(&id, Some(&landing)).unwrap();

        let asked = engine.call("channels.land", &json!({"id": id, "action": "apply"})).await.unwrap();
        assert_eq!(asked["landing"]["status"], "ready");
        assert_eq!(asked["landing"]["baseBranch"], "feature/next");
        assert_eq!(asked["landing"]["error"], "Your folder is on feature/next now, not on main.");
        assert_eq!(std::fs::read_to_string(project.join("notes.txt")).unwrap(), "Notes\n");

        let applied = engine.call("channels.land", &json!({"id": id, "action": "apply"})).await.unwrap();
        assert_eq!(applied["landing"]["status"], "appliedLocal");
        assert_eq!(applied["landing"]["baseBranch"], "feature/next");
        assert_eq!(applied["landing"]["error"], Value::Null);
        assert_eq!(std::fs::read_to_string(project.join("notes.txt")).unwrap(), "Notes\nhello\n");
        assert_eq!(git(&["symbolic-ref", "--short", "HEAD"]).await, "feature/next");
        assert_eq!(git(&["rev-parse", "main"]).await, main);
        assert_eq!(engine.store.channel(&id).unwrap().base_branch.as_deref(), Some("feature/next"));
    }

    /// `channels.git` reads the branch a DM's folder is on with local git alone: its uncommitted changes, the commits
    /// no remote has, and those the default branch lacks. A chat without a folder, or a folder that is no repository,
    /// has none.
    #[tokio::test]
    async fn the_git_state_of_a_chat_folder() {
        use crate::model::{ChannelKind, Seat};

        let (scratch, project, engine) = started().await;
        let paths = engine.paths();
        let git = |dir: std::path::PathBuf, args: &'static [&'static str]| async move {
            let out = paths.git(&dir, args).await.unwrap();
            assert!(out.success, "git {args:?}: {}", out.stderr);
        };
        let seat = Seat { provider: ProviderId::Claude, model: "opus".to_owned(), effort: "default".to_owned(), fast: false };
        let proj_id = project_in(&engine, "Git", Some(&project)).await;
        let dm = engine.store.add_channel(&proj_id, ChannelKind::Dm, super::NEW_CHAT, Some(&project.to_string_lossy()), Some(&seat), false).unwrap().id;
        assert_eq!(engine.call("channels.git", &json!({"id": dm})).await.unwrap(), Value::Null);
        let loose = engine.store.add_channel(&proj_id, ChannelKind::Dm, super::NEW_CHAT, None, Some(&seat), false).unwrap().id;
        assert_eq!(engine.call("channels.git", &json!({"id": loose})).await.unwrap(), Value::Null);

        let remote = scratch.path().join("remote.git");
        std::fs::create_dir_all(&remote).unwrap();
        git(remote.clone(), &["init", "--bare", "-b", "main"]).await;
        git(project.clone(), &["init", "-b", "main"]).await;
        git(project.clone(), &["config", "user.name", "Tester"]).await;
        git(project.clone(), &["config", "user.email", "tester@example.com"]).await;
        std::fs::write(project.join("notes.txt"), "Notes\n").unwrap();
        git(project.clone(), &["add", "."]).await;
        git(project.clone(), &["commit", "--no-verify", "-m", "initial"]).await;
        let state = engine.call("channels.git", &json!({"id": dm})).await.unwrap();
        assert_eq!(state, json!({"branch": "main", "base": null, "dirty": false, "ahead": 0, "unmerged": 0, "remote": false}));

        paths.git(&project, &["remote", "add", "origin", &remote.to_string_lossy()]).await.unwrap();
        git(project.clone(), &["push", "-u", "origin", "main"]).await;
        git(project.clone(), &["checkout", "-b", "feature/x"]).await;
        std::fs::write(project.join("notes.txt"), "Notes\nhello\n").unwrap();
        git(project.clone(), &["commit", "--no-verify", "-am", "work"]).await;
        std::fs::write(project.join("draft.txt"), "draft\n").unwrap();
        let state = engine.call("channels.git", &json!({"id": dm})).await.unwrap();
        assert_eq!(state, json!({"branch": "feature/x", "base": "main", "dirty": true, "ahead": 1, "unmerged": 1, "remote": true}));

        // Pushed, it has nothing more to push; the default branch still lacks its commit. A checkout an agent keeps
        // inside the folder is no change to commit.
        std::fs::remove_file(project.join("draft.txt")).unwrap();
        std::fs::create_dir_all(project.join(".claude/worktrees/agent-1")).unwrap();
        std::fs::write(project.join(".claude/worktrees/agent-1/notes.txt"), "Notes\n").unwrap();
        git(project.clone(), &["push", "-u", "origin", "feature/x"]).await;
        let state = engine.call("channels.git", &json!({"id": dm})).await.unwrap();
        assert_eq!(state, json!({"branch": "feature/x", "base": "main", "dirty": false, "ahead": 0, "unmerged": 1, "remote": true}));
    }

    /// What the person writes while a channel's lead is at work is what the lead reads next, with who wrote it and
    /// where; a person's message makes a turn that answers them.
    #[tokio::test]
    async fn a_message_written_while_the_lead_works_is_read_next() {
        let (_scratch, project, engine) = started().await;
        let id = channel_in(&engine, &project).await;
        held(&engine.runs).insert(id.clone(), run());

        engine.send(&id, "use blue", &[], None, None).unwrap();
        let left = engine.finish(&id);
        assert_eq!(left.iter().map(|item| (item.text.as_str(), item.person)).collect::<Vec<_>>(), [("You (in use blue): use blue", true)]);
        // Read, the run ends with nothing left.
        assert!(engine.finish(&id).is_empty());
        assert!(!held(&engine.runs).contains_key(&id));
        // No thread takes a message for a task that is not there.
        assert_eq!(engine.send(&id, "use red", &[], Some("7"), None).unwrap_err(), "There is no task 7 in this channel.");
    }

    /// While the lead works, a message steers it or waits for its answer as the `queueMessages` setting says, unless
    /// the message itself says which with `queue`.
    #[tokio::test]
    async fn a_message_can_say_whether_it_waits_for_the_answer_or_steers() {
        let (_scratch, project, engine) = started().await;
        let id = channel_in(&engine, &project).await;
        let steering = std::sync::Arc::new(crate::providers::Steering::default());
        let mut reading = steering.open();
        let mut at_work = run();
        at_work.live = Some(steering.clone());
        held(&engine.runs).insert(id.clone(), at_work);
        let waiting = |engine: &Engine| held(&engine.runs)[&id].waiting.iter().map(|item| item.text.clone()).collect::<Vec<_>>();

        // Steering is the setting at first: without `queue` the running lead reads it as it works.
        engine.call("send", &json!({"channelId": id, "body": "use blue"})).await.unwrap();
        assert!(reading.try_recv().is_ok());
        assert!(waiting(&engine).is_empty());
        // With `queue: true` it waits for the run's answer.
        engine.call("send", &json!({"channelId": id, "body": "then red", "queue": true})).await.unwrap();
        assert!(reading.try_recv().is_err());
        assert_eq!(waiting(&engine), ["You (in use blue): then red"]);

        // With messages queued by the setting, `queue: false` still steers, and no `queue` waits.
        engine.call("settings.set", &json!({"queueMessages": true})).await.unwrap();
        engine.call("send", &json!({"channelId": id, "body": "and green", "queue": false})).await.unwrap();
        assert!(reading.try_recv().is_ok());
        assert_eq!(waiting(&engine).len(), 1);
        engine.call("send", &json!({"channelId": id, "body": "last, grey", "queue": null})).await.unwrap();
        assert!(reading.try_recv().is_err());
        assert_eq!(waiting(&engine), ["You (in use blue): then red", "You (in use blue): last, grey"]);
        // The channel names those that wait, those written to the lead as it works, and once taken they are read.
        let ids = message_ids(&engine, &id);
        let channel = engine.single_channel(&id).unwrap();
        assert_eq!(channel.queued, [ids[1].clone(), ids[3].clone()]);
        assert_eq!(channel.sent, [ids[0].clone(), ids[2].clone()]);
        assert!(channel.read.is_empty());
        engine.finish(&id);
        let channel = engine.single_channel(&id).unwrap();
        assert!(channel.queued.is_empty());
        assert_eq!(channel.read, [ids[1].clone(), ids[3].clone()]);
        // The CLI says it read the prompt it was started with, then the first written to it.
        let read_one = json!({"type": "user", "isReplay": true});
        steering.hears(&read_one);
        steering.hears(&read_one);
        let channel = engine.single_channel(&id).unwrap();
        assert_eq!(channel.sent, [ids[2].clone()]);
        assert_eq!(channel.read, [ids[1].clone(), ids[3].clone(), ids[0].clone()]);

        let refused = engine.call("send", &json!({"channelId": id, "body": "x", "queue": "yes"})).await.unwrap_err();
        assert_eq!(refused, "That `queue` value is not the right shape.");
    }

    /// The ids of the person's messages in a channel, oldest first.
    fn message_ids(engine: &Engine, id: &str) -> Vec<String> {
        let opened = engine.store.open_channel_since(id, super::CURRENT, true, false, None, None).unwrap();
        opened.messages.iter().filter(|message| message.from == super::USER).map(|message| message.id.clone()).collect()
    }

    /// Send now writes what waits to a lead whose CLI reads as it works, in order; one that cannot be written to
    /// stays queued.
    #[tokio::test]
    async fn send_now_writes_what_waits_to_a_lead_that_reads_as_it_works() {
        let (_scratch, project, engine) = started().await;
        let id = channel_in(&engine, &project).await;
        let steering = std::sync::Arc::new(crate::providers::Steering::default());
        let mut reading = steering.open();
        let mut at_work = run();
        at_work.live = Some(steering.clone());
        held(&engine.runs).insert(id.clone(), at_work);
        for body in ["first", "second"] {
            engine.call("send", &json!({"channelId": id, "body": body, "queue": true})).await.unwrap();
        }
        let ids = message_ids(&engine, &id);
        assert!(engine.single_channel(&id).unwrap().send_now);

        engine.call("send.now", &json!({"channelId": id})).await.unwrap();
        let line = |reading: &mut tokio::sync::mpsc::UnboundedReceiver<String>| {
            let line: Value = serde_json::from_str(reading.try_recv().unwrap().trim()).unwrap();
            line["message"]["content"][0]["text"].as_str().unwrap().to_owned()
        };
        assert_eq!(line(&mut reading), "You (in first): first");
        assert_eq!(line(&mut reading), "You (in first): second");
        let channel = engine.single_channel(&id).unwrap();
        assert!(channel.queued.is_empty() && !channel.send_now);
        assert_eq!(channel.sent, ids);

        // A CLI that has answered is written to no more: what waits stays for the next turn.
        steering.hears(&json!({"type": "result", "result": "Done."}));
        engine.call("send", &json!({"channelId": id, "body": "third", "queue": true})).await.unwrap();
        engine.call("send.now", &json!({"channelId": id})).await.unwrap();
        assert!(reading.try_recv().is_err());
        assert_eq!(engine.single_channel(&id).unwrap().queued.len(), 1);
    }

    /// Send now ends the turn under way of a lead that cannot be written to once it has a session to resume, and
    /// arms an immediate interrupt when called before the first turn reports its session. Steering on a non-live CLI
    /// interrupts the turn as well, and unread steered messages on a live CLI can also be interrupted.
    #[tokio::test]
    async fn send_now_ends_a_turn_that_goes_on_in_its_session() {
        let (_scratch, project, engine) = started().await;
        let id = channel_in(&engine, &project).await;
        let at_work = run();
        let interrupt = at_work.interrupt.clone();
        held(&engine.runs).insert(id.clone(), at_work);
        engine.call("send", &json!({"channelId": id, "body": "now this", "queue": true})).await.unwrap();
        let notified = interrupt.notified();
        tokio::pin!(notified);
        notified.as_mut().enable();

        // Even before the first turn reports its session, Send now is offered and arms interrupt_when_ready.
        assert!(engine.single_channel(&id).unwrap().send_now);
        engine.call("send.now", &json!({"channelId": id})).await.unwrap();
        assert!(tokio::time::timeout(Duration::from_millis(50), notified.as_mut()).await.is_err());
        assert!(held(&engine.runs)[&id].interrupt_when_ready);

        // As soon as the session is known (`resumes = true`), the armed interrupt fires automatically.
        let stored = engine.store.channel(&id).unwrap();
        let settings = engine.settings().unwrap();
        let ctx = engine.context(stored, project.clone(), &settings, "r1".to_owned());
        engine.resumes(&ctx, true);
        tokio::time::timeout(Duration::from_secs(1), notified).await.unwrap();
        assert!(!held(&engine.runs)[&id].interrupt_when_ready);
        // What waits stays for the turn that starts next.
        assert_eq!(engine.single_channel(&id).unwrap().queued.len(), 1);

        // Steering on a non-live CLI interrupts immediately once a session is resumable, and stays in `sent` (never
        // flashing in `queued` or showing the queued bar).
        let notified2 = interrupt.notified();
        tokio::pin!(notified2);
        notified2.as_mut().enable();
        engine.call("send", &json!({"channelId": id, "body": "steer now", "queue": false})).await.unwrap();
        tokio::time::timeout(Duration::from_secs(1), notified2).await.unwrap();
        let ids = message_ids(&engine, &id);
        let after_steer = engine.single_channel(&id).unwrap();
        assert_eq!(after_steer.queued, [ids[0].clone()]);
        assert_eq!(after_steer.sent, [ids[1].clone()]);

        // Cancelling a pending message removes it and deletes its chat row, returning its body.
        let removed = engine.call("send.cancel", &json!({"channelId": id, "messageId": ids[1]})).await.unwrap();
        assert_eq!(removed, json!("steer now"));
        assert_eq!(engine.single_channel(&id).unwrap().queued, [ids[0].clone()]);
        assert!(engine.single_channel(&id).unwrap().sent.is_empty());
        assert_eq!(message_ids(&engine, &id), [ids[0].clone()]);
    }

    /// On a live CLI (Claude), an unread steered message can still be interrupted with `send.now`.
    #[tokio::test]
    async fn send_now_interrupts_unread_steered_message_on_live_cli() {
        let (_scratch, project, engine) = started().await;
        let id = channel_in(&engine, &project).await;
        let steering = std::sync::Arc::new(crate::providers::Steering::default());
        let _reading = steering.open();
        let mut at_work = run();
        at_work.live = Some(steering.clone());
        at_work.resumes = true;
        let interrupt = at_work.interrupt.clone();
        held(&engine.runs).insert(id.clone(), at_work);

        engine.call("send", &json!({"channelId": id, "body": "pivot now", "queue": false})).await.unwrap();
        let channel = engine.single_channel(&id).unwrap();
        assert!(channel.queued.is_empty());
        assert_eq!(channel.sent.len(), 1);
        assert!(channel.send_now);

        let notified = interrupt.notified();
        tokio::pin!(notified);
        notified.as_mut().enable();
        engine.call("send.now", &json!({"channelId": id})).await.unwrap();
        tokio::time::timeout(Duration::from_secs(1), notified).await.unwrap();
    }

    /// A brand-new install opens on `general`, a channel with no folder, made once: not again on the next launch,
    /// nor after the person removed it. An engine whose start does not ask (as every test's) begins empty.
    #[tokio::test]
    async fn a_brand_new_install_starts_with_general_once() {
        let scratch = tempfile::tempdir().unwrap();
        let data = scratch.path().join("data");
        let engine = Engine::start(&data, false).unwrap();
        assert!(engine.call("snapshot", &json!({})).await.unwrap()["channels"].as_array().unwrap().is_empty());
        engine.add_first_channel().unwrap();
        let snap = engine.call("snapshot", &json!({})).await.unwrap();
        let channels = snap["channels"].as_array().unwrap();
        let projects = snap["projects"].as_array().unwrap();
        assert_eq!(projects.len(), 1);
        assert_eq!((&projects[0]["name"], &projects[0]["folder"]), (&json!("Default"), &Value::Null));
        assert_eq!(snap["freshStart"], json!(false));
        assert_eq!(channels.len(), 1);
        assert_eq!((&channels[0]["name"], &channels[0]["kind"], &channels[0]["folder"], &channels[0]["projectId"]), (&json!(super::NEW_CHAT), &json!("channel"), &Value::Null, &projects[0]["id"]));
        let id = channels[0]["id"].as_str().unwrap().to_owned();
        engine.add_first_channel().unwrap();
        assert_eq!(engine.call("snapshot", &json!({})).await.unwrap()["channels"].as_array().unwrap().len(), 1);
        engine.shutdown();
        drop(engine);

        let again = Engine::start(&data, false).unwrap();
        again.add_first_channel().unwrap();
        assert_eq!(again.call("snapshot", &json!({})).await.unwrap()["channels"].as_array().unwrap().len(), 1);
        again.call("channels.remove", &json!({"id": id})).await.unwrap();
        again.shutdown();
        drop(again);

        let after = Engine::start(&data, false).unwrap();
        after.add_first_channel().unwrap();
        assert!(after.call("snapshot", &json!({})).await.unwrap()["channels"].as_array().unwrap().is_empty());
    }

    #[tokio::test]
    async fn agents_read_and_write_project_notes_when_asked() {
        let (_scratch, _project, engine) = started().await;
        let pid = project_in(&engine, "NotesProj", None).await;
        let chat = engine.call("channels.create", &json!({"projectId": pid})).await.unwrap();
        let cid = chat["id"].as_str().unwrap().to_owned();

        assert!(engine.agent_reads_notes(&cid).unwrap().contains("empty"));
        assert_eq!(engine.agent_writes_notes(&cid, "# Rules\n- Keep tests fast.", false).unwrap(), "Updated the project's Notes.");
        assert_eq!(engine.agent_reads_notes(&cid).unwrap(), "# Rules\n- Keep tests fast.");
        assert_eq!(engine.agent_writes_notes(&cid, "- Use Default project.", true).unwrap(), "Updated the project's Notes.");
        assert_eq!(engine.agent_reads_notes(&cid).unwrap(), "# Rules\n- Keep tests fast.\n\n- Use Default project.");
        assert!(engine.agent_writes_notes(&cid, &"x".repeat(super::MOST_NOTES + 1), false).is_err());
        assert_eq!(engine.agent_writes_notes(&cid, "", false).unwrap(), "Cleared the project's Notes.");
        assert_eq!(engine.store.project(&pid).unwrap().notes, "");
    }

    #[tokio::test]
    async fn app_reset_wipes_old_data_and_creates_default_project() {
        let scratch = tempfile::tempdir().unwrap();
        let data = scratch.path().join("data");
        let engine = Engine::start(&data, false).unwrap();
        let old_proj = project_in(&engine, "OldProject", None).await;
        let _old_chat = engine.call("channels.create", &json!({"projectId": old_proj})).await.unwrap();
        engine.call("skills.save", &json!({"name": "demo-skill", "description": "Demo", "body": "Steps"})).await.unwrap();
        engine.call("environments.add", &json!({"ssh": "ada@box.example", "name": "Box"})).await.unwrap();
        std::fs::create_dir_all(data.join("backups")).unwrap();
        std::fs::write(data.join("backups/old.sqlite"), b"old").unwrap();
        // Simulate an upgraded database awaiting the 0.5.1 clean-slate confirmation.
        engine.store.set_setting("fresh_start_0_5_1", "due").unwrap();
        engine.store.invalidate_snapshot_for_test();
        assert_eq!(engine.call("snapshot", &json!({})).await.unwrap()["freshStart"], json!(true));

        let reset_project = engine.call("app.reset", &json!({})).await.unwrap();
        assert_eq!(reset_project["name"], "Default");
        assert_eq!(reset_project["folder"], Value::Null);

        let snap = engine.call("snapshot", &json!({})).await.unwrap();
        assert_eq!(snap["freshStart"], json!(false));
        let projects = snap["projects"].as_array().unwrap();
        assert_eq!(projects.len(), 1);
        assert_eq!(projects[0]["name"], "Default");
        assert_eq!(projects[0]["folder"], Value::Null);
        let channels = snap["channels"].as_array().unwrap();
        assert_eq!(channels.len(), 1);
        assert_eq!(channels[0]["projectId"], projects[0]["id"]);
        assert!(engine.call("skills.list", &json!({})).await.unwrap().as_array().unwrap().is_empty());
        assert!(engine.call("environments.list", &json!({})).await.unwrap().as_array().unwrap().is_empty());
        assert!(!data.join("backups").exists());
    }

    /// The orphan sweep that runs after the engine listens never takes the folders of a channel made since it started.
    #[tokio::test]
    async fn the_background_sweep_keeps_a_channel_made_after_start() {
        let (scratch, _project, engine) = started().await;
        let proj = project_in(&engine, "notes", None).await;
        let made = engine.call("channels.create", &json!({"projectId": proj})).await.unwrap();
        let id = made["id"].as_str().unwrap();
        let folder = scratch.path().join("data").join("scratch").join(id);
        assert!(folder.is_dir());
        assert_eq!(engine.clean_up_in_background().await.unwrap(), 0);
        assert!(folder.is_dir());
    }

    /// Images pasted into a draft are kept with the channel without a snapshot going out; the snapshot names the
    /// channels that have some, and the images are read on their own.
    #[tokio::test]
    async fn draft_images_are_kept_and_read_without_a_snapshot() {
        let (_scratch, project, engine) = started().await;
        let id = channel_in(&engine, &project).await;
        assert_eq!(engine.call("snapshot", &json!({})).await.unwrap()["draftImages"], json!([]));
        let mut events = engine.events();
        let png = format!("data:image/png;base64,{}", crate::store::encode_base64(b"\x89PNG\r\n\x1a\nhi"));

        let kept = engine.call("channels.setDraftImages", &json!({"id": id, "images": [{"uri": png}]})).await.unwrap();
        assert_eq!(kept, Value::Null);
        assert!(events.try_recv().is_err(), "keeping draft images should not broadcast anything");
        let snap = engine.call("snapshot", &json!({})).await.unwrap();
        assert_eq!(snap["draftImages"], json!([id]));
        assert!(!snap.to_string().contains("base64"), "the snapshot carries no image data");
        let read = engine.call("channels.draftImages", &json!({"id": id})).await.unwrap();
        assert_eq!(read, json!([{"uri": png, "mediaType": "image/png"}]));

        // The person's message takes them with the draft (written while a run is at work, so no CLI starts).
        held(&engine.runs).insert(id.clone(), run());
        engine.call("send", &json!({"channelId": id, "body": "look"})).await.unwrap();
        assert_eq!(engine.call("snapshot", &json!({})).await.unwrap()["draftImages"], json!([]));
        assert_eq!(engine.call("channels.draftImages", &json!({"id": id})).await.unwrap(), json!([]));

        engine.call("channels.setDraftImages", &json!({"id": id, "images": [{"uri": png, "mediaType": "image/png"}]})).await.unwrap();
        engine.call("channels.setDraftImages", &json!({"id": id, "images": []})).await.unwrap();
        assert_eq!(engine.call("snapshot", &json!({})).await.unwrap()["draftImages"], json!([]));
        assert_eq!(engine.call("channels.draftImages", &json!({"id": id})).await.unwrap(), json!([]));
        let refused = engine.call("channels.setDraftImages", &json!({"id": id})).await.unwrap_err();
        assert_eq!(refused, "The request is missing `images`.");
    }

    /// A channel's lead starts a fresh session only when its CLI or model changed, not when its context is nearly full;
    /// its brief then names the channel's open tasks.
    #[tokio::test]
    async fn a_lead_starts_fresh_only_when_its_seat_changes() {
        let (_scratch, project, engine) = started().await;
        let id = channel_in(&engine, &project).await;
        let settings = engine.settings().unwrap();
        let context = engine.context(engine.store.channel(&id).unwrap(), project.clone(), &settings, "r1".into());
        let lead = context.team[0].clone();
        let kept = || engine.store.session(&id, LEAD, lead.provider).unwrap().is_some();
        let used = |used: u64, window: u64| {
            let usage = ContextUsage { used, window, cached: 0, compacting: false, has_session: true };
            held(&engine.contexts).insert(id.clone(), KeptContext { provider: lead.provider, model: lead.model.clone(), usage });
        };

        // Nearly full context does NOT restart the session.
        engine.store.set_session(&id, LEAD, lead.provider, Some("s1"), &lead.model, "").unwrap();
        used(950, 1000);
        engine.fresh_lead(&context);
        assert!(kept());
        used(950_000, 1_000_000);
        engine.fresh_lead(&context);
        assert!(kept());

        // Changing the lead's model DOES restart the session.
        engine.store.set_session(&id, LEAD, lead.provider, Some("s2"), "another-model", "").unwrap();
        used(10, 1000);
        engine.fresh_lead(&context);
        assert!(!kept());
        assert_eq!(held(&engine.contexts)[&id].usage.used, 0);

        // Changing the lead's CLI DOES restart the session.
        let other_cli = if lead.provider == ProviderId::Claude { ProviderId::Codex } else { ProviderId::Claude };
        engine.store.set_session(&id, LEAD, other_cli, Some("s3"), "m", "").unwrap();
        engine.fresh_lead(&context);
        assert!(engine.store.session(&id, LEAD, other_cli).unwrap().is_none());

        engine.store.add_task(&id, "worker-1", "Fix login", true, "Fix the login.", &Author::from(&lead), 0, &[]).unwrap();
        engine.store.set_task_status(&id, "1", crate::model::TaskStatus::Working).unwrap();
        let brief = engine.lead_brief(&context, &project);
        assert!(brief.contains("Open tasks:\n- task 1 'Fix login': worker-1, working"), "{brief}");
    }

    /// A channel's team works in its own worktree, and `files.read` reads there once it exists, else the folder.
    #[tokio::test]
    async fn files_are_read_from_the_teams_worktree_once_it_has_one() {
        let (scratch, project, engine) = started().await;
        std::fs::write(project.join("note.txt"), "host copy\n").unwrap();
        let id = channel_in(&engine, &project).await;
        let host = engine.call("files.read", &json!({"channelId": id, "path": "note.txt"})).await.unwrap();
        assert_eq!(host["content"], "host copy\n");
        let loose_proj = project_in(&engine, "ideas", None).await;
        let loose = engine.call("channels.create", &json!({"projectId": loose_proj})).await.unwrap();
        std::fs::write(scratch.path().join("data/scratch").join(loose["id"].as_str().unwrap()).join("idea.md"), "idea\n").unwrap();
        let idea = engine.call("files.read", &json!({"channelId": loose["id"], "path": "idea.md"})).await.unwrap();
        assert_eq!(idea["content"], "idea\n");
    }

    /// A document comes back as what to show, its pages are drawn on request, and neither reads outside the folder.
    #[tokio::test]
    async fn documents_are_shown_under_the_same_rules_as_files() {
        let (scratch, project, engine) = started().await;
        std::fs::write(project.join("My Deck.pdf"), b"not a pdf").unwrap();
        std::fs::write(project.join("dot.png"), b"\x89PNG\0").unwrap();
        std::fs::write(scratch.path().join("outside.pdf"), b"x").unwrap();
        let id = channel_in(&engine, &project).await;
        let pdf = engine.call("files.read", &json!({"channelId": id, "path": "My Deck.pdf"})).await.unwrap();
        assert_eq!((pdf["binary"].clone(), pdf["document"]["kind"].clone()), (json!(true), json!("none")));
        assert_eq!(pdf["name"], "My Deck.pdf");
        let picture = engine.call("files.read", &json!({"channelId": id, "path": "dot.png"})).await.unwrap();
        assert!(picture["document"]["url"].as_str().unwrap().starts_with("data:image/png;base64,"));
        assert!(engine.call("files.part", &json!({"channelId": id, "path": "dot.png", "offset": 0})).await.is_err());

        // A video a reply links to is kept from outside the folder, and plays from the copy under its own name.
        let elsewhere = tempfile::tempdir().unwrap();
        let film = elsewhere.path().join("my film.mp4");
        std::fs::write(&film, b"\0\0\0\x20ftypisom0000").unwrap();
        let shown = engine.store.keep_video(&id, &film, "my film.mp4").unwrap();
        assert_eq!((shown.path.as_str(), shown.width), ("", None));
        let kept = shown.video.unwrap();
        std::fs::remove_file(&film).unwrap();
        let view = engine.call("files.read", &json!({"channelId": id, "path": kept})).await.unwrap();
        assert_eq!((view["name"].clone(), view["document"]["kind"].clone()), (json!("my film.mp4"), json!("video")));
        let part = engine.call("files.part", &json!({"channelId": id, "path": kept, "offset": 4})).await.unwrap();
        assert_eq!(part["data"], crate::store::encode_base64(b"ftypisom0000"));
        assert!(engine.call("files.part", &json!({"channelId": id, "path": film.display().to_string(), "offset": 0})).await.is_err());
        for path in ["../outside.pdf".to_owned(), scratch.path().join("outside.pdf").display().to_string()] {
            let params = json!({"channelId": id, "path": path, "page": 0, "width": 400});
            assert!(engine.call("files.read", &params).await.is_err());
            assert!(engine.call("files.page", &params).await.is_err());
        }
        assert!(engine.call("files.page", &json!({"channelId": id, "path": "My Deck.pdf", "page": 0})).await.is_err());
    }

    /// A file outside the folder opens by its name when an agent of this chat read or changed it, and in no other chat.
    #[tokio::test]
    async fn a_file_an_agent_touched_outside_the_folder_opens() {
        let (scratch, project, engine) = started().await;
        let state = scratch.path().join("state");
        std::fs::create_dir_all(&state).unwrap();
        std::fs::write(state.join("seen.md"), "found\n").unwrap();
        std::fs::write(state.join("secret.md"), "no\n").unwrap();
        let id = channel_in(&engine, &project).await;
        let other_proj = project_in(&engine, "ideas", None).await;
        let other = engine.call("channels.create", &json!({"projectId": other_proj})).await.unwrap();
        let path = state.join("seen.md").display().to_string();
        let did = crate::providers::Did {
            kind: crate::model::StepKind::Tool,
            body: "Editing seen.md".to_owned(),
            detail: Some(path.clone()),
            call: None,
            within: None,
            act: Some(crate::model::StepAct::Edit),
            seen: Vec::new(),
        };
        engine.store.add_step(&id, "run", "lead", 0, did).unwrap();
        for reference in ["seen.md", "state/seen.md:1", path.as_str()] {
            let file = engine.call("files.read", &json!({"channelId": id, "path": reference})).await.unwrap();
            assert_eq!((file["content"].clone(), file["path"].clone()), (json!("found\n"), json!(std::fs::canonicalize(&path).unwrap())));
        }
        for reference in ["en.md", "secret.md", "../state/seen.md"] {
            assert!(engine.call("files.read", &json!({"channelId": id, "path": reference})).await.is_err(), "{reference}");
        }
        assert!(engine.call("files.read", &json!({"channelId": other["id"], "path": "seen.md"})).await.is_err());
        // The project's own file of that name comes first.
        std::fs::write(project.join("seen.md"), "project\n").unwrap();
        assert_eq!(engine.call("files.read", &json!({"channelId": id, "path": "seen.md"})).await.unwrap()["content"], "project\n");
    }

    /// `files.find` finds in a channel's folder, and a chat without one finds nothing, not its scratch folder.
    #[tokio::test]
    async fn files_are_found_in_the_channels_folder_only() {
        let (scratch, project, engine) = started().await;
        std::fs::create_dir_all(project.join("src")).unwrap();
        std::fs::write(project.join("src/Composer.tsx"), "").unwrap();
        let id = channel_in(&engine, &project).await;
        let found = engine.call("files.find", &json!({"channelId": id, "query": "compo", "most": 5})).await.unwrap();
        assert_eq!(found, json!([{"path": "src/Composer.tsx", "folder": false}]));
        let loose_proj = project_in(&engine, "ideas", None).await;
        let loose = engine.call("channels.create", &json!({"projectId": loose_proj})).await.unwrap();
        std::fs::write(scratch.path().join("data/scratch").join(loose["id"].as_str().unwrap()).join("compose.md"), "").unwrap();
        let none = engine.call("files.find", &json!({"channelId": loose["id"], "query": "compo", "most": 5})).await.unwrap();
        assert_eq!(none, json!([]));
    }

    #[tokio::test]
    async fn browser_access_is_kept_for_each_cli() {
        let scratch = tempfile::tempdir().unwrap();
        let data = scratch.path().join("data");
        let engine = Engine::start(&data, false).unwrap();
        engine.ready().await;

        let initial = engine.call("snapshot", &json!({})).await.unwrap();
        assert_eq!(initial["settings"]["browser"], json!({"claude": false, "codex": false, "antigravity": false, "grok": false, "opencode": false, "chosen": null}));

        let one = engine.call("settings.set", &json!({"browser": {"claude": true}})).await.unwrap();
        assert_eq!(one["browser"], json!({"claude": true, "codex": false, "antigravity": false, "grok": false, "opencode": false, "chosen": null}));

        // Each CLI's switch is its own, and so is the browser chosen: changing some leaves the others as they are.
        let more = engine.call("settings.set", &json!({"browser": {"codex": true, "opencode": true}})).await.unwrap();
        assert_eq!(more["browser"], json!({"claude": true, "codex": true, "antigravity": false, "grok": false, "opencode": true, "chosen": null}));
        let chosen = engine.call("settings.set", &json!({"browser": {"chosen": "chromium"}})).await.unwrap();
        assert_eq!(chosen["browser"], json!({"claude": true, "codex": true, "antigravity": false, "grok": false, "opencode": true, "chosen": "chromium"}));
        let less = engine.call("settings.set", &json!({"browser": {"claude": false}})).await.unwrap();
        assert_eq!(less["browser"], json!({"claude": false, "codex": true, "antigravity": false, "grok": false, "opencode": true, "chosen": "chromium"}));
        assert!(engine.call("settings.set", &json!({"browser": {"chosen": "firefox"}})).await.is_err());

        // The switches and the browser are as they were left after Umbratic starts again.
        drop(engine);
        let engine = Engine::start(&data, false).unwrap();
        engine.ready().await;
        let restarted = engine.call("snapshot", &json!({})).await.unwrap();
        assert_eq!(restarted["settings"]["browser"], json!({"claude": false, "codex": true, "antigravity": false, "grok": false, "opencode": true, "chosen": "chromium"}));
        assert_eq!(restarted["browser"]["current"], "chromium");
        assert_eq!(restarted["browser"]["downloaded"], false);
        assert_eq!(restarted["browser"]["download"], json!({"progress": null, "error": null}));
        assert_eq!(restarted["browser"]["megabytes"], crate::providers::CHROMIUM_MEGABYTES);
    }

    #[tokio::test]
    async fn no_turn_gets_the_browser_before_chromium_is_downloaded() {
        use crate::model::Access;
        let scratch = tempfile::tempdir().unwrap();
        let data = scratch.path().join("data");
        let engine = Engine::start(&data, false).unwrap();
        engine.ready().await;
        engine.call("settings.set", &json!({"browser": {"claude": true, "codex": true, "opencode": true, "chosen": "chromium"}})).await.unwrap();
        let web_proj = project_in(&engine, "Web", None).await;
        let channel = engine.call("channels.create", &json!({"projectId": web_proj})).await.unwrap();
        let stored = engine.store.channel(channel["id"].as_str().unwrap()).unwrap();
        let context = |engine: &Engine| engine.context(stored.clone(), data.clone(), &engine.settings().unwrap(), "run".to_owned());

        // Not downloaded: no CLI has the browser, so none is handed its tools or told of them.
        let before = context(&engine);
        assert_eq!(before.browser_for(ProviderId::Claude, Access::Auto), None);
        assert_eq!(before.browser_for(ProviderId::Codex, Access::Auto), None);
        assert_eq!(engine.call("snapshot", &json!({})).await.unwrap()["browser"]["downloaded"], false);
        assert!(!data.join("playwright-mcp.json").exists());

        // Downloaded: the CLIs with access have it, and it starts Chromium where it was downloaded.
        let program = crate::providers::tests::place_chromium(&data.join("ms-playwright"));
        let after = context(&engine);
        let (_, args) = after.browser_for(ProviderId::Claude, Access::Auto).unwrap();
        assert!(args.windows(2).any(|pair| pair[0] == "--executable-path" && pair[1] == program.display().to_string()));
        assert_eq!(after.browser_for(ProviderId::Codex, Access::Auto), after.browser_for(ProviderId::Claude, Access::Auto));
        assert_eq!(after.browser_for(ProviderId::Grok, Access::Auto), None);
        // OpenCode's sandbox on a Mac is no place Playwright's server can start in: only Full access, which has none, gets it.
        assert_eq!(after.browser_for(ProviderId::OpenCode, Access::Auto).is_some(), !crate::sandbox::HERE);
        assert_eq!(after.browser_for(ProviderId::OpenCode, Access::Read).is_some(), !crate::sandbox::HERE);
        assert!(after.browser_for(ProviderId::OpenCode, Access::Full).is_some());
        assert_eq!(engine.call("snapshot", &json!({})).await.unwrap()["browser"]["downloaded"], true);
    }

    /// Data that cannot be read is moved aside, and the snapshot says so until the next start.
    #[tokio::test]
    async fn unreadable_data_is_said_in_the_snapshot() {
        let scratch = tempfile::tempdir().unwrap();
        let data = scratch.path().join("data");
        std::fs::create_dir_all(&data).unwrap();
        std::fs::write(data.join("umbratic.sqlite"), vec![0x5au8; 8192]).unwrap();
        let engine = Engine::start(&data, false).unwrap();
        assert_eq!(engine.call("snapshot", &json!({})).await.unwrap()["recovered"], json!(true));
        drop(engine);
        let again = Engine::start(&data, false).unwrap();
        assert_eq!(again.call("snapshot", &json!({})).await.unwrap()["recovered"], json!(false));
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

        let audit_proj = project_in(&engine, "Audit", Some(&workspace)).await;
        let ws = engine.call("channels.create", &json!({"projectId": audit_proj})).await.unwrap();
        engine.call("channels.open", &json!({"id": ws["id"]})).await.unwrap();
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

    /// The CLIs' own skills are read by path, and only those they listed.
    #[tokio::test]
    async fn only_the_skills_a_cli_listed_are_read() {
        let (_scratch, _project, engine) = started().await;
        assert!(engine.call("skills.read", &json!({"path": "/etc/passwd"})).await.is_err());
    }

    /// The person's answers to an agent's questions stay in the main chat, once its CLI has them, as a quiet line that is
    /// no reply to read; a dismissed question leaves none.
    #[tokio::test]
    async fn answers_to_questions_stay_in_the_chat() {
        let (_scratch, project, engine) = started().await;
        let id = channel_in(&engine, &project).await;
        let settings = engine.settings().unwrap();
        let context = engine.context(engine.store.channel(&id).unwrap(), project.clone(), &settings, "r1".into());
        let lead = context.agent(LEAD).unwrap().clone();
        let (to, mut cli) = tokio::sync::mpsc::unbounded_channel::<String>();
        let ask = |request: &str| {
            let questions = json!([{"question": "Which database?", "header": "Database", "multiSelect": false,
                "options": [{"label": "Postgres", "description": ""}, {"label": "SQLite", "description": ""}]},
                {"question": "Which name?", "header": "Name", "multiSelect": false, "options": [{"label": "app", "description": ""}]}]);
            let event = json!({"type": "control_request", "request_id": request,
                "request": {"subtype": "can_use_tool", "tool_name": "AskUserQuestion", "input": {"questions": questions}}});
            crate::providers::Asked::read(&event, to.downgrade()).unwrap()
        };

        engine.asks_person(&id, &lead, ask("q-1"));
        let chosen = std::collections::HashMap::from([("Which database?".to_owned(), "SQLite".to_owned()), ("Which name?".to_owned(), " umbra ".to_owned())]);
        engine.allow(&id, "q-1", true, false, Some(&chosen)).unwrap();
        assert!(cli.try_recv().unwrap().contains("SQLite"));
        let line = engine.store.messages(&id).unwrap().pop().unwrap();
        assert_eq!((line.from.as_str(), line.main, line.to.as_slice()), (ANSWERS, true, [LEAD.to_owned()].as_slice()));
        assert_eq!(serde_json::from_str::<Value>(&line.body).unwrap(),
            json!({"questions": [{"question": "Which database?", "answer": "SQLite"}, {"question": "Which name?", "answer": "umbra"}]}));
        assert_eq!(engine.store.channel(&id).unwrap().unread, 0, "answers are not a reply");

        let kept = engine.store.messages(&id).unwrap().len();
        engine.asks_person(&id, &lead, ask("q-2"));
        engine.allow(&id, "q-2", false, false, None).unwrap();
        assert!(cli.try_recv().unwrap().contains("deny"));
        assert_eq!(engine.store.messages(&id).unwrap().len(), kept);
    }

    /// A lead's task names skills: their bodies go under its prompt in the worker's brief, and a name that is not a
    /// skill is refused with the names there are, before any task is made. The lead's brief lists them, and saving
    /// one leaves a quiet line in the channel.
    #[tokio::test]
    async fn a_lead_saves_skills_and_gives_them_to_tasks() {
        let (_scratch, project, engine) = started().await;
        let id = channel_in(&engine, &project).await;
        let settings = engine.settings().unwrap();
        let context = engine.context(engine.store.channel(&id).unwrap(), project.clone(), &settings, "r1".into());

        assert_eq!(engine.lead_saves_skill(&context, "triage-bug", "Triage a bug report", "Reproduce it first.").unwrap(), "Saved skill triage-bug.");
        let line = engine.store.messages(&id).unwrap().pop().unwrap();
        assert_eq!((line.kind, line.main, line.from.as_str(), line.body.as_str()), (MessageKind::Skill, true, LEAD, "triage-bug"));
        assert_eq!(engine.store.channel(&id).unwrap().unread, 0, "a saved skill is not a reply");
        assert!(engine.lead_brief(&context, &project).contains("Skills:\n- triage-bug: Triage a bug report"));

        let error = engine.start_task(&context, "Fix the crash", "Fix it.", false, None, &["triage-bug".to_owned(), "nope".to_owned()]).await.unwrap_err();
        assert_eq!(error, "There is no skill nope. The skills are triage-bug.");
        assert!(engine.store.tasks(&id).unwrap().is_empty());

        engine.start_task(&context, "Fix the crash", "Fix it.", false, None, &["triage-bug".to_owned()]).await.unwrap();
        let kept = engine.store.task(&id, "1").unwrap().unwrap();
        assert_eq!(kept.skills, ["triage-bug"]);
        let brief = engine.task_handoff(&context, &kept).await;
        assert!(brief.contains("Follow the skill triage-bug:\nReproduce it first."), "{brief}");
        assert!(brief.contains("Task:\nFix it."), "{brief}");
        engine.stop(&id, false).await;
    }

    /// Saved skills can be listed, read, saved, and removed over engine RPC, and every change emits a `skills` event.
    #[tokio::test]
    async fn skills_rpc_and_events() {
        let (_scratch, project, engine) = started().await;
        let id = channel_in(&engine, &project).await;
        let settings = engine.settings().unwrap();
        let context = engine.context(engine.store.channel(&id).unwrap(), project.clone(), &settings, "r1".into());
        let mut events = engine.events();
        let next_skills_event = |events: &mut tokio::sync::broadcast::Receiver<crate::engine::BroadcastEvent>| {
            while let Ok(event) = events.try_recv() {
                if event.name == "skills" {
                    let parsed: Value = serde_json::from_str(&event.line).unwrap();
                    return Some(parsed["data"].clone());
                }
            }
            None
        };

        assert_eq!(engine.call("skills.list", &json!({})).await.unwrap(), json!([]));

        // Saving via RPC emits a `skills` event and returns SkillText.
        let saved = engine.call("skills.save", &json!({"name": "release-notes", "description": "Write release notes", "body": "Summarize commits."})).await.unwrap();
        assert_eq!(saved, json!({"name": "release-notes", "description": "Write release notes", "body": "Summarize commits."}));
        assert_eq!(next_skills_event(&mut events), Some(json!([{"name": "release-notes", "description": "Write release notes"}])));

        // `skills.list` and `skills.get` reflect it.
        assert_eq!(engine.call("skills.list", &json!({})).await.unwrap(), json!([{"name": "release-notes", "description": "Write release notes"}]));
        assert_eq!(engine.call("skills.get", &json!({"name": "release-notes"})).await.unwrap(), saved);

        // `lead_saves_skill` also emits a `skills` event.
        engine.lead_saves_skill(&context, "triage-bug", "Triage a bug report", "Reproduce it first.").unwrap();
        assert_eq!(
            next_skills_event(&mut events),
            Some(json!([
                {"name": "release-notes", "description": "Write release notes"},
                {"name": "triage-bug", "description": "Triage a bug report"},
            ]))
        );

        // Removing an existing skill returns true and emits `skills`; removing again returns false without emitting.
        assert_eq!(engine.call("skills.remove", &json!({"name": "release-notes"})).await.unwrap(), json!(true));
        assert_eq!(next_skills_event(&mut events), Some(json!([{"name": "triage-bug", "description": "Triage a bug report"}])));
        assert_eq!(engine.call("skills.remove", &json!({"name": "release-notes"})).await.unwrap(), json!(false));
        assert_eq!(next_skills_event(&mut events), None);
        assert!(engine.call("skills.get", &json!({"name": "release-notes"})).await.is_err());
    }

    /// An engine whose automations run by a clock the test sets.
    async fn started_at(at: i64) -> (tempfile::TempDir, std::path::PathBuf, std::sync::Arc<Engine>, std::sync::Arc<std::sync::atomic::AtomicI64>) {
        let scratch = tempfile::tempdir().unwrap();
        let project = scratch.path().join("project");
        std::fs::create_dir_all(&project).unwrap();
        let time = std::sync::Arc::new(std::sync::atomic::AtomicI64::new(at));
        let read = time.clone();
        let engine = Engine::start_with_clock(&scratch.path().join("data"), false, std::sync::Arc::new(move || read.load(Ordering::SeqCst))).unwrap();
        engine.ready().await;
        (scratch, project, engine, time)
    }

    /// The runs an automation posted in a channel.
    fn automation_runs(engine: &Engine, channel: &str) -> Vec<Value> {
        let runs = engine.store.messages(channel).unwrap().into_iter().filter(|message| message.kind == MessageKind::Automation);
        runs.map(|message| {
            assert_eq!((message.from.as_str(), message.to.as_slice(), message.main, message.author.is_none()), (AUTOMATION, [LEAD.to_owned()].as_slice(), true, true));
            serde_json::from_str(&message.body).unwrap()
        })
        .collect()
    }

    /// A lead schedules work with its tools, and the scheduler runs it when it is due: once for a run missed in a gap,
    /// never while paused, and a one-time one is gone after it ran.
    #[tokio::test]
    async fn automations_run_on_their_schedule() {
        let start = crate::store::now();
        let (_scratch, project, engine, time) = started_at(start).await;
        let id = channel_in(&engine, &project).await;
        let settings = engine.settings().unwrap();
        let context = engine.context(engine.store.channel(&id).unwrap(), project.clone(), &settings, "r1".into());
        let weekly = json!({"kind": "weekly", "days": ["fri"], "time": "09:00"});

        let refused = engine.lead_schedules(&context, "Weekly update", "Draft the weekly update.", weekly.clone(), &["weekly-update".into()], None).unwrap_err();
        assert_eq!(refused, "There is no skill weekly-update. There are no skills yet.");
        assert!(engine.lead_schedules(&context, "Weekly update", "Draft it.", json!({"kind": "every", "minutes": 5}), &[], None).is_err());
        assert!(engine.store.automations().unwrap().is_empty());
        engine.lead_saves_skill(&context, "weekly-update", "Write the weekly update", "1. Read what shipped.").unwrap();
        let said = engine.lead_schedules(&context, "Weekly update", "Draft the weekly update.", weekly, &["weekly-update".into()], None).unwrap();
        assert!(said.contains("'Weekly update': Fridays at 9:00 AM, next Fri, "), "{said}");
        assert!(said.ends_with("at 9:00 AM, with the skills weekly-update."), "{said}");
        let kept = engine.store.automations().unwrap().remove(0);
        assert_eq!((kept.channel_id.as_str(), kept.skills.as_slice(), kept.last_run, kept.paused), (id.as_str(), ["weekly-update".to_owned()].as_slice(), None, false));
        // The channel shows a quiet line saying so, which is no reply to read.
        let line = engine.store.messages(&id).unwrap().pop().unwrap();
        assert_eq!((line.kind, line.main, line.from.as_str()), (MessageKind::Scheduled, true, LEAD));
        assert_eq!(serde_json::from_str::<Value>(&line.body).unwrap(), json!({"id": kept.id, "title": "Weekly update"}));
        assert_eq!(engine.store.channel(&id).unwrap().unread, 0);
        assert!(kept.next_run > start && kept.next_run <= start + 7 * 86_400_000);
        let listed = engine.lead_lists_schedules(&context).unwrap();
        assert!(listed.starts_with(&format!("- {} 'Weekly update': Fridays at 9:00 AM", kept.id)), "{listed}");

        // Not due yet, it does not run.
        time.store(kept.next_run - 1, Ordering::SeqCst);
        engine.run_due_automations();
        assert!(automation_runs(&engine, &id).is_empty());

        // Due three weeks ago, after a gap, it runs once, and next on the first Friday after now.
        let late = kept.next_run + 21 * 86_400_000 + 3_600_000;
        time.store(late, Ordering::SeqCst);
        engine.run_due_automations();
        engine.run_due_automations();
        let runs = automation_runs(&engine, &id);
        assert_eq!(runs, [json!({"id": kept.id, "title": "Weekly update", "prompt": "Draft the weekly update.", "skills": ["weekly-update"]})]);
        let ran = engine.store.automation(&kept.id).unwrap();
        assert_eq!(ran.last_run, Some(late));
        assert_eq!(Some(ran.next_run), crate::automations::next_run(&kept.schedule, late));
        assert!(ran.next_run > late && ran.next_run < late + 7 * 86_400_000);

        // Paused, it does not run when due. Resumed, it runs next from now.
        let paused = engine.call("automations.set", &json!({"id": kept.id, "paused": true})).await.unwrap();
        assert_eq!(paused["paused"], true);
        time.store(ran.next_run + 14 * 86_400_000, Ordering::SeqCst);
        engine.run_due_automations();
        assert_eq!(automation_runs(&engine, &id).len(), 1);
        let resumed = engine.call("automations.set", &json!({"id": kept.id, "paused": false, "title": "Friday update"})).await.unwrap();
        assert!(resumed["nextRun"].as_i64().unwrap() > ran.next_run + 14 * 86_400_000);
        assert_eq!(resumed["title"], "Friday update");
        assert!(engine.call("automations.set", &json!({"id": kept.id, "schedule": {"kind": "every", "minutes": 30}})).await.is_err());

        // Choosing a single model persists across store reloads, and null switches back to the team.
        let with_model = engine
            .call("automations.set", &json!({"id": kept.id, "model": {"provider": "claude", "model": "claude-sonnet-4-5", "effort": "high"}}))
            .await
            .unwrap();
        assert_eq!(with_model["model"]["provider"], "claude");
        assert_eq!(with_model["model"]["model"], "claude-sonnet-4-5");
        assert_eq!(with_model["model"]["effort"], "high");
        assert_eq!(engine.store.automation(&kept.id).unwrap().model.unwrap().model, "claude-sonnet-4-5");
        let back_to_team = engine.call("automations.set", &json!({"id": kept.id, "model": null})).await.unwrap();
        assert!(back_to_team["model"].is_null());
        assert!(engine.store.automation(&kept.id).unwrap().model.is_none());

        // Run now by the person, it keeps its schedule.
        engine.call("automations.run", &json!({"id": kept.id})).await.unwrap();
        assert_eq!(automation_runs(&engine, &id).len(), 2);
        assert_eq!(engine.store.automation(&kept.id).unwrap().next_run, resumed["nextRun"].as_i64().unwrap());

        // A one-time automation runs once and is gone.
        let now = time.load(Ordering::SeqCst);
        let once = engine.add_automation(&id, "Reminder", "Check the release.", Schedule::Once { at: now + 3_600_000, until: None }, Vec::new(), None).unwrap();
        assert!(engine.add_automation(&id, "Too late", "Check it.", Schedule::Once { at: now - 1, until: None }, Vec::new(), None).is_err());
        time.store(now + 7_200_000, Ordering::SeqCst);
        engine.run_due_automations();
        assert_eq!(automation_runs(&engine, &id).last().unwrap()["title"], "Reminder");
        assert!(engine.store.automation(&once.id).is_err());

        // Removed by the lead, it is gone; another channel's is not the lead's to remove.
        assert_eq!(engine.lead_unschedules(&context, &kept.id).unwrap(), "Removed 'Friday update' and its skills weekly-update.");
        assert_eq!(engine.lead_lists_schedules(&context).unwrap(), "This channel has no automations.");
        engine.stop(&id, false).await;
    }

    /// A windowed automation draws inside its window, keeps the drawn time across restart, title/prompt edits and
    /// "Run now", never runs twice in the same window, handles late runs, and only uses what is left of today's window
    /// on resume when it has not run in it already.
    #[tokio::test]
    async fn windowed_automations_keep_their_draw_and_never_run_twice_in_one_window() {
        use chrono::{Local, NaiveDate, TimeZone};
        let local_ms = |year: i32, month: u32, day: u32, hour: u32, min: u32| {
            let dt = NaiveDate::from_ymd_opt(year, month, day).unwrap().and_hms_opt(hour, min, 0).unwrap();
            Local.from_local_datetime(&dt).earliest().unwrap().timestamp_millis()
        };
        let day1_before = local_ms(2026, 12, 15, 6, 0);
        let day1_lo = local_ms(2026, 12, 15, 7, 0);
        let day1_hi = local_ms(2026, 12, 15, 8, 0);
        let day2_lo = local_ms(2026, 12, 16, 7, 0);
        let day2_hi = local_ms(2026, 12, 16, 8, 0);
        let day3_lo = local_ms(2026, 12, 17, 7, 0);
        let day3_hi = local_ms(2026, 12, 17, 8, 0);

        let (scratch, project, engine, time) = started_at(day1_before).await;
        let id = channel_in(&engine, &project).await;
        let schedule = Schedule::Daily { time: "07:00".into(), until: Some("08:00".into()) };
        let kept = engine.add_automation(&id, "Morning brief", "Write it.", schedule.clone(), Vec::new(), None).unwrap();
        assert!((day1_lo..=day1_hi).contains(&kept.next_run), "first draw {} outside [{day1_lo}, {day1_hi}]", kept.next_run);

        // Restart keeps the drawn time from the store.
        let read_clock = time.clone();
        let restarted = Engine::start_with_clock(&scratch.path().join("data"), false, std::sync::Arc::new(move || read_clock.load(Ordering::SeqCst))).unwrap();
        restarted.ready().await;
        assert_eq!(restarted.store.automation(&kept.id).unwrap().next_run, kept.next_run);
        drop(restarted);

        // Editing title/prompt (even while sending the unchanged schedule) does not redraw.
        let edited = engine
            .call(
                "automations.set",
                &json!({"id": kept.id, "title": "Daily brief", "prompt": "Write it briefly.", "schedule": {"kind": "daily", "time": "7:00", "until": "8:00"}}),
            )
            .await
            .unwrap();
        assert_eq!(edited["nextRun"].as_i64().unwrap(), kept.next_run);

        // "Run now" leaves the scheduled `next_run` untouched.
        engine.call("automations.run", &json!({"id": kept.id})).await.unwrap();
        assert_eq!(engine.store.automation(&kept.id).unwrap().next_run, kept.next_run);
        assert_eq!(automation_runs(&engine, &id).len(), 1);

        // Scheduled run inside day 1's window advances `next_run` into day 2's window, never again in day 1's.
        let fire_at = kept.next_run.min(day1_hi - 1_000);
        let mut stored = engine.store.automation(&kept.id).unwrap();
        stored.next_run = fire_at;
        engine.store.put_automation(&stored).unwrap();
        time.store(fire_at, Ordering::SeqCst);
        engine.run_due_automations();
        engine.run_due_automations();
        let after_day1 = engine.store.automation(&kept.id).unwrap();
        assert_eq!(automation_runs(&engine, &id).len(), 2);
        assert!((day2_lo..=day2_hi).contains(&after_day1.next_run), "next draw {} outside day 2 [{day2_lo}, {day2_hi}]", after_day1.next_run);

        // Pausing and resuming while still inside day 1's window does not schedule a second run today because `last_run` is in day 1's window.
        let mid_day1 = (fire_at + 500).min(day1_hi - 100);
        time.store(mid_day1, Ordering::SeqCst);
        engine.call("automations.set", &json!({"id": kept.id, "paused": true})).await.unwrap();
        let resumed_after_run = engine.call("automations.set", &json!({"id": kept.id, "paused": false})).await.unwrap();
        let resumed_next = resumed_after_run["nextRun"].as_i64().unwrap();
        assert!((day2_lo..=day2_hi).contains(&resumed_next), "resumed draw {resumed_next} outside day 2 [{day2_lo}, {day2_hi}]");

        // A second automation that has NOT run in day 1's window uses what is left of day 1's window when resumed mid-window.
        let fresh = engine.add_automation(&id, "Fresh brief", "Write it.", schedule, Vec::new(), None).unwrap();
        engine.call("automations.set", &json!({"id": fresh.id, "paused": true})).await.unwrap();
        let resumed_fresh = engine.call("automations.set", &json!({"id": fresh.id, "paused": false})).await.unwrap();
        let fresh_next = resumed_fresh["nextRun"].as_i64().unwrap();
        assert!(fresh_next > mid_day1 && fresh_next <= day1_hi, "fresh resumed draw {fresh_next} outside ({mid_day1}, {day1_hi}]");

        // Late run: computer wakes past day 2's window (09:30 on day 2); it runs once and schedules into day 3's window.
        let day2_late = local_ms(2026, 12, 16, 9, 30);
        time.store(day2_late, Ordering::SeqCst);
        engine.run_due_automations();
        let after_late = engine.store.automation(&kept.id).unwrap();
        assert!((day3_lo..=day3_hi).contains(&after_late.next_run), "late next draw {} outside day 3 [{day3_lo}, {day3_hi}]", after_late.next_run);
        engine.stop(&id, false).await;
    }

    /// An automation that cannot start waits for its next time, says why in its channel, and makes no second chat.
    #[tokio::test]
    async fn an_automation_that_cannot_start_waits_for_its_next_time() {
        let (scratch, project, engine, time) = started_at(crate::store::now()).await;
        for provider in held(&engine.providers).iter_mut() {
            if provider.id == ProviderId::Claude {
                provider.installed = true;
                provider.signed_in = true;
            }
        }
        let id = channel_in(&engine, &project).await;
        // A file where the automations' folders go: none can be made.
        std::fs::write(scratch.path().join("data/automations"), "in the way").unwrap();
        let seat = super::Seat { provider: ProviderId::Claude, model: "opus".into(), effort: "default".into(), fast: false };
        let hourly = engine.add_automation(&id, "Hourly", "Look.", Schedule::Every { minutes: 60 }, Vec::new(), Some(seat)).unwrap();
        let once = engine.add_automation(&id, "Reminder", "Check it.", Schedule::Once { at: hourly.next_run, until: None }, Vec::new(), None).unwrap();
        let errors = || engine.store.messages(&id).unwrap().into_iter().filter(|message| message.kind == MessageKind::Error).map(|message| message.body).collect::<Vec<_>>();
        let chats = || engine.store.channels().unwrap().len();
        let before = chats();

        time.store(hourly.next_run, Ordering::SeqCst);
        for _ in 0..5 {
            engine.run_due_automations();
        }
        assert_eq!(chats(), before + 1);
        let said = errors();
        assert_eq!(said.len(), 2, "{said:?}");
        assert!(said.iter().any(|body| body.starts_with("The automation 'Hourly' could not start: Could not make a folder")), "{said:?}");
        assert!(said.iter().any(|body| body.starts_with("The automation 'Reminder' could not start") && body.ends_with("It is paused.")), "{said:?}");
        let kept = engine.store.automation(&hourly.id).unwrap();
        assert_eq!((kept.next_run, kept.last_run, kept.paused), (hourly.next_run + 3_600_000, None, false));
        assert!(engine.store.automation(&once.id).unwrap().paused);

        // An hour later it tries again, in the chat it has.
        time.store(kept.next_run, Ordering::SeqCst);
        engine.run_due_automations();
        assert_eq!((chats(), errors().len()), (before + 1, 3));
        // With the way clear, the reminder goes on where it was and is gone.
        std::fs::remove_file(scratch.path().join("data/automations")).unwrap();
        engine.call("automations.set", &json!({"id": once.id, "paused": false})).await.unwrap();
        engine.run_due_automations();
        assert!(engine.store.automation(&once.id).is_err());
        engine.stop(&id, false).await;
    }

    /// A wait goes by the clock, not by how long it slept: after the computer wakes, the time may have come already.
    #[tokio::test]
    async fn a_wait_notices_the_time_that_passed_in_sleep() {
        let looks = std::sync::atomic::AtomicI64::new(0);
        let clock = || if looks.fetch_add(1, Ordering::SeqCst) == 0 { 0 } else { 3 * 3_600_000 };
        tokio::time::timeout(Duration::from_secs(5), super::until(3 * 3_600_000, Duration::from_millis(5), clock)).await.unwrap();
        assert_eq!(looks.load(Ordering::SeqCst), 2);
    }

    /// Deleting an automation deletes the skills only it followed.
    #[tokio::test]
    async fn an_automations_own_skills_go_with_it() {
        let (_scratch, project, engine, _time) = started_at(crate::store::now()).await;
        let id = channel_in(&engine, &project).await;
        for name in ["only-one", "shared", "unrelated"] {
            engine.call("skills.save", &json!({"name": name, "description": "Does it.", "body": "Do it."})).await.unwrap();
        }
        let daily = || Schedule::Daily { time: "09:00".into(), until: None };
        let first = engine.add_automation(&id, "First", "Do it.", daily(), vec!["only-one".into(), "shared".into()], None).unwrap();
        let second = engine.add_automation(&id, "Second", "Do it.", daily(), vec!["shared".into()], None).unwrap();
        let names = || crate::skills::list(&engine.skills_folder()).into_iter().map(|skill| skill.name).collect::<Vec<_>>();
        engine.call("automations.remove", &json!({"id": first.id})).await.unwrap();
        assert_eq!(names(), ["shared", "unrelated"]);
        engine.call("automations.remove", &json!({"id": second.id})).await.unwrap();
        assert_eq!(names(), ["unrelated"]);
    }

    /// The scheduler wakes by itself at a run that is due, and when the automations change.
    #[tokio::test]
    async fn the_scheduler_wakes_when_a_run_is_due() {
        let (_scratch, project, engine, time) = started_at(crate::store::now()).await;
        let id = channel_in(&engine, &project).await;
        let at = time.load(Ordering::SeqCst) + 3_600_000;
        engine.add_automation(&id, "Reminder", "Check the release.", Schedule::Once { at, until: None }, Vec::new(), None).unwrap();
        time.store(at, Ordering::SeqCst);
        // Changing an automation has the scheduler look again: by now the reminder is due.
        engine.add_automation(&id, "Later", "Check again.", Schedule::Daily { time: "09:00".into(), until: None }, Vec::new(), None).unwrap();
        for _ in 0..100 {
            if !automation_runs(&engine, &id).is_empty() {
                break;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        assert_eq!(automation_runs(&engine, &id).len(), 1);
        assert_eq!(engine.store.automations().unwrap().len(), 1);
        engine.stop(&id, false).await;
    }

    /// A channel whose lead is paused at a usage limit keeps an automation's run with what it reads when it goes on;
    /// removing a channel removes its automations.
    #[tokio::test]
    async fn an_automation_waits_for_a_paused_lead_and_goes_with_its_channel() {
        let (_scratch, project, engine, time) = started_at(crate::store::now()).await;
        let id = channel_in(&engine, &project).await;
        let other = channel_in(&engine, &project).await;
        let until = time.load(Ordering::SeqCst) + 3_600_000;
        engine.store.set_channel_paused(&id, Some(until), &[ProviderId::Claude], &[("Earlier".into(), true)]).unwrap();
        let automation = engine.add_automation(&id, "Weekly update", "Draft it.", Schedule::Daily { time: "09:00".into(), until: None }, vec!["weekly-update".into()], None).unwrap();
        engine.add_automation(&other, "Nightly check", "Check the dependencies.", Schedule::Daily { time: "02:00".into(), until: None }, Vec::new(), None).unwrap();
        engine.call("automations.run", &json!({"id": automation.id})).await.unwrap();
        let stored = engine.store.channel(&id).unwrap();
        assert_eq!(stored.paused_until, Some(until));
        assert!(!held(&engine.runs).contains_key(&id));
        assert_eq!(stored.paused_items.len(), 2);
        let (asked, wakes) = &stored.paused_items[1];
        assert!(asked.starts_with("Automation 'Weekly update' (in New chat), on its schedule: Draft it.\n\nGive its task the skills weekly-update.\n\n"), "{asked}");
        // What its later runs need is kept with Umbratic's data, where the chat's agents may write and the viewer looks.
        let kept = engine.store.automation_files(&id);
        assert!(*wakes && kept.is_dir() && asked.contains(&format!("goes in {}", kept.display())), "{asked}");
        let context = engine.context(engine.store.channel(&id).unwrap(), project.clone(), &engine.settings().unwrap(), "run".to_owned());
        assert_eq!(context.extra_folders, [kept.display().to_string()]);
        std::fs::write(kept.join("seen.md"), "seen\n").unwrap();
        assert_eq!(engine.call("files.read", &json!({"channelId": id, "path": "seen.md"})).await.unwrap()["content"], "seen\n");
        assert_eq!(automation_runs(&engine, &id).len(), 1);

        let mut events = engine.events();
        engine.call("channels.remove", &json!({"id": id})).await.unwrap();
        assert!(!kept.exists());
        let listed = engine.call("automations.list", &json!({})).await.unwrap();
        assert_eq!(listed.as_array().unwrap().iter().map(|kept| kept["title"].as_str().unwrap()).collect::<Vec<_>>(), ["Nightly check"]);
        let heard = std::iter::from_fn(|| events.try_recv().ok()).any(|event| event.as_ref().contains("\"event\":\"automations\""));
        assert!(heard, "no automations event");
        assert!(engine.call("automations.remove", &json!({"id": automation.id})).await.is_err());
    }

    /// A picture a reply shows is kept with the reply, so it stays as it was and any device may be sent it; a file that
    /// is no picture, or is not there, is left as the link it is.
    #[tokio::test]
    async fn a_reply_keeps_the_pictures_it_shows() {
        let (_scratch, project, engine, _time) = started_at(crate::store::now()).await;
        let id = channel_in(&engine, &project).await;
        std::fs::create_dir_all(project.join("shots")).unwrap();
        std::fs::write(project.join("shots/rail.png"), b"\x89PNG\r\n\x1a\nrail").unwrap();
        std::fs::write(project.join("secret.png"), "not a picture").unwrap();
        let context = engine.context(engine.store.channel(&id).unwrap(), project.clone(), &engine.settings().unwrap(), "run".to_owned());
        let body = "Here:\n\n![Rail](shots/rail.png)\n![Secret](secret.png) ![Gone](gone.png)";
        let said = engine.say_with_snapshot(&context, LEAD, &["user"], MessageKind::Message, true, body, None, false).unwrap();
        assert_eq!(said.images.iter().map(|image| image.source.as_deref()).collect::<Vec<_>>(), [Some("shots/rail.png")]);
        std::fs::remove_file(project.join("shots/rail.png")).unwrap();
        let shown = engine.call("images.read", &json!({"path": said.images[0].path})).await.unwrap();
        assert!(shown.as_str().unwrap().starts_with("data:image/png;base64,"));
        let opened = engine.call("channels.open", &json!({"id": id})).await.unwrap();
        assert_eq!(opened["messages"][0]["images"][0]["source"], "shots/rail.png");
        assert!(engine.call("projects.update", &json!({"id": engine.store.channel(&id).unwrap().project_id, "notes": "x".repeat(super::MOST_NOTES + 1)})).await.is_err());
    }

    /// Each single-model automation creates its own dedicated DM chat the first time it runs, reuses only that chat
    /// on subsequent runs, never collides with other automations or personal chats, and is not taken for a person's own chat.
    #[tokio::test]
    async fn each_model_automation_creates_and_reuses_its_own_dedicated_dm() {
        let (_scratch, project, engine, _time) = started_at(crate::store::now()).await;
        for provider in held(&engine.providers).iter_mut() {
            if provider.id == ProviderId::Claude {
                provider.installed = true;
                provider.signed_in = true;
            }
        }
        let channel_id = channel_in(&engine, &project).await;
        let project_id = engine.store.channel(&channel_id).unwrap().project_id;
        let seat = crate::model::Seat { provider: ProviderId::Claude, model: "claude-sonnet-4-5".into(), effort: "high".into(), fast: false };

        // Start a personal DM with the same model and folder, with a user message in it.
        let personal = engine
            .call("dms.create", &json!({"projectId": project_id, "provider": "claude", "model": "claude-sonnet-4-5"}))
            .await
            .unwrap();
        let personal_id = personal["id"].as_str().unwrap().to_owned();
        engine.store.post(super::written(&personal_id, "r0", "Working on a feature", Vec::new())).unwrap();

        let bugs = engine
            .add_automation(&channel_id, "Daily bug hunt", "Hunt bugs.", Schedule::Daily { time: "07:00".into(), until: None }, Vec::new(), Some(seat.clone()))
            .unwrap();
        let scout = engine
            .add_automation(&channel_id, "Daily feature scout", "Scout features.", Schedule::Daily { time: "08:00".into(), until: None }, Vec::new(), Some(seat.clone()))
            .unwrap();

        // First run of `bugs` creates its own dedicated DM in the automation's project and leaves `personal` untouched.
        engine.call("automations.run", &json!({"id": bugs.id})).await.unwrap();
        let bugs_after_1 = engine.store.automation(&bugs.id).unwrap();
        let bugs_dm = bugs_after_1.last_channel_id.clone().expect("bugs got a dedicated DM");
        assert_ne!(bugs_dm, personal_id);
        assert_eq!(engine.store.channel(&bugs_dm).unwrap().project_id, project_id);
        assert_eq!(engine.store.channel(&bugs_dm).unwrap().name, "Daily bug hunt");
        assert!(automation_runs(&engine, &personal_id).is_empty());
        assert_eq!(automation_runs(&engine, &bugs_dm).len(), 1);

        // Second run of `bugs` reuses that exact same dedicated DM.
        engine.call("automations.run", &json!({"id": bugs.id})).await.unwrap();
        let bugs_after_2 = engine.store.automation(&bugs.id).unwrap();
        assert_eq!(bugs_after_2.last_channel_id.as_deref(), Some(bugs_dm.as_str()));
        assert_eq!(automation_runs(&engine, &bugs_dm).len(), 2);

        // `scout` on the exact same model and folder gets its own separate dedicated DM in the same project.
        engine.call("automations.run", &json!({"id": scout.id})).await.unwrap();
        let scout_dm = engine.store.automation(&scout.id).unwrap().last_channel_id.expect("scout got a dedicated DM");
        assert_ne!(scout_dm, personal_id);
        assert_ne!(scout_dm, bugs_dm);
        assert_eq!(engine.store.channel(&scout_dm).unwrap().project_id, project_id);
        assert_eq!(engine.store.channel(&scout_dm).unwrap().name, "Daily feature scout");
        assert_eq!(automation_runs(&engine, &scout_dm).len(), 1);

        // A legacy automation whose `last_channel_id` previously pointed to a personal chat migrates to its own DM.
        let mut legacy = engine
            .add_automation(&channel_id, "Weekly summary", "Summarize.", Schedule::Daily { time: "09:00".into(), until: None }, Vec::new(), Some(seat))
            .unwrap();
        legacy.last_channel_id = Some(personal_id.clone());
        engine.store.put_automation(&legacy).unwrap();
        engine.call("automations.run", &json!({"id": legacy.id})).await.unwrap();
        let legacy_dm = engine.store.automation(&legacy.id).unwrap().last_channel_id.expect("legacy migrated to dedicated DM");
        assert_ne!(legacy_dm, personal_id);
        assert!(automation_runs(&engine, &personal_id).is_empty());
        assert_eq!(automation_runs(&engine, &legacy_dm).len(), 1);

        // With the automations gone, their chats stay marked as automation chats and are not reused by dms.create.
        for id in [&bugs.id, &scout.id, &legacy.id] {
            engine.call("automations.remove", &json!({"id": id})).await.unwrap();
        }
        let fresh = engine
            .call("dms.create", &json!({"projectId": project_id, "provider": "claude", "model": "claude-sonnet-4-5"}))
            .await
            .unwrap();
        assert_ne!(fresh["id"].as_str(), Some(bugs_dm.as_str()));
        assert!(engine.store.channel(&bugs_dm).unwrap().automation && !engine.store.channel(&personal_id).unwrap().automation);

        for stop_id in [&bugs_dm, &scout_dm, &legacy_dm, &personal_id, &channel_id] {
            engine.stop(stop_id, false).await;
        }
    }

    /// However long, the open-app prompt names every argument, the folder and each variable's value.
    #[test]
    fn the_open_app_prompt_leaves_nothing_out() {
        let env = std::collections::HashMap::from([("B".to_owned(), "two\nlines".to_owned()), ("A".to_owned(), "x".repeat(1000))]);
        let detail = super::format_open_app_detail("/usr/bin/app", &["a".repeat(1000), "--last".to_owned()], std::path::Path::new("/work"), &env);
        let expected = format!("/usr/bin/app {} --last\nFolder: /work\nA={}\nB=\"two\\nlines\"", "a".repeat(1000), "x".repeat(1000));
        assert_eq!(detail, expected);
    }

    /// The last wake quotes what the person asked since the lead last spoke before it, and their newest message where
    /// the lead spoke after it.
    #[tokio::test]
    async fn the_request_is_found_also_when_the_lead_spoke_after_it() {
        let (_scratch, project, engine) = started().await;
        let id = channel_in(&engine, &project).await;
        let lead = |body: &'static str| crate::store::Draft {
            channel_id: &id, run_id: "r1", from: LEAD, to: vec!["user".into()], kind: MessageKind::Message, main: true,
            body, images: Vec::new(), verdict: None, author: None, thread: None,
        };
        assert!(engine.requested(&id).is_empty());
        engine.store.post(super::written(&id, "r1", "Fix the login", Vec::new())).unwrap();
        let said = engine.store.post(lead("Fixed.")).unwrap().seq;
        engine.store.post(super::written(&id, "r1", "Map the code", Vec::new())).unwrap();
        engine.store.post(super::written(&id, "r1", "And the docs", Vec::new())).unwrap();
        assert_eq!(engine.requested(&id), ["Map the code", "And the docs"]);
        super::held(&engine.asked_since).insert(id.clone(), said);
        let after = engine.store.post(lead("Started two tasks.")).unwrap().seq;
        assert_eq!(engine.requested(&id), ["Map the code", "And the docs"]);
        super::held(&engine.asked_since).insert(id.clone(), after);
        assert_eq!(engine.requested(&id), ["And the docs"]);
    }

    /// A lead woken by its workers goes on in the run of the request, whose steps its chat shows under it; and what it
    /// told as it went is what a peer that asked it hears.
    #[tokio::test]
    async fn a_woken_lead_goes_on_in_the_run_of_the_request() {
        let (_scratch, project, engine) = started().await;
        let id = channel_in(&engine, &project).await;
        assert_ne!(engine.run_to_go_on(&id), engine.run_to_go_on(&id));
        let draft = |run_id: &'static str, from: &'static str, main: bool, body: &'static str| crate::store::Draft {
            channel_id: &id, run_id, from, to: vec!["user".into()], kind: MessageKind::Message, main,
            body, images: Vec::new(), verdict: None, author: None, thread: None,
        };
        engine.store.post(super::written(&id, "r1", "Old", Vec::new())).unwrap();
        let asked = engine.store.post(super::written(&id, "r2", "Map the code", Vec::new())).unwrap().seq;
        engine.store.post(draft("r2", LEAD, true, "Started.")).unwrap();
        engine.store.post(draft("task-1", "worker-1", false, "Mapped.")).unwrap();
        assert_eq!(engine.run_to_go_on(&id), "r2");
        engine.store.post(draft("r2", LEAD, true, "Mapped it.")).unwrap();
        assert_eq!(engine.told_since(&id, asked), "Started.\n\nMapped it.");
    }

    /// The Board is every channel's open tasks and those over in the last week; a lead's question shows on its channel.
    #[tokio::test]
    async fn the_board_has_every_channels_tasks_and_questions() {
        let (_scratch, project, engine) = started().await;
        let one = channel_in(&engine, &project).await;
        let two = channel_in(&engine, &project).await;
        let author = Author { name: "Codex".into(), role: crate::model::Role::Worker, provider: ProviderId::Codex, model: "gpt".into(), effort: None, speed: None };
        engine.store.add_task(&one, "worker-1", "Fix login", true, "Fix it.", &author, 0, &[]).unwrap();
        engine.store.add_task(&two, "worker-1", "Read docs", false, "Read them.", &author, 0, &[]).unwrap();
        engine.store.set_task_status(&two, "1", crate::model::TaskStatus::Done).unwrap();
        let board = engine.call("board", &json!({})).await.unwrap();
        let mut titles: Vec<&str> = board["tasks"].as_array().unwrap().iter().map(|task| task["title"].as_str().unwrap()).collect();
        titles.sort_unstable();
        assert_eq!(titles, ["Fix login", "Read docs"]);

        let draft = crate::store::Draft {
            channel_id: &one, run_id: "r1", from: LEAD, to: vec!["user".into()], kind: MessageKind::Message, main: true,
            body: "QUESTION: Keep the old flag?\n- Yes\n- No", images: Vec::new(), verdict: None, author: None, thread: None,
        };
        engine.store.post(draft).unwrap();
        let channel = engine.call("snapshot", &json!({})).await.unwrap()["channels"][0].clone();
        assert_eq!((channel["waiting"].as_str(), channel["question"].as_str()), (Some("question"), Some("Keep the old flag?")));
    }

    /// Paginated `channels.open`, `channels.earlier`, and non-blocking `snapshot {fast: true}` with cached providers.
    #[tokio::test]
    async fn channels_open_limit_earlier_and_fast_snapshot() {
        let (_scratch, project, engine) = started().await;
        let id = channel_in(&engine, &project).await;
        for i in 1..=15 {
            engine
                .store
                .post(crate::store::Draft {
                    channel_id: &id,
                    run_id: "r1",
                    from: "user",
                    to: vec![LEAD.into()],
                    kind: MessageKind::Message,
                    main: true,
                    body: &format!("hello {i}"),
                    images: Vec::new(),
                    verdict: None,
                    author: None,
                    thread: None,
                })
                .unwrap();
        }
        let opened = engine.call("channels.open", &json!({"id": id, "limit": 6, "includeLast": false})).await.unwrap();
        assert_eq!(opened["hasMore"].as_bool(), Some(true));
        let msgs = opened["messages"].as_array().unwrap();
        assert_eq!(msgs.len(), 6);
        let first_seq = msgs[0]["seq"].as_i64().unwrap();
        assert_eq!(first_seq, 10);

        let earlier = engine.call("channels.earlier", &json!({"id": id, "beforeSeq": first_seq, "limit": 6})).await.unwrap();
        assert_eq!(earlier["hasMore"].as_bool(), Some(true));
        assert_eq!(earlier["messages"].as_array().unwrap().len(), 6);
        let second_seq = earlier["messages"][0]["seq"].as_i64().unwrap();
        assert_eq!(second_seq, 4);

        let oldest = engine.call("channels.earlier", &json!({"id": id, "beforeSeq": second_seq, "limit": 6})).await.unwrap();
        assert_eq!(oldest["hasMore"].as_bool(), Some(false));
        assert_eq!(oldest["messages"].as_array().unwrap().len(), 3);

        // Fast snapshot works without waiting on ready() and returns the channel list.
        let fast = engine.call("snapshot", &json!({"fast": true})).await.unwrap();
        assert!(fast["channels"].as_array().unwrap().iter().any(|c| c["id"].as_str() == Some(id.as_str())));
    }

    /// A snapshot asked for before the engine has looked for the CLIs says so: on a first start it lists none, which
    /// is not yet that none is connected.
    #[tokio::test]
    async fn a_snapshot_says_whether_the_clis_were_looked_for() {
        let scratch = tempfile::tempdir().unwrap();
        let engine = Engine::start(&scratch.path().join("data"), false).unwrap();
        let before = engine.call("snapshot", &json!({"fast": true})).await.unwrap();
        assert_eq!((before["looked"].as_bool(), before["providers"].as_array().map(Vec::len)), (Some(false), Some(0)));
        engine.ready().await;
        let after = engine.call("snapshot", &json!({"fast": true})).await.unwrap();
        assert_eq!((after["looked"].as_bool(), after["providers"].as_array().map(Vec::len)), (Some(true), Some(ProviderId::ALL.len())));
    }

    #[tokio::test]
    async fn writes_engine_version_and_working_marker() {
        let scratch = tempfile::tempdir().unwrap();
        let data = scratch.path().join("data");
        std::fs::create_dir_all(&data).unwrap();
        // A stale working marker left behind by a killed process is cleared on start when idle.
        std::fs::write(data.join("engine.working"), "working\n").unwrap();

        let engine = Engine::start(&data, false).unwrap();
        assert_eq!(std::fs::read_to_string(data.join("engine.version")).unwrap().trim(), env!("CARGO_PKG_VERSION"));
        assert!(!engine.is_working());
        assert!(!data.join("engine.working").exists());

        // An active run sets the working marker; clearing it removes the marker.
        held(&engine.runs).insert("c1".into(), crate::engine::Run {
            id: "r1".into(),
            task: tokio::spawn(async {}),
            waiting: Vec::new(),
            live: None,
            asked: std::collections::HashMap::new(),
            started: Vec::new(),
            read: Vec::new(),
            cancel: std::sync::Arc::new(tokio::sync::Notify::new()),
            interrupt: std::sync::Arc::new(tokio::sync::Notify::new()),
            resumes: false,
            interrupt_when_ready: false,
        });
        engine.changed();
        assert!(engine.is_working());
        assert_eq!(std::fs::read_to_string(data.join("engine.working")).unwrap().trim(), "working");

        held(&engine.runs).remove("c1");
        engine.changed();
        assert!(!engine.is_working());
        assert!(!data.join("engine.working").exists());

        engine.shutdown();
        assert!(!data.join("engine.version").exists());
        assert!(!data.join("engine.working").exists());
    }

    /// Subagents' reports whose `umbratic_spawn_agents` call was cut off (the asking turn interrupted, its bridge
    /// connection closed) reach the agent's next turn instead of being lost.
    #[tokio::test]
    async fn cut_off_subagent_reports_reach_the_next_turn() {
        // The tool's side going away is seen; a tool that is still there, or sends its next request, is not.
        let (client, server) = tokio::io::duplex(64);
        let mut reader = tokio::io::BufReader::new(server);
        drop(client);
        tokio::time::timeout(Duration::from_secs(1), Engine::bridge_closed(&mut reader)).await.expect("a closed connection is seen");
        let (mut client, server) = tokio::io::duplex(64);
        let mut reader = tokio::io::BufReader::new(server);
        assert!(tokio::time::timeout(Duration::from_millis(50), Engine::bridge_closed(&mut reader)).await.is_err());
        tokio::io::AsyncWriteExt::write_all(&mut client, b"{}\n").await.unwrap();
        assert!(tokio::time::timeout(Duration::from_millis(50), Engine::bridge_closed(&mut reader)).await.is_err());

        let (_scratch, project, engine) = started().await;
        let proj = project_in(&engine, "Proj", Some(&project)).await;
        let dm = engine.call("dms.create", &json!({"projectId": proj, "provider": "claude", "model": "opus"})).await.unwrap()["id"].as_str().unwrap().to_owned();
        held(&engine.runs).insert(dm.clone(), run());
        engine.hand_back_reports(&dm, "Subagent 1: the frames are 2560 x 1440 now.");
        let waiting = held(&engine.runs).remove(&dm).unwrap().waiting;
        assert_eq!(waiting.len(), 1);
        assert!(!waiting[0].person && waiting[0].message.is_none(), "it is no message of the person's");
        assert!(waiting[0].text.starts_with(crate::team::reports_cut_off()));
        assert!(waiting[0].text.contains("Subagent 1: the frames are 2560 x 1440 now."));
    }

    /// Channel leads and DM agents in the same project (including subfolders of one git repo) can discover,
    /// read, and message each other, while other projects, scratch channels, archived chats, and cycles are blocked.
    #[tokio::test]
    async fn same_project_peers_list_read_and_message_safely() {
        let (scratch, project, engine) = started().await;
        // Make `project` a git repo with a `frontend/` subfolder, plus a separate `other/` project.
        std::fs::create_dir_all(project.join(".git")).unwrap();
        let frontend = project.join("frontend");
        let other = scratch.path().join("other-project");
        std::fs::create_dir_all(&frontend).unwrap();
        std::fs::create_dir_all(&other).unwrap();

        let backend_proj = project_in(&engine, "backend", Some(&project)).await;
        let backend_ch = engine.call("channels.create", &json!({"projectId": backend_proj})).await.unwrap()["id"].as_str().unwrap().to_owned();
        engine.call("channels.rename", &json!({"id": backend_ch, "name": "backend"})).await.unwrap();
        engine.store.post(super::written(&backend_ch, "r0", "Auth API runs on port 4100.", Vec::new())).unwrap();
        let frontend_proj = project_in(&engine, "frontend", Some(&frontend)).await;
        let dm_frontend = engine.call("dms.create", &json!({"projectId": frontend_proj, "provider": "claude", "model": "opus"})).await.unwrap()["id"].as_str().unwrap().to_owned();
        let other_proj = project_in(&engine, "unrelated", Some(&other)).await;
        let other_ch = engine.call("channels.create", &json!({"projectId": other_proj})).await.unwrap()["id"].as_str().unwrap().to_owned();
        let scratch_proj = project_in(&engine, "scratch-pad", None).await;
        let scratch_ch = engine.call("channels.create", &json!({"projectId": scratch_proj})).await.unwrap()["id"].as_str().unwrap().to_owned();
        let archived_dm = engine.call("dms.create", &json!({"projectId": backend_proj, "provider": "codex", "model": "default"})).await.unwrap()["id"].as_str().unwrap().to_owned();
        engine.store.set_archived(std::slice::from_ref(&archived_dm), true).unwrap();

        let make_grant = |id: &str, chain: Vec<String>| {
            let stored = engine.store.channel(id).unwrap();
            let folder = engine.folder_of(&stored);
            let settings = engine.settings().unwrap();
            let ctx = engine.context(stored, folder, &settings, "r-peer".into());
            super::BridgeGrant {
                context: ctx,
                cancel: Default::default(),
                subagent_seq: Default::default(),
                peer_chain: std::sync::Arc::new(std::sync::Mutex::new(chain)),
            }
        };

        // 1. DM in `project/frontend` sees `#backend` (same git repo), NOT `unrelated`, `scratch-pad`, `old`, or itself.
        let list = engine.bridge_call(make_grant(&dm_frontend, vec![]), crate::mcp::BridgeRequest::ListPeers { token: "t".into() }).await;
        assert!(list.ok, "{}", list.text);
        let parsed: Value = serde_json::from_str(&list.text).unwrap();
        let peer_ids: Vec<&str> = parsed["peers"].as_array().unwrap().iter().map(|p| p["id"].as_str().unwrap()).collect();
        assert_eq!(peer_ids, vec![backend_ch.as_str()]);

        // 2. Read peer succeeds for `#backend` and returns its messages, and fails for `unrelated` and `archived`.
        let read_ok = engine
            .bridge_call(make_grant(&dm_frontend, vec![]), crate::mcp::BridgeRequest::ReadPeer { token: "t".into(), peer: "#backend".into(), limit: Some(5) })
            .await;
        assert!(read_ok.ok && read_ok.text.contains("Auth API runs on port 4100."), "{}", read_ok.text);
        for blocked in [other_ch.as_str(), scratch_ch.as_str(), archived_dm.as_str()] {
            let res = engine
                .bridge_call(make_grant(&dm_frontend, vec![]), crate::mcp::BridgeRequest::ReadPeer { token: "t".into(), peer: blocked.into(), limit: None })
                .await;
            assert!(!res.ok, "should refuse cross-project/archived peer {blocked}: {}", res.text);
        }

        // 3. Cycle detection refuses messaging a peer already in `peer_chain`, and depth limit blocks hop 4.
        let cycle = engine
            .bridge_call(
                make_grant(&dm_frontend, vec![backend_ch.clone()]),
                crate::mcp::BridgeRequest::MessagePeer { token: "t".into(), peer: backend_ch.clone(), message: "ping".into(), wait: Some(true) },
            )
            .await;
        assert!(!cycle.ok && cycle.text.contains("cycle avoided"), "{}", cycle.text);

        let deep = engine
            .bridge_call(
                make_grant(&dm_frontend, vec!["a".into(), "b".into(), "c".into()]),
                crate::mcp::BridgeRequest::MessagePeer { token: "t".into(), peer: backend_ch.clone(), message: "ping".into(), wait: Some(true) },
            )
            .await;
        assert!(!deep.ok && deep.text.contains("depth limit"), "{}", deep.text);

        // 4. Async delivery into a busy peer steers its turn (never queued), posts a visible `[From ...]` message naming
        // the chat it came from, and carries `peer_chain`.
        held(&engine.runs).insert(backend_ch.clone(), run());
        let delivered = engine
            .bridge_call(
                make_grant(&dm_frontend, vec![]),
                crate::mcp::BridgeRequest::MessagePeer { token: "t".into(), peer: "backend".into(), message: "Please expose /health.".into(), wait: Some(false) },
            )
            .await;
        assert!(delivered.ok && delivered.text.contains("Delivered to backend"), "{}", delivered.text);
        let msgs = engine.store.messages(&backend_ch).unwrap();
        let last = msgs.last().unwrap();
        assert_eq!(last.from, "peer");
        assert_eq!(last.to, vec![LEAD.to_owned(), dm_frontend.clone()]);
        assert!(last.body.contains("Please expose /health."), "{}", last.body);
        let channel = engine.single_channel(&backend_ch).unwrap();
        assert!(channel.queued.is_empty(), "a peer's message steers, it is not queued");
        assert_eq!(channel.sent, [last.id.clone()]);
        let busy = held(&engine.runs).remove(&backend_ch).unwrap();
        assert!(busy.interrupt_when_ready, "it interrupts the turn under way once its session can resume");
        let steered = busy.waiting;
        assert_eq!(steered.len(), 1);
        assert!(steered[0].steered);
        assert!(steered[0].text.contains("Please expose /health."));
        assert_eq!(steered[0].peer_chain, vec![dm_frontend.clone()]);

        // A lead whose CLI reads as it works reads it in the turn under way.
        let steering = std::sync::Arc::new(crate::providers::Steering::default());
        let mut reading = steering.open();
        let mut at_work = run();
        at_work.live = Some(steering.clone());
        held(&engine.runs).insert(backend_ch.clone(), at_work);
        let delivered = engine
            .bridge_call(
                make_grant(&dm_frontend, vec![]),
                crate::mcp::BridgeRequest::MessagePeer { token: "t".into(), peer: "backend".into(), message: "Also /ready.".into(), wait: Some(false) },
            )
            .await;
        assert!(delivered.ok, "{}", delivered.text);
        assert!(reading.try_recv().unwrap().contains("Also /ready."));
        let channel = engine.single_channel(&backend_ch).unwrap();
        assert!(channel.queued.is_empty());
        assert_eq!(channel.sent, [engine.store.messages(&backend_ch).unwrap().last().unwrap().id.clone()]);
        assert!(held(&engine.runs).remove(&backend_ch).unwrap().waiting.is_empty());
    }

    #[test]
    fn dm_subagents_inherit_parent_model_unless_explicitly_overridden() {
        use crate::model::{Agent, Model, Role};
        let model = |id: &str, label: &str| Model {
            id: id.to_owned(),
            label: label.to_owned(),
            efforts: Vec::new(),
            fast: false,
            context_window: None,
            default: false,
            local: id.starts_with("umbratic/"),
        };
        let claude_models = vec![model("claude-fable-5-2", "Claude Fable 5.2"), model("claude-opus-5-5", "Claude Opus 5.5")];
        let opencode_models = vec![model("umbratic/qwen4-35b-a3b", "Qwen4 35B A3B")];
        let fable_dm = Agent {
            handle: LEAD.to_owned(),
            role: Role::Lead,
            name: "Claude Code".to_owned(),
            provider: ProviderId::Claude,
            model: "claude-fable-5-2".to_owned(),
            effort: "high".to_owned(),
            fast: true,
        };
        // Same provider, no model -> inherits Fable 5.2 + effort + fast.
        assert_eq!(
            super::resolve_subagent_seat(&fable_dm, ProviderId::Claude, &claude_models, None, None),
            Ok(("claude-fable-5-2".to_owned(), "high".to_owned(), true))
        );
        // Same provider, explicit model override -> uses Opus 5.5.
        assert_eq!(
            super::resolve_subagent_seat(&fable_dm, ProviderId::Claude, &claude_models, Some("Claude Opus 5.5"), None),
            Ok(("claude-opus-5-5".to_owned(), DEFAULT.to_owned(), false))
        );
        // Different provider, no model -> uses target provider's default.
        assert_eq!(
            super::resolve_subagent_seat(&fable_dm, ProviderId::OpenCode, &opencode_models, None, None),
            Ok((DEFAULT.to_owned(), DEFAULT.to_owned(), false))
        );
        // Local Qwen DM spawning OpenCode subagent without specifying model -> inherits `umbratic/qwen4-35b-a3b`.
        let qwen_dm = Agent {
            handle: LEAD.to_owned(),
            role: Role::Lead,
            name: "OpenCode".to_owned(),
            provider: ProviderId::OpenCode,
            model: "umbratic/qwen4-35b-a3b".to_owned(),
            effort: "medium".to_owned(),
            fast: false,
        };
        assert_eq!(
            super::resolve_subagent_seat(&qwen_dm, ProviderId::OpenCode, &opencode_models, None, None),
            Ok(("umbratic/qwen4-35b-a3b".to_owned(), "medium".to_owned(), false))
        );
        assert_eq!(
            super::resolve_subagent_seat(&qwen_dm, ProviderId::OpenCode, &opencode_models, Some("Qwen4 35B A3B"), None),
            Ok(("umbratic/qwen4-35b-a3b".to_owned(), "medium".to_owned(), false))
        );
    }

    #[test]
    fn dm_subagents_take_the_effort_asked_else_the_parents() {
        use crate::model::{Agent, Model, Role};
        let model = |id: &str, label: &str, efforts: &[&str]| Model {
            id: id.to_owned(),
            label: label.to_owned(),
            efforts: efforts.iter().map(|effort| (*effort).to_owned()).collect(),
            fast: false,
            context_window: None,
            default: false,
            local: false,
        };
        let claude = ["low", "medium", "high", "xhigh", "max"];
        let models = vec![model("claude-fable-5-2", "Claude Fable 5.2", &claude), model("claude-opus-5-5", "Claude Opus 5.5", &claude), model("claude-haiku-5-5", "Claude Haiku 5.5", &[])];
        let dm = Agent {
            handle: LEAD.to_owned(),
            role: Role::Lead,
            name: "Claude Code".to_owned(),
            provider: ProviderId::Claude,
            model: "claude-fable-5-2".to_owned(),
            effort: "high".to_owned(),
            fast: true,
        };
        let seat = |model: Option<&str>, effort: Option<&str>| super::resolve_subagent_seat(&dm, ProviderId::Claude, &models, model, effort);
        // The effort asked for, on the parent's model or another.
        assert_eq!(seat(None, Some("Medium")), Ok(("claude-fable-5-2".to_owned(), "medium".to_owned(), true)));
        assert_eq!(seat(Some("claude-opus-5-5"), Some("xhigh")), Ok(("claude-opus-5-5".to_owned(), "xhigh".to_owned(), false)));
        // None asked: the parent's, where the model takes it.
        assert_eq!(seat(Some("claude-opus-5-5"), None), Ok(("claude-opus-5-5".to_owned(), "high".to_owned(), false)));
        assert_eq!(seat(Some("claude-haiku-5-5"), Some("default")), Ok(("claude-haiku-5-5".to_owned(), DEFAULT.to_owned(), false)));
        // One the model does not take is refused, naming those it does.
        assert_eq!(seat(None, Some("ultra")), Err("Claude Fable 5.2 takes the efforts low, medium, high, xhigh, max, not `ultra`.".to_owned()));
        assert!(seat(Some("claude-haiku-5-5"), Some("low")).is_err());
    }

    #[tokio::test]
    async fn model_choice_with_team_recommended_is_private_in_handoff_and_peer_reads() {
        use crate::handoff;
        use crate::model::{AskOption, AskQuestion, Model, Provider, USER};
        use crate::store::Draft;
        use std::collections::HashMap;
        let scratch = tempfile::tempdir().unwrap();
        let engine = Engine::start(scratch.path(), false).unwrap();
        let providers = vec![Provider {
            id: ProviderId::Claude,
            name: "Claude".to_owned(),
            agent: "Claude Code".to_owned(),
            cli: "claude".to_owned(),
            installed: true,
            version: Some("1.0".to_owned()),
            newer: None,
            signed_in: true,
            free_only: false,
            was_connected: true,
            models: vec![Model {
                id: "haiku".to_owned(),
                label: "Haiku".to_owned(),
                efforts: Vec::new(),
                context_window: None,
                fast: false,
                default: false,
                local: false,
            }],
            install: String::new(),
            sign_in: String::new(),
            can_sign_in: true,
            can_sign_out: true,
            account: None,
            plan_link: None,
            busy: None,
            link: None,
            needs_code: false,
            sign_in_code: None,
            error: None,
            limits: Vec::new(),
            tells_limits: false,
            goal: None,
            limited_until: None,
        }];
        let questions = vec![
            AskQuestion {
                question: "Which should run it?".to_owned(),
                header: "Runner".to_owned(),
                options: vec![
                    AskOption { label: "Team (recommended)".to_owned(), description: String::new() },
                    AskOption { label: "Haiku".to_owned(), description: String::new() },
                ],
                multi_select: false,
            },
            AskQuestion {
                question: "How often?".to_owned(),
                header: "Cadence".to_owned(),
                options: vec![
                    AskOption { label: "Daily".to_owned(), description: String::new() },
                    AskOption { label: "Weekly".to_owned(), description: String::new() },
                ],
                multi_select: false,
            },
        ];
        let mut answers = HashMap::new();
        answers.insert("Which should run it?".to_owned(), "Haiku".to_owned());
        answers.insert("How often?".to_owned(), "Daily".to_owned());
        let line = super::answered_line(&questions, &answers, &providers).expect("answered_line");
        let parsed: Value = serde_json::from_str(&line).unwrap();
        let arr = parsed["questions"].as_array().unwrap();
        assert_eq!(arr[0]["private"].as_bool(), Some(true), "Team (recommended) prompt must be detected as private: {line}");
        assert!(arr[1].get("private").is_none(), "unrelated question must stay public: {line}");

        let folder = scratch.path().join("proj");
        std::fs::create_dir_all(&folder).unwrap();
        let proj_a = project_in(&engine, "alpha", Some(&folder)).await;
        let ch_a = engine.call("channels.create", &json!({"projectId": proj_a})).await.unwrap()["id"].as_str().unwrap().to_owned();
        let proj_b = project_in(&engine, "beta", Some(&folder)).await;
        let ch_b = engine.call("channels.create", &json!({"projectId": proj_b})).await.unwrap()["id"].as_str().unwrap().to_owned();
        let run_id = "r1";
        let _ = engine
            .store
            .post(Draft {
                channel_id: &ch_a,
                run_id,
                from: ANSWERS,
                to: vec![LEAD.to_owned()],
                kind: MessageKind::Message,
                main: true,
                body: &line,
                images: Vec::new(),
                verdict: None,
                author: None,
                thread: None,
            })
            .unwrap();
        let _ = engine
            .store
            .post(Draft {
                channel_id: &ch_a,
                run_id,
                from: AUTOMATION,
                to: vec![USER.to_owned()],
                kind: MessageKind::Message,
                main: true,
                body: "GPT Missing isn't signed in, so the team ran this.",
                images: Vec::new(),
                verdict: None,
                author: None,
                thread: None,
            })
            .unwrap();
        let _ = engine
            .store
            .post(Draft {
                channel_id: &ch_a,
                run_id,
                from: USER,
                to: vec![LEAD.to_owned()],
                kind: MessageKind::Message,
                main: true,
                body: "Check the logs.",
                images: Vec::new(),
                verdict: None,
                author: None,
                thread: None,
            })
            .unwrap();

        let messages = engine.store.messages(&ch_a).unwrap();
        let handoff = handoff::build_bounded_handoff(None, &messages, None);
        assert!(handoff.contains("How often? Daily"), "public answer missing from handoff:\n{handoff}");
        for forbidden in ["haiku", "claude", "gpt missing", "isn't signed in", "which should run it"] {
            assert!(!handoff.to_lowercase().contains(forbidden), "`{forbidden}` leaked into handoff:\n{handoff}");
        }

        let stored_b = engine.store.channel(&ch_b).unwrap();
        let settings = engine.settings().unwrap();
        let ctx_b = engine.context(stored_b, folder.clone(), &settings, "r2".to_owned());
        let peer_read = engine.bridge_read_peer(&ctx_b, &ch_a, Some(10)).unwrap().to_lowercase();
        assert!(peer_read.contains("daily"), "public answer missing from peer read:\n{peer_read}");
        assert!(peer_read.contains("check the logs."), "regular message missing from peer read:\n{peer_read}");
        for forbidden in ["haiku", "gpt missing", "isn't signed in", "which should run it"] {
            assert!(!peer_read.contains(forbidden), "`{forbidden}` leaked into peer read:\n{peer_read}");
        }
        let peer_list = engine.bridge_list_peers(&ctx_b).unwrap().to_lowercase();
        for forbidden in ["haiku", "gpt missing", "isn't signed in", "which should run it"] {
            assert!(!peer_list.contains(forbidden), "`{forbidden}` leaked into peer list:\n{peer_list}");
        }
    }

    #[tokio::test]
    async fn computer_use_denied_in_read_access_and_requires_host_approval_in_auto() {
        use std::collections::HashMap;
        use std::sync::Arc;
        use crate::model::Access;
        use super::ComputerGrant;

        let scratch = tempfile::tempdir().unwrap();
        let engine = Engine::start(scratch.path(), false).unwrap();
        let folder = scratch.path().join("proj");
        std::fs::create_dir_all(&folder).unwrap();
        let proj_cua = project_in(&engine, "cua", Some(&folder)).await;
        let ch = engine.call("channels.create", &json!({"projectId": proj_cua})).await.unwrap()["id"].as_str().unwrap().to_owned();
        let stored = engine.store.channel(&ch).unwrap();
        let mut settings = engine.settings().unwrap();
        settings.computer.claude = true;
        settings.computer.codex = true;
        let ctx = engine.context(stored, folder.clone(), &settings, "run-cua".to_owned());

        // Access::Read must never grant computer use.
        assert!(!ctx.computer_for(ProviderId::Claude, Access::Read));
        assert!(!ctx.computer_for(ProviderId::Codex, Access::Read));
        assert!(ctx.computer_for(ProviderId::Claude, Access::Auto));
        assert!(ctx.computer_for(ProviderId::Claude, Access::Full));

        // Defense in depth: even a Read grant passed to bridge_computer_call is rejected.
        let read_grant = ComputerGrant {
            lease_id: "lease-read".to_owned(),
            channel_id: ch.clone(),
            handle: LEAD.to_owned(),
            agent_name: "Lead".to_owned(),
            access: Access::Read,
            asks: true,
            cwd: folder.clone(),
        };
        let denied = engine
            .bridge_computer_call(
                read_grant,
                crate::mcp::BridgeRequest::ComputerOpenApp {
                    token: "t".to_owned(),
                    command: "true".to_owned(),
                    args: vec![],
                    app: None,
                    cwd: None,
                    env: HashMap::new(),
                    width: None,
                    height: None,
                },
            )
            .await;
        assert!(!denied.ok && denied.text.contains("Read access"), "{}", denied.text);

        // In Access::Auto, computer_open_app must ask the person and respect denial without launching.
        let auto_grant = ComputerGrant {
            lease_id: "lease-auto".to_owned(),
            channel_id: ch.clone(),
            handle: LEAD.to_owned(),
            agent_name: "Lead".to_owned(),
            access: Access::Auto,
            asks: true,
            cwd: folder.clone(),
        };
        let mut env = HashMap::new();
        env.insert("FOO".to_owned(), "bar".to_owned());
        let (eng, grant) = (Arc::clone(&engine), auto_grant.clone());
        let call = tokio::spawn(async move {
            eng.bridge_computer_call(
                grant,
                crate::mcp::BridgeRequest::ComputerOpenApp {
                    token: "t".to_owned(),
                    command: "/bin/echo".to_owned(),
                    args: vec!["hello world".to_owned()],
                    app: None,
                    cwd: None,
                    env,
                    width: None,
                    height: None,
                },
            )
            .await
        });

        let asking = loop {
            if let Some(a) = engine.pending_for(&ch).asking {
                break a;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        };
        assert_eq!(asking.tool, "Open app");
        let lines: Vec<&str> = asking.detail.lines().collect();
        assert_eq!(lines[0], r#"/bin/echo "hello world""#);
        assert!(lines[1].starts_with("Folder: "), "{}", asking.detail);
        assert!(lines.contains(&"FOO=bar"), "{}", asking.detail);
        let app = asking.app.expect("the app it asks to open");
        assert_eq!((app.name.as_str(), app.command.as_deref()), ("echo", Some(r#"FOO=bar /bin/echo "hello world""#)));
        engine.allow(&ch, &asking.id, false, false, None).unwrap();
        let resp = call.await.unwrap();
        assert!(!resp.ok && resp.text.contains("did not allow"), "{}", resp.text);
        assert!(engine.pending_for(&ch).asking.is_none());

        // Nor may it see and control a window that is already open without asking.
        let window = crate::computer::WindowInfo { id: "7".into(), app: "foot".into(), title: "~/secrets".into(), x: 0, y: 0, width: 80, height: 40, background: false, pid: None };
        for allow in [false, true] {
            let (eng, grant, window) = (Arc::clone(&engine), auto_grant.clone(), window.clone());
            let call = tokio::spawn(async move { eng.approve_computer_window(&grant, &window).await });
            let asking = loop {
                if let Some(asking) = engine.pending_for(&ch).asking {
                    break asking;
                }
                tokio::time::sleep(Duration::from_millis(10)).await;
            };
            assert_eq!(asking.tool, super::USE_APP);
            assert!(asking.detail.starts_with("Window: ~/secrets\n"), "{}", asking.detail);
            let app = asking.app.expect("the app it asks to use");
            assert_eq!((app.name.as_str(), app.command.as_deref()), ("foot", Some("~/secrets")));
            engine.allow(&ch, &asking.id, allow, false, None).unwrap();
            assert_eq!(call.await.unwrap().is_ok(), allow);
        }
        let silent = ComputerGrant { asks: false, ..auto_grant };
        assert!(engine.approve_computer_window(&silent, &window).await.unwrap_err().contains("requires approval"));
    }

    /// Project CRUD, picture copy/replace/clear, team inheritance on new team chats, reuse of an empty team chat,
    /// and removing a project with all its chats and folders.
    #[tokio::test]
    async fn projects_crud_pictures_team_inheritance_and_removal() {
        let (scratch, project_dir, engine) = started().await;
        let extra_dir = scratch.path().join("extra");
        std::fs::create_dir_all(&extra_dir).unwrap();
        let png1 = scratch.path().join("one.png");
        let png2 = scratch.path().join("two.jpg");
        std::fs::write(&png1, b"\x89PNG\r\n\x1a\nfirst-logo").unwrap();
        std::fs::write(&png2, b"\xff\xd8\xffsecond-logo").unwrap();

        // Create project with picture.
        let created = engine
            .call("projects.create", &json!({
                "name": "Alpha",
                "folder": project_dir,
                "extraFolders": [extra_dir],
                "seed": "deadbeef",
                "picture": png1,
            }))
            .await
            .unwrap();
        let pid = created["id"].as_str().unwrap().to_owned();
        assert_eq!((created["name"].as_str(), created["seed"].as_str()), (Some("Alpha"), Some("deadbeef")));
        let kept1 = created["picture"].as_str().expect("copied picture path").to_owned();
        assert!(std::path::Path::new(&kept1).is_file());
        assert!(engine.call("images.read", &json!({"path": kept1})).await.unwrap().as_str().unwrap().starts_with("data:image/png;base64,"));

        // Update project: replace picture (old copy removed), rename, change seed; omit folder to keep it.
        let updated = engine
            .call("projects.update", &json!({"id": pid, "name": "Alpha 2", "seed": "cafebabe", "picture": png2}))
            .await
            .unwrap();
        let kept2 = updated["picture"].as_str().expect("new picture path").to_owned();
        assert_ne!(kept1, kept2);
        assert!(!std::path::Path::new(&kept1).exists(), "old picture copy should be removed");
        assert!(std::path::Path::new(&kept2).is_file());
        assert_eq!(updated["folder"], project_dir.display().to_string());
        assert_eq!(updated["name"], "Alpha 2");
        assert_eq!(updated["seed"], "cafebabe");

        // Clear picture with null.
        let cleared = engine.call("projects.update", &json!({"id": pid, "picture": null})).await.unwrap();
        assert_eq!(cleared["picture"], Value::Null);
        assert!(!std::path::Path::new(&kept2).exists());

        // First team chat is created; calling channels.create again while it is still empty reuses it as-is.
        let c1 = engine.call("channels.create", &json!({"projectId": pid})).await.unwrap();
        let c1_id = c1["id"].as_str().unwrap().to_owned();
        let c1_again = engine.call("channels.create", &json!({"projectId": pid})).await.unwrap();
        assert_eq!(c1_again["id"], c1["id"]);

        // Customize c1's team and post a message so it is no longer empty; next team chat copies c1's stored team.
        let custom_lead = json!({"provider": "codex", "model": "gpt-5.4", "effort": "high", "fast": false});
        engine
            .call("team.set", &json!({"channelId": c1_id, "lead": custom_lead, "workers": [custom_lead], "reviewer": null, "review": false, "access": "auto"}))
            .await
            .unwrap();
        engine.store.post(super::written(&c1_id, "r1", "First message", Vec::new())).unwrap();

        let c2 = engine.call("channels.create", &json!({"projectId": pid})).await.unwrap();
        let c2_id = c2["id"].as_str().unwrap().to_owned();
        assert_ne!(c2_id, c1_id);
        assert_eq!(c2["team"]["agents"][0]["provider"], "codex");
        assert_eq!(c2["team"]["agents"][0]["model"], "gpt-5.4");
        assert_eq!(c2["team"]["agents"].as_array().unwrap().len(), 2);

        // Also create a scratch direct chat in this project and verify projects.remove deletes everything.
        let dm = engine.call("dms.create", &json!({"projectId": pid, "provider": "claude", "model": "opus"})).await.unwrap();
        let dm_id = dm["id"].as_str().unwrap().to_owned();
        engine.call("projects.update", &json!({"id": pid, "picture": png1})).await.unwrap();

        engine.call("projects.remove", &json!({"id": pid})).await.unwrap();
        let snap = engine.call("snapshot", &json!({"fast": true})).await.unwrap();
        assert!(snap["projects"].as_array().unwrap().iter().all(|p| p["id"] != pid));
        assert!(snap["channels"].as_array().unwrap().iter().all(|c| c["id"] != c1_id && c["id"] != c2_id && c["id"] != dm_id));
        assert!(!scratch.path().join("data/images").join(&pid).exists());
        assert!(project_dir.is_dir(), "user folder must never be touched");
    }

    /// `dms.create` without a model inherits from the project's newest direct chat, else the newest anywhere, else
    /// the first signed-in CLI's default model.
    #[tokio::test]
    async fn dms_create_falls_back_to_first_signed_in_cli_default() {
        let (_scratch, _project, engine) = started().await;
        {
            let mut providers = held(&engine.providers);
            for p in providers.iter_mut() {
                p.installed = p.id == ProviderId::Codex;
                p.signed_in = p.id == ProviderId::Codex;
                if p.id == ProviderId::Codex {
                    p.models = vec![crate::model::Model {
                        id: "gpt-default".into(),
                        label: "GPT Default".into(),
                        efforts: vec!["low".into(), "high".into()],
                        context_window: None,
                        fast: false,
                        default: true,
                        local: false,
                    }];
                }
            }
        }
        let pid = project_in(&engine, "Solo", None).await;
        let dm = engine.call("dms.create", &json!({"projectId": pid})).await.unwrap();
        assert_eq!(dm["model"], json!({"provider": "codex", "model": "gpt-default", "effort": "default", "fast": false}));
    }

    /// `channels.create` and `dms.create` do not reuse an unsent chat that has a non-blank text draft or draft images.
    #[tokio::test]
    async fn new_chats_do_not_reuse_a_chat_with_a_draft_or_draft_images() {
        let (_scratch, _project, engine) = started().await;
        let pid = project_in(&engine, "Drafts", None).await;
        let img = json!([{"uri": format!("data:image/png;base64,{}", crate::store::encode_base64(b"\x89PNG\r\n\x1a\nhi"))}]);

        // Team chat: blank draft is still reused; non-blank text draft and draft images each force a fresh chat.
        let c1 = engine.call("channels.create", &json!({"projectId": pid})).await.unwrap();
        let c1_id = c1["id"].as_str().unwrap().to_owned();
        engine.call("channels.setDraft", &json!({"id": c1_id, "body": "   \n "})).await.unwrap();
        assert_eq!(engine.call("channels.create", &json!({"projectId": pid})).await.unwrap()["id"], c1_id);

        engine.call("channels.setDraft", &json!({"id": c1_id, "body": "unsent thought"})).await.unwrap();
        let c2 = engine.call("channels.create", &json!({"projectId": pid})).await.unwrap();
        let c2_id = c2["id"].as_str().unwrap().to_owned();
        assert_ne!(c2_id, c1_id);

        engine.call("channels.setDraftImages", &json!({"id": c2_id, "images": img})).await.unwrap();
        let c3 = engine.call("channels.create", &json!({"projectId": pid})).await.unwrap();
        let c3_id = c3["id"].as_str().unwrap().to_owned();
        assert_ne!(c3_id, c2_id);
        assert_ne!(c3_id, c1_id);

        // Direct chat: blank draft is still reused; non-blank text draft and draft images each force a fresh chat.
        let dm1 = engine.call("dms.create", &json!({"projectId": pid, "provider": "claude", "model": "opus"})).await.unwrap();
        let dm1_id = dm1["id"].as_str().unwrap().to_owned();
        engine.call("channels.setDraft", &json!({"id": dm1_id, "body": " \t "})).await.unwrap();
        assert_eq!(
            engine.call("dms.create", &json!({"projectId": pid, "provider": "claude", "model": "opus"})).await.unwrap()["id"],
            dm1_id,
        );

        engine.call("channels.setDraft", &json!({"id": dm1_id, "body": "draft dm"})).await.unwrap();
        let dm2 = engine.call("dms.create", &json!({"projectId": pid, "provider": "claude", "model": "opus"})).await.unwrap();
        let dm2_id = dm2["id"].as_str().unwrap().to_owned();
        assert_ne!(dm2_id, dm1_id);

        engine.call("channels.setDraftImages", &json!({"id": dm2_id, "images": img})).await.unwrap();
        let dm3 = engine.call("dms.create", &json!({"projectId": pid, "provider": "claude", "model": "opus"})).await.unwrap();
        let dm3_id = dm3["id"].as_str().unwrap().to_owned();
        assert_ne!(dm3_id, dm2_id);
        assert_ne!(dm3_id, dm1_id);
    }

    #[tokio::test]
    async fn auto_archive_exemptions_and_setting_values() {
        use super::{Item, CURRENT};
        const HOUR_MS: i64 = 60 * 60 * 1000;
        let (_scratch, project, engine) = started().await;
        let paths = engine.ready().await;
        let pid = project_in(&engine, "Proj", Some(&project)).await;
        let t0 = 1_700_000_000_000i64;

        let make_old = |id: &str, created_at: i64| {
            engine.store.exec_test_sql(&format!(
                "update channels set created_at = {created_at}, replied_at = null, unread_count = 0, waiting = null, paused_until = null, draft = null, has_draft_images = 0 where id = '{id}';"
            ));
        };

        // Empty old chat (no messages) is eligible for auto-archive.
        let empty = channel_in(&engine, &project).await;
        make_old(&empty, t0);

        // Exempt chats:
        let working = channel_in(&engine, &project).await;
        make_old(&working, t0);
        held(&engine.runs).insert(working.clone(), run());

        let queued = channel_in(&engine, &project).await;
        make_old(&queued, t0);
        {
            let mut r = run();
            r.waiting.push(Item::plain("queued".into(), Vec::new(), false, None));
            held(&engine.runs).insert(queued.clone(), r);
        }

        let waiting_q = channel_in(&engine, &project).await;
        make_old(&waiting_q, t0);
        engine.store.exec_test_sql(&format!("update channels set waiting = 0 where id = '{waiting_q}';"));

        let live_ask = channel_in(&engine, &project).await;
        make_old(&live_ask, t0);
        held(&engine.asks).insert(live_ask.clone(), Vec::new());

        let paused = channel_in(&engine, &project).await;
        make_old(&paused, t0);
        // Set far past real wall-clock time so the background `keep_time` loop does not expire it mid-test.
        engine.store.exec_test_sql(&format!(
            "update channels set paused_until = {} where id = '{paused}';",
            crate::store::now() + 100 * HOUR_MS
        ));

        engine.store.exec_test_sql(
            "insert or ignore into authors (id, name, role, provider, model, effort) values (1, 'worker', 1, 0, 'opus', '');",
        );
        let mut task_exempt = Vec::new();
        for status in [0i64, 5, 6, 7] {
            let ch = channel_in(&engine, &project).await;
            make_old(&ch, t0);
            engine.store.exec_test_sql(&format!(
                "insert into tasks (channel_id, id, handle, title, status, writes, request, author_id, created_at, updated_at)
                 values ('{ch}', 1, 'worker-1', 'Open', {status}, 0, 'req', 1, {t0}, {t0});"
            ));
            task_exempt.push(ch);
        }

        let unread = channel_in(&engine, &project).await;
        make_old(&unread, t0);
        engine.store.exec_test_sql(&format!("update channels set unread_count = 1 where id = '{unread}';"));

        let draft = channel_in(&engine, &project).await;
        make_old(&draft, t0);
        engine.store.set_draft(&draft, "half typed").unwrap();

        let draft_img = channel_in(&engine, &project).await;
        make_old(&draft_img, t0);
        engine.store.exec_test_sql(&format!("update channels set has_draft_images = 1 where id = '{draft_img}';"));

        let auto_owner = channel_in(&engine, &project).await;
        make_old(&auto_owner, t0);
        engine.store.exec_test_sql(&format!(
            "insert into automations (id, channel_id, title, prompt, schedule, skills, next_run, created_at)
             values ('auto-1', '{auto_owner}', 'Nightly', 'go', '{{\"every\":\"day\"}}', '[]', {t0}, {t0});"
        ));

        let current_ch = channel_in(&engine, &project).await;
        make_old(&current_ch, t0);
        engine.store.set_setting(CURRENT, &current_ch).unwrap();

        // Setting = 0 (never) archives nothing even after 100 hours.
        engine.call("settings.set", &json!({"autoArchiveHours": 0})).await.unwrap();
        let (archived, _, _) = engine.sweep_archives(t0 + 100 * HOUR_MS, paths).await.unwrap();
        assert!(archived.is_empty());

        // Setting = 72 does not archive at 48h, archives at 72h.
        engine.call("settings.set", &json!({"autoArchiveHours": 72})).await.unwrap();
        assert!(engine.sweep_archives(t0 + 48 * HOUR_MS, paths).await.unwrap().0.is_empty());

        // Setting = 24 archives `empty` at 24h and leaves every exempt chat alone.
        engine.call("settings.set", &json!({"autoArchiveHours": 24})).await.unwrap();
        let (archived, _, _) = engine.sweep_archives(t0 + 24 * HOUR_MS, paths).await.unwrap();
        for (label, exempt) in [
            ("working", &working),
            ("queued", &queued),
            ("waiting_q", &waiting_q),
            ("live_ask", &live_ask),
            ("paused", &paused),
            ("unread", &unread),
            ("draft", &draft),
            ("draft_img", &draft_img),
            ("auto_owner", &auto_owner),
            ("current_ch", &current_ch),
        ] {
            assert!(!engine.store.channel(exempt).unwrap().archived, "exempt chat {label} ({exempt}) must not be auto-archived");
        }
        for (i, exempt) in task_exempt.iter().enumerate() {
            assert!(!engine.store.channel(exempt).unwrap().archived, "exempt task chat idx={i} ({exempt}) must not be auto-archived");
        }
        assert!(engine.store.channel(&empty).unwrap().archived);
        assert_eq!(engine.store.channel(&empty).unwrap().archived_at, Some(t0 + 24 * HOUR_MS));
        assert_eq!(archived, vec![empty.clone()]);

        // Setting = 48 archives a fresh 48h chat (not at 47h), and bringing it back keeps it unarchived.
        let dm = engine.call("dms.create", &json!({"projectId": pid, "provider": "claude", "model": "opus"})).await.unwrap()["id"].as_str().unwrap().to_owned();
        make_old(&dm, t0);
        // `dms.create` may move `current` to the new DM; keep `current_ch` as the open chat for this test.
        engine.store.set_setting(CURRENT, &current_ch).unwrap();
        engine.call("settings.set", &json!({"autoArchiveHours": 48})).await.unwrap();
        assert!(engine.sweep_archives(t0 + 47 * HOUR_MS, paths).await.unwrap().0.is_empty());
        assert_eq!(engine.sweep_archives(t0 + 48 * HOUR_MS, paths).await.unwrap().0, vec![dm.clone()]);
        engine.call("dms.unarchive", &json!({"ids": [dm]})).await.unwrap();
        assert!(!engine.store.channel(&dm).unwrap().archived);
        assert!(engine.store.channel(&dm).unwrap().unarchived_at.is_some());
        // Next sweep 1h later must NOT re-archive the chat that was just brought back.
        assert!(!engine.sweep_archives(t0 + 49 * HOUR_MS, paths).await.unwrap().0.contains(&dm));

        // Setting = 72 archives at 72h.
        let ch72 = channel_in(&engine, &project).await;
        make_old(&ch72, t0);
        engine.call("settings.set", &json!({"autoArchiveHours": 72})).await.unwrap();
        assert!(engine.sweep_archives(t0 + 71 * HOUR_MS, paths).await.unwrap().0.is_empty());
        assert!(engine.sweep_archives(t0 + 72 * HOUR_MS, paths).await.unwrap().0.contains(&ch72));

        // Clean up in-memory mocks so Drop doesn't hold unused ones.
        held(&engine.runs).clear();
        held(&engine.asks).clear();
    }

    #[tokio::test]
    async fn auto_delete_after_30_days_and_keeps_automation_or_unlanded_work() {
        use super::worktrees;
        use std::path::Path;
        const HOUR_MS: i64 = 60 * 60 * 1000;
        const DAY_MS: i64 = 24 * HOUR_MS;
        let (_scratch, project, engine) = started().await;
        let paths = engine.ready().await;
        let t0 = 1_700_000_000_000i64;

        // Setting auto-archive to 0 (never) must NOT stop 30-day deletion of already-archived chats.
        engine.call("settings.set", &json!({"autoArchiveHours": 0})).await.unwrap();

        let old_plain = channel_in(&engine, &project).await;
        let old_auto = channel_in(&engine, &project).await;
        let old_dirty = channel_in(&engine, &project).await;
        let old_unmerged = channel_in(&engine, &project).await;

        engine.store.exec_test_sql(&format!(
            "insert into automations (id, channel_id, title, prompt, schedule, skills, next_run, created_at)
             values ('auto-del', '{old_auto}', 'Keep me', 'go', '{{\"every\":\"day\"}}', '[]', {t0}, {t0});"
        ));

        // Set up real git repo for unlanded work checks.
        let repo = tempfile::tempdir().unwrap();
        let git = |dir: &Path, args: &[&str]| {
            let out = std::process::Command::new("git").args(args).current_dir(dir).output().unwrap();
            assert!(out.status.success(), "git {:?} failed: {}", args, String::from_utf8_lossy(&out.stderr));
        };
        git(repo.path(), &["init", "-b", "main"]);
        git(repo.path(), &["config", "user.email", "test@example.com"]);
        git(repo.path(), &["config", "user.name", "Test"]);
        std::fs::write(repo.path().join("README.md"), "hello\n").unwrap();
        git(repo.path(), &["add", "."]);
        git(repo.path(), &["commit", "-m", "init"]);

        let repo_str = repo.path().to_str().unwrap().replace('\'', "''");

        // Landed as one commit of its own, as a team's work is: nothing is lost with the chat.
        let old_landed = channel_in(&engine, &project).await;
        let landed_wt = worktrees::channel_root(&engine.data_dir, &old_landed).join("team");
        std::fs::create_dir_all(landed_wt.parent().unwrap()).unwrap();
        git(repo.path(), &["worktree", "add", "-b", "feat/landed", landed_wt.to_str().unwrap(), "main"]);
        for part in ["one", "two"] {
            std::fs::write(landed_wt.join(part), part).unwrap();
            git(&landed_wt, &["add", "."]);
            git(&landed_wt, &["commit", "-m", part]);
        }
        git(repo.path(), &["merge", "--squash", "feat/landed"]);
        git(repo.path(), &["commit", "-m", "landed"]);
        engine.store.exec_test_sql(&format!(
            "update channels set folder = '{repo_str}', branch = 'feat/landed', base_branch = 'main' where id = '{old_landed}';"
        ));

        // Dirty worktree chat.
        let dirty_wt = worktrees::channel_root(&engine.data_dir, &old_dirty).join("team");
        std::fs::create_dir_all(dirty_wt.parent().unwrap()).unwrap();
        git(repo.path(), &["worktree", "add", "-b", "feat/dirty", dirty_wt.to_str().unwrap(), "main"]);
        std::fs::write(dirty_wt.join("uncommitted.txt"), "wip\n").unwrap();
        engine.store.exec_test_sql(&format!(
            "update channels set folder = '{repo_str}', branch = 'feat/dirty', base_branch = 'main' where id = '{old_dirty}';"
        ));

        // Unmerged branch chat.
        git(repo.path(), &["branch", "feat/unmerged", "main"]);
        let unmerged_wt = worktrees::channel_root(&engine.data_dir, &old_unmerged).join("team");
        std::fs::create_dir_all(unmerged_wt.parent().unwrap()).unwrap();
        git(repo.path(), &["worktree", "add", unmerged_wt.to_str().unwrap(), "feat/unmerged"]);
        std::fs::write(unmerged_wt.join("ahead.txt"), "new commit\n").unwrap();
        git(&unmerged_wt, &["add", "."]);
        git(&unmerged_wt, &["commit", "-m", "ahead"]);
        engine.store.exec_test_sql(&format!(
            "update channels set folder = '{repo_str}', branch = 'feat/unmerged', base_branch = 'main' where id = '{old_unmerged}';"
        ));

        engine
            .store
            .set_archived_at(&[old_plain.clone(), old_auto.clone(), old_dirty.clone(), old_unmerged.clone(), old_landed.clone()], true, t0)
            .unwrap();

        // At 29 days: nothing is deleted.
        let (_, deleted, _) = engine.sweep_archives(t0 + 29 * DAY_MS, paths).await.unwrap();
        assert!(deleted.is_empty());

        // At 30 days the plain one and the landed one are deleted, but never the one on screen.
        engine.store.set_setting(super::CURRENT, &old_plain).unwrap();
        let (_, deleted, _) = engine.sweep_archives(t0 + 30 * DAY_MS, paths).await.unwrap();
        assert_eq!(deleted, vec![old_landed.clone()]);
        engine.store.set_setting(super::CURRENT, &old_auto).unwrap();
        let (_, deleted, _) = engine.sweep_archives(t0 + 30 * DAY_MS, paths).await.unwrap();
        assert_eq!(deleted, vec![old_plain.clone()]);
        assert!(engine.store.channel(&old_plain).is_err());
        assert!(engine.store.channel(&old_auto).is_ok());
        assert!(engine.store.channel(&old_dirty).is_ok());
        assert!(engine.store.channel(&old_unmerged).is_ok());

        // Opening, writing to, unarchiving, and removing a packed chat via RPC.
        let packed_chat = channel_in(&engine, &project).await;
        engine.store.post(super::written(&packed_chat, "r1", "hello packed", Vec::new())).unwrap();
        engine.store.set_archived(std::slice::from_ref(&packed_chat), true).unwrap();
        assert!(engine.store.pack_channel(&packed_chat).unwrap());
        assert!(engine.store.is_packed(&packed_chat));

        // Opening via call_wire unpacks it while keeping it archived.
        let wire = engine.call_wire(&json!(1), "channels.open", &json!({"id": packed_chat, "setCurrent": false})).await;
        let parsed: Value = serde_json::from_str(&wire).unwrap();
        assert_eq!(parsed["ok"], true);
        assert_eq!(parsed["result"]["messages"].as_array().unwrap().len(), 1);
        assert!(engine.store.channel(&packed_chat).unwrap().archived);
        assert!(!engine.store.is_packed(&packed_chat));

        // Re-pack, then send writes to it and unarchives it.
        assert!(engine.store.pack_channel(&packed_chat).unwrap());
        held(&engine.runs).insert(packed_chat.clone(), run());
        engine.call("send", &json!({"channelId": packed_chat, "body": "back from pack", "queue": true})).await.unwrap();
        held(&engine.runs).remove(&packed_chat);
        assert!(!engine.store.channel(&packed_chat).unwrap().archived);
        assert!(!engine.store.is_packed(&packed_chat));
        assert_eq!(engine.store.messages(&packed_chat).unwrap().len(), 2);

        // Re-archive, pack, and remove directly while packed.
        engine.store.set_archived(std::slice::from_ref(&packed_chat), true).unwrap();
        assert!(engine.store.pack_channel(&packed_chat).unwrap());
        engine.call("channels.remove", &json!({"id": packed_chat})).await.unwrap();
        assert!(engine.store.channel(&packed_chat).is_err());
        assert!(!engine.store.is_packed(&packed_chat));
    }

    #[tokio::test]
    async fn always_allow_rules_match_persist_and_remove() {
        use crate::model::{Agent, AskApp, ChannelKind, Role};
        use crate::providers;
        use std::collections::HashMap;
        use std::path::Path;

        let data = tempfile::tempdir().unwrap();
        let engine = Engine::start(data.path(), false).unwrap();
        let p1 = engine.call("projects.create", &json!({"name": "Alpha"})).await.unwrap()["id"].as_str().unwrap().to_owned();
        let p2 = engine.call("projects.create", &json!({"name": "Beta"})).await.unwrap()["id"].as_str().unwrap().to_owned();
        let ch1 = engine.call("channels.create", &json!({"projectId": p1})).await.unwrap()["id"].as_str().unwrap().to_owned();
        let ch1b = engine.store.add_channel(&p1, ChannelKind::Channel, "Second", None, None, false).unwrap().id;
        let ch2 = engine.call("channels.create", &json!({"projectId": p2})).await.unwrap()["id"].as_str().unwrap().to_owned();
        let lead = Agent {
            handle: "lead".into(),
            role: Role::Lead,
            name: "Claude".into(),
            provider: ProviderId::Claude,
            model: "default".into(),
            effort: "default".into(),
            fast: false,
        };

        let claude_ask = |id: &str, tool: &str, input: Value| {
            let (to, rx) = tokio::sync::mpsc::unbounded_channel::<String>();
            let ev = json!({"type": "control_request", "request_id": id, "request": {"subtype": "can_use_tool", "tool_name": tool, "display_name": tool, "input": input}});
            let asked = providers::Asked::read(&ev, to.downgrade()).unwrap();
            (asked, to, rx)
        };
        let codex_ask = |tool: &str, input: Value| {
            let (tx, rx) = tokio::sync::oneshot::channel::<bool>();
            let asked = providers::Asked::by_codex(&json!({"tool_name": tool, "tool_input": input}), tx).unwrap();
            (asked, rx)
        };

        // Pending twins in the same project are answered when one is Always-allowed; another project stays pending.
        let (a1, _k1, mut r1) = claude_ask("cmd-1", "Bash", json!({"command": "git push"}));
        let (a1_twin, mut r1_twin) = codex_ask("Bash", json!({"command": "git push"}));
        let (a2_other, mut r2_other) = codex_ask("Bash", json!({"command": "git push"}));
        engine.asks_person(&ch1, &lead, a1);
        engine.asks_person(&ch1b, &lead, a1_twin);
        engine.asks_person(&ch2, &lead, a2_other);
        assert_eq!(engine.pending_for(&ch1).asking.as_ref().unwrap().always.as_deref(), Some("git push"));

        engine.call("channels.allow", &json!({"channelId": ch1, "id": "cmd-1", "allow": true, "always": true})).await.unwrap();
        assert!(r1.try_recv().unwrap().contains("\"allow\""));
        assert_eq!(r1_twin.try_recv().unwrap(), true);
        assert!(engine.pending_for(&ch1b).asking.is_none());
        // Other project still asks.
        assert!(r2_other.try_recv().is_err());
        assert!(engine.pending_for(&ch2).asking.is_some());

        // Exact match only: another `git push` in project 1 auto-allows with no UI/flicker; variants still ask.
        let mut events = engine.events.subscribe();
        let (exact, mut rx_exact) = codex_ask("Bash", json!({"command": "git push"}));
        engine.asks_person(&ch1, &lead, exact);
        assert_eq!(rx_exact.try_recv().unwrap(), true);
        assert!(engine.pending_for(&ch1).asking.is_none());
        assert!(events.try_recv().is_err(), "matched rule must not emit a channel event flicker");

        for variant in ["git push --force", "git push && rm x"] {
            let (q, mut rx) = codex_ask("Bash", json!({"command": variant}));
            engine.asks_person(&ch1, &lead, q);
            assert!(rx.try_recv().is_err(), "{variant} must still ask");
            let asking_id = engine.pending_for(&ch1).asking.unwrap().id;
            engine.call("channels.allow", &json!({"channelId": ch1, "id": asking_id, "allow": false})).await.unwrap();
        }

        // Tool-wide MCP rule per provider: Claude rule covers different inputs in Claude, not Codex.
        let (m1, _km1, mut rm1) = claude_ask("mcp-1", "mcp__notes__add", json!({"text": "first"}));
        engine.asks_person(&ch1, &lead, m1);
        assert_eq!(engine.pending_for(&ch1).asking.as_ref().unwrap().always.as_deref(), Some("add from notes"));
        engine.call("channels.allow", &json!({"channelId": ch1, "id": "mcp-1", "allow": true, "always": true})).await.unwrap();
        assert!(rm1.try_recv().unwrap().contains("\"allow\""));

        let (m2, _km2, mut rm2) = claude_ask("mcp-2", "mcp__notes__add", json!({"text": "second"}));
        engine.asks_person(&ch1, &lead, m2);
        assert!(rm2.try_recv().unwrap().contains("\"allow\""));

        let (m_codex, mut rm_codex) = codex_ask("mcp__notes__add", json!({"text": "first"}));
        engine.asks_person(&ch1, &lead, m_codex);
        assert!(rm_codex.try_recv().is_err(), "Claude MCP rule must not cover Codex");
        let codex_id = engine.pending_for(&ch1).asking.unwrap().id;
        engine.call("channels.allow", &json!({"channelId": ch1, "id": codex_id, "allow": false})).await.unwrap();

        // App rule covers Open app + Use app, NOT open with a command; user-writable app never gets an app rule.
        let installed_open = crate::apps::Described {
            app: AskApp { name: "Calculator".into(), icon: Some("data:image/png;base64,AA==".into()), command: None },
            identity: Some("/System/Applications/Calculator.app".into()),
        };
        let installed_window = crate::apps::Described {
            app: AskApp { name: "Calculator".into(), icon: Some("data:image/png;base64,AA==".into()), command: Some("Calc".into()) },
            identity: Some("/System/Applications/Calculator.app".into()),
        };
        let installed_with_args = crate::apps::Described {
            app: AskApp { name: "Calculator".into(), icon: Some("data:image/png;base64,AA==".into()), command: Some("Calculator --flag".into()) },
            identity: Some("/System/Applications/Calculator.app".into()),
        };
        let user_writable = crate::apps::Described {
            app: AskApp { name: "Fake".into(), icon: None, command: Some("/Users/me/Fake.app".into()) },
            identity: None,
        };
        let open_rule = super::open_app_allow_rule(&installed_open, "Calculator", &[], Path::new("/tmp"), &HashMap::new()).unwrap();
        let use_rule = super::window_allow_rule(&installed_window).unwrap();
        let args_rule = super::open_app_allow_rule(&installed_with_args, "Calculator", &["--flag".into()], Path::new("/tmp"), &HashMap::new()).unwrap();
        let user_open_rule = super::open_app_allow_rule(&user_writable, "/Users/me/Fake.app", &[], Path::new("/tmp"), &HashMap::new()).unwrap();
        assert_eq!((open_rule.kind.as_str(), open_rule.key.as_str(), open_rule.project), ("app", "/System/Applications/Calculator.app", false));
        assert_eq!((use_rule.kind.as_str(), use_rule.key.as_str(), use_rule.project), ("app", "/System/Applications/Calculator.app", false));
        assert_eq!(args_rule.kind, "command");
        assert!(args_rule.project);
        assert_eq!(args_rule.detail.as_deref(), Some("Calculator --flag"));
        assert_eq!(user_open_rule.kind, "command");
        assert!(super::window_allow_rule(&user_writable).is_none());

        // Keeping the app rule covers Use app (even in another project!) but NOT open with a command.
        let (tx_open, mut rx_open) = tokio::sync::oneshot::channel::<bool>();
        let q_open = providers::Asked::by_computer("app-1".into(), "Open app", installed_open.app.clone(), "Calculator".into(), Some(open_rule.clone()), tx_open);
        engine.asks_person(&ch1, &lead, q_open);
        assert_eq!(engine.pending_for(&ch1).asking.as_ref().unwrap().always.as_deref(), Some("Calculator"));
        engine.call("channels.allow", &json!({"channelId": ch1, "id": "app-1", "allow": true, "always": true})).await.unwrap();
        assert_eq!(rx_open.try_recv().unwrap(), true);

        let (tx_use, mut rx_use) = tokio::sync::oneshot::channel::<bool>();
        let q_use = providers::Asked::by_computer("app-2".into(), "Use app", installed_window.app.clone(), "Window: Calc".into(), Some(use_rule.clone()), tx_use);
        engine.asks_person(&ch2, &lead, q_use);
        assert_eq!(rx_use.try_recv().unwrap(), true);

        let (tx_args, mut rx_args) = tokio::sync::oneshot::channel::<bool>();
        let q_args = providers::Asked::by_computer("app-3".into(), "Open app", installed_with_args.app.clone(), "Calculator --flag".into(), Some(args_rule), tx_args);
        engine.asks_person(&ch1, &lead, q_args);
        assert!(rx_args.try_recv().is_err(), "app rule must not cover opening with a command");
        engine.call("channels.allow", &json!({"channelId": ch1, "id": "app-3", "allow": false})).await.unwrap();

        // approvals.list returns newest first with project names; approvals.remove asks again.
        let listed = engine.call("approvals.list", &json!({})).await.unwrap();
        let items = listed.as_array().unwrap();
        assert_eq!(items.len(), 3);
        assert_eq!(items[0]["kind"], "app");
        assert_eq!(items[0]["name"], "Calculator");
        assert!(items[0].get("project").is_none());
        assert_eq!(items[1]["kind"], "tool");
        assert_eq!(items[1]["project"], "Alpha");
        assert_eq!(items[2]["kind"], "command");
        assert_eq!(items[2]["project"], "Alpha");

        let cmd_rule_id = items[2]["id"].as_str().unwrap().to_owned();
        let after_remove = engine.call("approvals.remove", &json!({"id": cmd_rule_id})).await.unwrap();
        assert_eq!(after_remove.as_array().unwrap().len(), 2);
        let (q_again, mut rx_again) = codex_ask("Bash", json!({"command": "git push"}));
        engine.asks_person(&ch1, &lead, q_again);
        assert!(rx_again.try_recv().is_err(), "removed rule must ask again");
        let again_id = engine.pending_for(&ch1).asking.unwrap().id;
        engine.call("channels.allow", &json!({"channelId": ch1, "id": again_id, "allow": false})).await.unwrap();

        // Persisted over an engine restart.
        drop(engine);
        let restarted = Engine::start(data.path(), false).unwrap();
        let persisted = restarted.call("approvals.list", &json!({})).await.unwrap();
        assert_eq!(persisted.as_array().unwrap().len(), 2);
        let (m3, _km3, mut rm3) = claude_ask("mcp-3", "mcp__notes__add", json!({"text": "after restart"}));
        restarted.asks_person(&ch1, &lead, m3);
        assert!(rm3.try_recv().unwrap().contains("\"allow\""));

        // Project removal removes that project's rules while keeping global app rules.
        restarted.call("projects.remove", &json!({"id": p1})).await.unwrap();
        let after_proj = restarted.call("approvals.list", &json!({})).await.unwrap();
        let after_proj = after_proj.as_array().unwrap();
        assert_eq!(after_proj.len(), 1);
        assert_eq!(after_proj[0]["kind"], "app");
    }

}
