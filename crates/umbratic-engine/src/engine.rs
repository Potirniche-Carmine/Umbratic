//! The engine itself: it answers the interface's requests and runs the teams.
//!
//! A channel's lead is its front desk. What reaches it (the person's messages, workers' reports, the person's replies
//! in a task's thread, a task that failed) waits in the channel's inbox, and the lead takes it all in its next turn,
//! one turn at a time. It answers the person itself, and hands work out with the tools Umbratic gives it over the MCP
//! bridge: a task runs in the background on a worker, in a thread of its own, and its report comes back to the lead's
//! inbox. Finishing a task brings its work into the channel's branch and, with a reviewer on the team, has it checked.
//! A DM's agent works alone, and spawns subagents over the same bridge.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicI64, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant};

use futures_util::future::join_all;
use serde::Serialize;
use serde_json::{json, Value};
use tokio::io::{AsyncBufReadExt, AsyncRead, AsyncWriteExt};
use tokio::sync::{broadcast, Notify};
use tokio::task::JoinHandle;

use crate::documents;
use crate::handoff;
use crate::model::{
    Access, Activity, Agent, Author, BrowserSettings, Channel, ChannelKind, ComputerSettings, ContextUsage, FileView, ImageAttachment, Landing, LandingAction,
    LandingStatus, Message, MessageImage, MessageKind, Provider, ProviderId, Role, Settings, SkillText, Snapshot, Task, TaskLanding, TaskLandingStatus,
    TaskStatus, Team, Verdict, DEFAULT, LEAD, REVIEWER, USER,
};
use crate::providers::{self, Heard, McpCommand, Paths, Steering, Turn};
use crate::seating;
use crate::skills;
use crate::store::{random_id, Draft, SeatState, Store, StoredChannel, StoredTask};
use crate::team;
use crate::worktrees::{self, ActiveWorktree, FolderBaseline, MergeOutcome};

mod approvals;
mod archives;
mod automations;
mod chats;
mod clis;
mod events;
mod landing;
mod limits;
mod rpc;
mod runs;
mod tasks;
mod turns;

mod sign_in;
mod snapshot;
mod start;
mod steps;
mod workspace_files;

#[cfg(test)]
use runs::written;
use runs::{split_waiting, Context, Item, Run};
use tasks::{ActiveReview, Worker};
use turns::Asks;

pub use events::{event_line, stream_line, stream_subject, About, BroadcastEvent, LogTarget, StepWatch, StreamUpdate, Words};

#[cfg(test)]
use approvals::answered_line;
use clis::{Jobs, Kept};
#[cfg(test)]
use sign_in::{sign_in_signals, SignInSignal};
use snapshot::KeptContext;
use steps::StepWriter;
use workspace_files::{browse, find_file, WorkspaceFile};
#[cfg(test)]
use workspace_files::{read_file, strip_line_suffix, MAX_FILE_BYTES};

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

/// Waits until `clock` says `at`, in milliseconds since 1970, looking at it at least every `nap`: a sleep does not
/// count the time the computer itself is asleep.
async fn until(at: i64, nap: Duration, clock: impl Fn() -> i64) {
    while let Some(left) = u64::try_from(at - clock()).ok().filter(|left| *left > 0) {
        tokio::time::sleep(Duration::from_millis(left).min(nap)).await;
    }
}
/// What a DM is called until its first message names it.
const NEW_CHAT: &str = "New chat";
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

/// What time it is, in milliseconds since 1970: the system's clock, or a test's.
pub type Clock = Arc<dyn Fn() -> i64 + Send + Sync>;

type PendingAsk = (String, String, providers::Asked);

#[derive(Clone, Copy)]
enum Choice {
    Deny,
    Once,
    Always,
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
    /// Read and publish together so a slow startup snapshot cannot overwrite a later team change.
    publishing: Mutex<()>,
    /// Active `steps.watch` subscriptions across connected WebSocket windows.
    step_watchers: events::StepWatchers,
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
    asks: Mutex<HashMap<String, Vec<PendingAsk>>>,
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
    /// Ahead-of-time preview thumbnails for artifacts (`previews.rs`).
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
    /// Dedicated background writer coalescing agent steps into SQLite WAL transactions.
    steps: StepWriter,
    /// Latest live streaming text per `(channel_id, handle)` so switching to a streaming chat can replay it.
    streams: Mutex<HashMap<(String, String), String>>,
    /// Monotonic sequence for deferred `current` channel updates so rapid switches never overwrite the newest channel.
    open_write_seq: AtomicU64,
    /// When each archived chat was last opened or read, so the hourly sweep waits before re-packing it.
    archived_opened: Mutex<HashMap<String, i64>>,
}

/// An agent of a channel: the channel's id and the agent's handle.
type Member = (String, String);
/// A task of a channel: the channel's id and the task's number.
type TaskKey = (String, String);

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
    format!("\0open_app\0{}", json!({"command": command.trim(), "args": args, "env": env, "cwd": cwd.to_string_lossy()}))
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

type Answer<T = Value> = Result<T, String>;

fn held<T>(lock: &Mutex<T>) -> MutexGuard<'_, T> {
    lock.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
}

/// The CLIs that are signed in, each with the models it lists.
fn connected(providers: &[Provider]) -> Vec<seating::Connected<'_>> {
    providers.iter().filter(|provider| provider.connection.signed_in).map(|provider| seating::Connected { id: provider.id, models: &provider.models }).collect()
}

/// A name the person gave, at most 80 characters.
fn named(name: &str, what: &str) -> Answer<String> {
    let name = name.trim();
    if name.is_empty() {
        Err(format!("Give the {what} a name."))
    } else {
        Ok(name.chars().take(80).collect())
    }
}

/// A chat's extra folders as it keeps them: each an absolute one on this computer, once, and none the folder it works in.
fn distinct_extra_folders(folder: Option<&str>, extra: &[String]) -> Answer<Vec<String>> {
    let mut kept: Vec<String> = Vec::with_capacity(extra.len());
    for path in extra {
        if Some(path.as_str()) != folder && !kept.contains(path) {
            kept.push(folder_at(path)?);
        }
    }
    Ok(kept)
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

impl Engine {
    /// Starts the internal `127.0.0.1` loopback listener for `--mcp-bridge` / `--mcp-computer` connections once on demand.
    fn ensure_bridge_listener<'a>(self: &'a Arc<Self>) -> std::pin::Pin<Box<dyn std::future::Future<Output = Result<u16, String>> + Send + 'a>> {
        Box::pin(async move {
            self.bridge_port
                .get_or_try_init(|| async {
                    let listener = tokio::net::TcpListener::bind(("127.0.0.1", 0))
                        .await
                        .map_err(|error| format!("Could not start internal MCP bridge listener: {error}."))?;
                    let port = listener.local_addr().map_err(|error| format!("Could not inspect internal MCP bridge port: {error}."))?.port();
                    tokio::spawn(Self::listen_bridge(Arc::downgrade(self), listener));
                    Ok(port)
                })
                .await
                .copied()
        })
    }

    async fn listen_bridge(weak: std::sync::Weak<Self>, listener: tokio::net::TcpListener) {
        while let Ok((stream, _)) = listener.accept().await {
            let _ = stream.set_nodelay(true);
            let Some(engine) = weak.upgrade() else { break };
            tokio::spawn(engine.handle_bridge_connection(stream));
        }
    }

    async fn read_bridge_line<R: AsyncRead + Unpin>(reader: &mut tokio::io::BufReader<R>, limit: usize) -> Result<Option<String>, String> {
        let mut buf = Vec::new();
        loop {
            let available = reader.fill_buf().await.map_err(|error| format!("Bridge read failed: {error}."))?;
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
                        let _ = Self::write_bridge_reply(&mut write_half, &crate::mcp::BridgeResponse::err("Timed out waiting for bridge request.")).await;
                    }
                    return;
                }
            };
            handled_any = true;

            let request: crate::mcp::BridgeRequest = match serde_json::from_str(&line) {
                Ok(request) => request,
                Err(error) => {
                    let _ = Self::write_bridge_reply(&mut write_half, &crate::mcp::BridgeResponse::err(format!("Invalid bridge request: {error}."))).await;
                    return;
                }
            };

            let presented_token = request.token();
            if request.is_computer() {
                let grant = {
                    let grants = held(&self.computer_grants);
                    grants.iter().find(|(secret, _)| crate::mcp::ct_eq(secret.as_bytes(), presented_token.as_bytes())).map(|(_, grant)| grant.clone())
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
                grants.iter().find(|(secret, _)| crate::mcp::ct_eq(secret.as_bytes(), presented_token.as_bytes())).map(|(_, grant)| grant.clone())
            };

            // Subagents' reports outlive the call that asked for them: when the agent's turn is interrupted while they
            // work (the person steering it), its CLI and this connection go, and the reports go to its next turn.
            let spawned = matches!(request, crate::mcp::BridgeRequest::SpawnAgents { .. })
                .then(|| grant.as_ref().map(|grant| grant.context.channel_id.clone()))
                .flatten();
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
        (command, args): (&str, &[String]),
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
            let project_id = if rule.project { self.store.channel(&grant.channel_id).ok().map(|ch| ch.project_id) } else { None };
            if self.rule_matches(rule, project_id.as_deref()) {
                return Ok(());
            }
        }
        if !grant.asks {
            return Err("Opening an app requires approval in Auto access.".to_owned());
        }
        self.approved(grant, "Open app", (described.app, detail), rule)
            .await
            .then_some(())
            .ok_or_else(|| "The person did not allow opening that app.".to_owned())
    }

    /// Prompts the person before `computer_attach_window` lets an agent see and control a window they have open.
    async fn approve_computer_window(self: &Arc<Self>, grant: &ComputerGrant, window: &crate::computer::WindowInfo) -> Result<(), String> {
        if grant.access != Access::Auto {
            return Ok(());
        }
        let described = {
            let (pid, app, title) = (window.pid, window.app.clone(), window.title.clone());
            tokio::task::spawn_blocking(move || crate::apps::describe_window(pid, &app, &title))
        };
        let described = match tokio::time::timeout(Duration::from_secs(4), described).await {
            Ok(Ok(described)) => described,
            _ => {
                let name = if window.app.trim().is_empty() { &window.title } else { &window.app };
                crate::apps::Described {
                    app: crate::model::AskApp {
                        name: name.trim().to_owned(),
                        icon: None,
                        command: Some(window.title.trim().to_owned()).filter(|title| !title.is_empty()),
                    },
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
        self.approved(grant, USE_APP, (described.app, detail), rule).await.then_some(()).ok_or_else(|| "The person did not allow using that app.".to_owned())
    }

    /// Asks the person about an app and waits for the answer. The question goes when the agent stops waiting for it.
    async fn approved(
        self: &Arc<Self>,
        grant: &ComputerGrant,
        tool: &str,
        (app, detail): (crate::model::AskApp, String),
        always: Option<providers::AllowRule>,
    ) -> bool {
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
        let asked = providers::Asked::by_computer(ask_id.clone(), (tool, detail), app, always, tx);
        let mut guard = UnaskGuard { engine: self, channel_id: &grant.channel_id, handle: &grant.handle, ask_id, armed: true };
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
                    if let Err(error) = self.approve_computer_open_app(&grant, (&command, &args), &cwd, &env).await {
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
                    if let Err(error) = self.approve_computer_window(&grant, &window).await {
                        return BridgeResponse::err(error);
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
            Asked::ComputerDrag { session_id, x1, y1, x2, y2, screenshot, .. } => action_reply(
                &format!("Dragged ({x1}, {y1}) -> ({x2}, {y2})."),
                self.computers.drag(&grant.lease_id, &session_id, x1, y1, x2, y2, screenshot).await,
            ),
            Asked::ComputerScroll { session_id, x, y, delta_x, delta_y, screenshot, .. } => action_reply(
                &format!("Scrolled ({delta_x}, {delta_y}) at ({x}, {y})."),
                self.computers.scroll(&grant.lease_id, &session_id, x, y, delta_x, delta_y, screenshot).await,
            ),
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
            Asked::ListProviders { .. }
            | Asked::SpawnAgents { .. }
            | Asked::NameChat { .. }
            | Asked::StartTask { .. }
            | Asked::MessageTask { .. }
            | Asked::FinishTask { .. }
            | Asked::StopTask { .. }
            | Asked::ReadSkill { .. }
            | Asked::SaveSkill { .. }
            | Asked::Schedule { .. }
            | Asked::Unschedule { .. }
            | Asked::ListSchedules { .. }
            | Asked::ScheduleModels { .. }
            | Asked::ListPeers { .. }
            | Asked::ReadPeer { .. }
            | Asked::MessagePeer { .. }
            | Asked::AddServer { .. }
            | Asked::ReadNotes { .. }
            | Asked::WriteNotes { .. }
            | Asked::ListArtifacts { .. }
            | Asked::SaveArtifact { .. } => BridgeResponse::err("That tool is not a computer-use tool."),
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
            Asked::StartTask { title, prompt, writes, worker, skills, .. } => {
                self.start_task(&context, (&title, &prompt), (writes, worker.as_deref()), &skills).await
            }
            Asked::MessageTask { task, body, .. } => self.message_task(&context, &task, &body).await,
            Asked::FinishTask { task, .. } => self.finish_task(&context, &task).await,
            Asked::StopTask { task, .. } => {
                let res =
                    self.stop_task(&context.channel_id, &task).await.map(|kept| format!("Stopped {}.", team::named_task(&kept.task.id, &kept.task.title)));
                self.dispatch_queued(&context).await;
                res
            }
            Asked::ReadSkill { name, .. } => skills::get(&self.skills_folder(), &name).map(|skill| skill.body),
            Asked::SaveSkill { name, description, body, .. } => self.lead_saves_skill(&context, &name, &description, &body),
            Asked::Schedule { title, prompt, schedule, skills, model, .. } => self.lead_schedules(&context, (&title, &prompt), schedule, (&skills, model)),
            Asked::Unschedule { id, .. } => self.lead_unschedules(&context, &id),
            Asked::ListSchedules { .. } => self.lead_lists_schedules(&context),
            Asked::ScheduleModels { .. } => Ok(self.lead_schedule_models()),
            Asked::ComputerListWindows { .. }
            | Asked::ComputerOpenApp { .. }
            | Asked::ComputerAttachWindow { .. }
            | Asked::ComputerScreenshot { .. }
            | Asked::ComputerClick { .. }
            | Asked::ComputerMove { .. }
            | Asked::ComputerDrag { .. }
            | Asked::ComputerScroll { .. }
            | Asked::ComputerType { .. }
            | Asked::ComputerPressKey { .. }
            | Asked::ComputerWait { .. }
            | Asked::ComputerClose { .. } => Err("That tool is not available here.".to_owned()),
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
                let list = self.change_environments("environments.add", &json!({"ssh": destination, "name": name.unwrap_or_default(), "identity": key}))?;
                list.into_iter().last().ok_or("The server could not be kept.")?
            }
        };
        self.servers
            .open(&environment)
            .await
            .map_err(|why| format!("{} is under Environments, but Umbratic could not start there: {why}", environment.name))?;
        Ok(format!(
            "{} is ready: Umbratic {} runs there. The person can open it under Environments in the sidebar.",
            environment.name,
            env!("CARGO_PKG_VERSION")
        ))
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
            return Err(format!("Peer message depth limit ({MAX_PEER_DEPTH}) reached; reply directly instead."));
        }
        let mut next_chain = chain;
        next_chain.push(context.channel_id.clone());

        let current_name = self.store.channel(&context.channel_id).map(|ch| ch.name).unwrap_or_else(|_| context.channel_name.clone());
        let sender_author = context.team.first().map(Author::from);
        let sender_label = if current_name == NEW_CHAT { context.team.first().map(|a| a.name.clone()).unwrap_or(current_name) } else { current_name };
        let sender_cli = context.team.first().map(|a| format!("{} ({})", a.name, a.model)).unwrap_or_else(|| "Agent".to_owned());
        let posted_body = format!("[From {sender_label}]: {message}");
        let target_prompt = format!("Message from peer chat {sender_label} ({sender_cli}, id: {}) working in the same project:\n{message}", context.channel_id);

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
                    let said = if target.kind == ChannelKind::Dm { team::followup_prompt(std::slice::from_ref(&target_prompt)) } else { target_prompt.clone() };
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
                        run.steer();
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
                    let mut items: Vec<Item> = target.paused_items.iter().map(|(text, person)| Item::plain(text.clone(), Vec::new(), *person, None)).collect();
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
                    self.start_run(&mut runs, self.context(target.clone(), target_folder, &settings, run_id), items);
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
        let kept = crate::artifacts::save(&self.data_dir, (&project, &context.channel_id, provider), (title, id), &context.team_cwd.join(path), &within)?;
        crate::previews::warm_file(self.previews.clone(), self.data_dir.clone(), PathBuf::from(&kept.path), vec![false, true]);
        self.emit("artifacts", &json!({"projectId": project}));
        Ok(format!("Kept as artifact {}, at {}", kept.id, kept.path))
    }

    /// An artifact's file as the viewer shows it: a page whole, however long.
    /// Whether `path` is the file of an artifact.
    pub fn holds_artifact(&self, path: &str) -> bool {
        crate::artifacts::holds(&self.data_dir, Path::new(path))
    }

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

    async fn write_bridge_reply<W: tokio::io::AsyncWrite + Unpin>(writer: &mut W, response: &crate::mcp::BridgeResponse) -> Result<(), String> {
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
                    "signedIn": provider.connection.signed_in,
                    "connected": provider.installed && provider.connection.signed_in,
                    "defaultModel": default_model,
                    "models": models,
                })
            })
            .collect();
        let lines: Vec<String> = providers
            .iter()
            .map(|provider| {
                let status = if provider.installed && provider.connection.signed_in {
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

    async fn bridge_spawn_agents(self: &Arc<Self>, grant: BridgeGrant, specs: Vec<crate::mcp::SpawnAgentSpec>) -> crate::mcp::BridgeResponse {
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
        let parent_local = (lead_agent.provider == ProviderId::OpenCode).then(|| crate::local::named(&lead_agent.model).map(str::to_owned)).flatten();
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
                        return crate::mcp::BridgeResponse::err(format!(
                            "Unknown provider `{name}`. Available providers: claude, codex, antigravity, grok, opencode."
                        ));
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
            if !provider_info.connection.signed_in {
                return crate::mcp::BridgeResponse::err(format!("{} is not signed in. Reconnect it in Connections first.", provider_info.name));
            }

            let (model, effort, fast) =
                match resolve_subagent_seat(&lead_agent, provider_id, &provider_info.models, spec.model.as_deref(), spec.effort.as_deref()) {
                    Ok(seat) => seat,
                    Err(text) => return crate::mcp::BridgeResponse::err(text),
                };
            if provider_id == ProviderId::OpenCode && parent_local.as_deref().zip(crate::local::named(&model)).is_some_and(|(parent, target)| parent != target)
            {
                return crate::mcp::BridgeResponse::err(
                    "Only one local model can be loaded at a time, so a local model cannot spawn a subagent on a different local model.",
                );
            }
            let num = grant.subagent_seq.fetch_add(1, Ordering::SeqCst) + 1;
            let handle = format!("subagent-{num}");
            let agent = Agent { handle, role: Role::Worker, name: provider_info.name.clone(), provider: provider_id, model, effort, fast };
            planned.push((agent, spec));
        }

        let runs = planned.into_iter().map(|plan| self.clone().run_mcp_subagent(context.clone(), lead_author.clone(), plan, grant.cancel.clone()));
        let results = join_all(runs).await;
        let ok = results.iter().any(|item| item.succeeded);
        let reports = results.into_iter().map(|item| item.summary).collect::<Vec<_>>().join("\n\n---\n\n");
        crate::mcp::BridgeResponse { ok, text: format!("{}\n\n{reports}", team::subagent_reports(&context.person)), image: None }
    }

    /// One turn of an agent of a channel that keeps no session of the channel's (a subagent, a task's worker, the
    /// reviewer), with what it does kept in its log under `run_id`. It ends when `cancel` is notified.
    async fn agent_turn(self: &Arc<Self>, context: &Context, agent: &Agent, turn: Turn<'_>, cancel: &Notify) -> Answer<providers::Reply> {
        let (channel_id, run_id) = (&context.channel_id, &context.run_id);
        let after = self.store.newest(channel_id).unwrap_or(0);
        let told = AtomicBool::new(false);
        let _asking = Asks { engine: self, channel_id, handle: &agent.handle };
        let reply = tokio::select! {
            biased;
            _ = cancel.notified() => Err("Stopped before finishing.".to_owned()),
            outcome = providers::run(self.paths(), turn, |heard| match heard {
                Heard::Doing(note) => self.doing(channel_id, &agent.handle, Some(note)),
                Heard::Did(batch) => {
                    self.enqueue_steps((channel_id, run_id), &agent.handle, after, batch);
                }
                Heard::Limits(limits) => {
                    told.store(true, Ordering::Relaxed);
                    self.limits(agent.provider, limits, false);
                }
                // What it told by itself, as it asked the person something, stays in its log.
                Heard::Said(text) => self.enqueue_steps((channel_id, run_id), &agent.handle, after, vec![providers::Did::wrote(text)]),
                Heard::Usage(_) | Heard::Session(_) | Heard::Stream(_) => {}
                Heard::Speed(rate) => self.speed_note(channel_id, &agent.handle, rate),
                Heard::Asks(asked) => self.asks_person(channel_id, agent, *asked),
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
        (agent, spec): (Agent, crate::mcp::SpawnAgentSpec),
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

        let label = spec.label.as_deref().map(str::trim).filter(|label| !label.is_empty()).map(str::to_owned);
        let task_body = match &label {
            Some(label) => format!("{label}: {}", spec.prompt),
            None => spec.prompt.clone(),
        };
        self.post_internal_message(&context, (LEAD, &agent.handle), (MessageKind::Task, &task_body), lead_author);

        let _doing_guard = DoingGuard { engine: &self, ws_id: &context.channel_id, handle: &agent.handle };
        // It can be written to from before it is shown at work, so whoever sees it working can already write to it.
        if let Some(run) = held(&self.runs).get_mut(&context.channel_id).filter(|run| run.id == context.run_id) {
            run.asked.insert(agent.handle.clone(), Vec::new());
        }
        let _asked_guard = AskedGuard { engine: &self, ws_id: &context.channel_id, run_id: &context.run_id, handle: &agent.handle };
        let starting_note = label.as_ref().map(|label| format!("Working on {label}…")).unwrap_or_default();
        self.doing_as(&context.channel_id, &agent.handle, Some(starting_note), Some(Author::from(&agent)));

        let access = if spec.read_only { Access::Read } else { context.access };
        // It works where the agent that started it does: in the folder itself.
        let cwd = &context.team_cwd;
        let brief =
            team::subagent_brief(&agent.handle, &cwd.display().to_string(), spec.read_only) + &team::project_notes(&self.notes_for(&context.channel_id));
        let base_browser = context.browser_for(agent.provider, access);
        let browser_lease = self.prepare_browser(&context.channel_id, &agent.handle, base_browser);
        let browser = browser_lease.as_ref().map(crate::browser::BrowserLease::command).or(base_browser);
        let computer_guard = self.prepare_computer(&context, &agent, access, cwd).await;
        let computer = computer_guard.as_ref().map(ComputerGrantGuard::env);
        let brief = team::with_computer(team::with_browser(brief, browser.is_some()), computer.is_some());
        let writes = writable(cwd, &context.extra_folders, access);
        let brief = team::with_sandbox(brief, sandboxed(&agent, access, &writes, context.internet));
        let full_prompt = format!("{brief}\n\n{}", spec.prompt);
        let claude_mcp = if (browser.is_some() || computer.is_some()) && agent.provider == ProviderId::Claude {
            let dir = browser_lease.as_ref().map_or(self.data_dir.as_path(), crate::browser::BrowserLease::dir);
            match providers::ensure_claude_mcp_config(dir, browser, None, computer) {
                Ok(cfg) => cfg,
                Err(error) => {
                    self.post_internal_message(&context, (&agent.handle, LEAD), (MessageKind::Error, &error), Some(Author::from(&agent)));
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
            replies: providers::Replies::Together,
            asks: true,
            sandbox: Some(self.bounds(&context)),
        };
        if !held(&self.runs).contains_key(&context.channel_id) {
            let error = "Stopped before finishing.".to_owned();
            self.post_internal_message(&context, (&agent.handle, LEAD), (MessageKind::Error, &error), Some(Author::from(&agent)));
            return SubagentOutcome::err(&agent, label.as_deref(), &error);
        }
        let reply = self.agent_turn(&context, &agent, first, &cancel).await;

        let reply = match reply {
            Ok(reply) => reply,
            Err(error) => {
                self.recheck_signed_in(agent.provider, &error);
                self.post_internal_message(&context, (&agent.handle, LEAD), (MessageKind::Error, &error), Some(Author::from(&agent)));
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
            match self.agent_turn(&context, &agent, next, &cancel).await {
                Ok(reply) => {
                    sub_session = reply.session.or(sub_session);
                    final_report.push_str(&format!("\n\n[Note: the person wrote to {} while it worked: {asked}]\n\n{}", agent.handle, reply.text));
                }
                Err(error) => {
                    final_report
                        .push_str(&format!("\n\n[Note: the person wrote to {} while it worked, which it could not act on ({error}): {asked}]", agent.handle));
                    break;
                }
            }
        }

        self.post_internal_message(&context, (&agent.handle, LEAD), (MessageKind::Report, &final_report), Some(Author::from(&agent)));
        SubagentOutcome::ok(&agent, label.as_deref(), &final_report)
    }
}

/// The handles of a channel's agents that have no internet (`sandbox::offline`).
fn offline(team: &[Agent], access: Access, internet: bool) -> Vec<String> {
    team.iter().filter(|agent| crate::sandbox::offline(agent.provider, &agent.model, access, internet)).map(|agent| agent.handle.clone()).collect()
}

/// What an agent's session is told again whenever it changes: a lead its team and who on it has no internet
/// (`team::roster`), a DM's agent its own internet and its subagents' (`team::direct_reach`).
fn roster_of(agent: &Agent, team: Option<&[Agent]>, access: Access, internet: bool) -> String {
    if let Some(team) = team {
        return team::roster(agent, team, &offline(team, access, internet));
    }
    let own = if !crate::sandbox::applies(agent.provider, access) || crate::local::named(&agent.model).is_none() {
        team::Reach::Unbounded
    } else if internet {
        team::Reach::Online
    } else {
        team::Reach::Offline
    };
    let subagents =
        !internet && crate::sandbox::applies(ProviderId::OpenCode, access) && crate::local::shared().is_some_and(|local| !local.ready_models().is_empty());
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
        Self { succeeded: true, summary: format!("{heading}\n{report}") }
    }

    fn err(agent: &Agent, label: Option<&str>, error: &str) -> Self {
        let heading = match label {
            Some(label) => format!("### {} ({} · {}) [error]", agent.handle, agent.provider.as_str(), label),
            None => format!("### {} ({}) [error]", agent.handle, agent.provider.as_str()),
        };
        Self { succeeded: false, summary: format!("{heading}\n{error}") }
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
    let explicit = requested_model.map(str::trim).filter(|model| !model.is_empty() && !model.eq_ignore_ascii_case(DEFAULT));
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
        let proj = engine.call("projects.create", &json!({"name": "general", "folder": project, "extraFolders": [docs, project, api, docs]})).await.unwrap();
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
        engine.store.set_session(&id, LEAD, ProviderId::Claude, Some("sess-1"), "m", "").unwrap();
        let moved = engine.call("channels.setFolder", &json!({"id": id, "folder": docs})).await.unwrap();
        assert_eq!((moved["folder"].as_str(), moved["extraFolders"].clone()), (Some(docs.as_str()), json!([api])));
        assert!(!engine.store.has_session(&id, LEAD, ProviderId::Claude).unwrap());

        // Changing only extraFolders keeps the CLI session and queues a `later` line for the next turn.
        engine.store.set_session(&id, LEAD, ProviderId::Claude, Some("sess-2"), "m", "").unwrap();
        let changed = engine.call("channels.setFolder", &json!({"id": id, "folder": docs, "extraFolders": [project]})).await.unwrap();
        assert_eq!(changed["extraFolders"], json!([project.display().to_string()]));
        assert!(engine.store.has_session(&id, LEAD, ProviderId::Claude).unwrap());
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
        engine.store.set_session(&dm_id, LEAD, ProviderId::Claude, Some("dm-sess"), "opus", "").unwrap();
        // Changing its main folder after a message is still refused.
        assert!(engine.call("channels.setFolder", &json!({"id": dm_id, "folder": docs})).await.is_err());
        // Changing only extraFolders after a message succeeds, keeps the session, and queues a `later` line.
        let dm_updated = engine.call("channels.setFolder", &json!({"id": dm_id, "folder": project, "extraFolders": [api]})).await.unwrap();
        assert_eq!(dm_updated["extraFolders"], json!([api]));
        assert!(engine.store.has_session(&dm_id, LEAD, ProviderId::Claude).unwrap());
        let dm_later = held(&engine.later).remove(&dm_id).unwrap_or_default();
        assert_eq!(dm_later.len(), 1);
        assert!(dm_later[0].contains(&api), "{dm_later:?}");
    }

    #[tokio::test]
    async fn a_channel_moves_only_to_a_folder_on_this_computer() {
        let (scratch, project, engine) = started().await;
        let id = channel_in(&engine, &project).await;
        engine.store.set_session(&id, LEAD, ProviderId::Claude, Some("sess-1"), "m", "").unwrap();

        let missing = scratch.path().join("nowhere");
        let error = engine.call("channels.setFolder", &json!({"id": id, "folder": missing})).await.unwrap_err();
        assert_eq!(error, format!("{} is not a folder on this computer.", missing.display()));
        assert!(engine.call("channels.setFolder", &json!({"id": id, "folder": "relative/path"})).await.is_err());
        let file = scratch.path().join("file.txt");
        std::fs::write(&file, "x").unwrap();
        assert!(engine.call("channels.setFolder", &json!({"id": id, "folder": file})).await.is_err());
        assert!(engine.store.has_session(&id, LEAD, ProviderId::Claude).unwrap());

        // To scratch: its agents start over there.
        let moved = engine.call("channels.setFolder", &json!({"id": id, "folder": null})).await.unwrap();
        assert_eq!(moved["folder"], Value::Null);
        assert!(scratch.path().join("data/scratch").join(&id).is_dir());
        assert!(!engine.store.has_session(&id, LEAD, ProviderId::Claude).unwrap());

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
        // One the engine sent as it started may come first.
        let heard: Vec<Value> = std::iter::from_fn(|| events.try_recv().ok()).map(|event| serde_json::from_str(&event).unwrap()).collect();
        let newest = heard.iter().rfind(|event| event["event"] == "snapshot").unwrap();
        assert_eq!(newest["data"]["team"], set);

        let agents = set["agents"].as_array().unwrap();
        assert_eq!(agents.iter().map(|agent| agent["handle"].as_str().unwrap()).collect::<Vec<_>>(), ["lead", "worker-1", "worker-2"]);
        assert_eq!((agents[0]["model"].as_str(), agents[0]["fast"].as_bool()), (Some("gpt-6.2-astra"), Some(true)));
        assert_eq!(
            (agents[1]["provider"].as_str(), agents[1]["model"].as_str(), agents[1]["fast"].as_bool()),
            (Some("codex"), Some("gpt-6.2-astra"), Some(true))
        );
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
    async fn a_task_uses_the_worker_selected_after_the_lead_started() {
        let (_scratch, project, engine) = started().await;
        let id = channel_in(&engine, &project).await;
        let team = |provider: &str| json!({"channelId": id, "workers": [{"provider": provider, "model": "test"}], "review": false});
        engine.call("team.set", &team("claude")).await.unwrap();
        let context = engine.context(engine.store.channel(&id).unwrap(), project, &engine.settings().unwrap(), "run".into());
        let worker = context.agent("worker-1").unwrap();
        let mut task = engine.store.add_task(&id, &worker.handle, "Review", false, "Read", &Author::from(worker), 0, &[]).unwrap();
        task.session = Some("first".into());
        engine.store.set_task_session(&id, &task.task.id, task.session.as_deref()).unwrap();
        assert_eq!(engine.worker_now(&context, &mut task).unwrap().provider, ProviderId::Claude);
        assert_eq!(task.session.as_deref(), Some("first"));
        engine.call("team.set", &team("codex")).await.unwrap();
        assert_eq!(engine.worker_now(&context, &mut task).unwrap().provider, ProviderId::Codex);
        let saved = engine.store.task(&id, &task.task.id).unwrap().unwrap();
        assert!(saved.session.is_none());
        assert_eq!(saved.task.author.provider, ProviderId::Codex);
    }

    #[tokio::test]
    async fn a_working_chat_can_wait_for_manual_continue() {
        let (_scratch, project, engine) = started().await;
        let id = channel_in(&engine, &project).await;
        let key = (id.clone(), "1".to_owned());
        let worker = super::Worker { task: tokio::spawn(std::future::pending()), queued: Vec::new(), cancel: Default::default() };
        held(&engine.workers).insert(key.clone(), worker);
        let until = crate::store::now() + 60_000;
        engine.pause_lead(&id, ProviderId::Claude, until, Vec::new());
        engine.call("channels.autoContinue", &json!({"id": id, "on": false})).await.unwrap();
        let paused = engine.single_channel(&id).unwrap();
        assert!(paused.pending.working);
        assert!(!paused.pause.auto_continue);
        assert_eq!(paused.pause.paused_until, Some(until));
        engine.pause_lead(&id, ProviderId::Claude, crate::store::now() - 1, Vec::new());
        assert_eq!(engine.single_channel(&id).unwrap().waiting, Some(crate::model::Waiting::Limit));
        engine.call("channels.continue", &json!({"id": id})).await.unwrap();
        let resumed = engine.single_channel(&id).unwrap();
        assert!(resumed.pending.working);
        assert!(resumed.pause.paused_until.is_none());
        assert!(resumed.waiting.is_none());
        held(&engine.workers).remove(&key).unwrap().task.abort();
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
        engine
            .store
            .post(crate::store::Draft {
                channel_id: &id,
                run_id: "r1",
                from: crate::model::USER,
                to: vec![LEAD.to_owned()],
                kind: MessageKind::Message,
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
        let first = engine.call("dms.create", &json!({"projectId": scratch_proj, "provider": "claude", "model": "opus"})).await.unwrap()["id"]
            .as_str()
            .unwrap()
            .to_owned();
        engine.store.post(super::written(&first, "r0", "hi", Vec::new())).unwrap();
        let second = engine.call("dms.create", &json!({"projectId": scratch_proj, "provider": "claude", "model": "opus"})).await.unwrap()["id"]
            .as_str()
            .unwrap()
            .to_owned();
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
        let dm = engine.call("dms.create", &json!({"projectId": scratch_proj, "provider": "claude", "model": "opus"})).await.unwrap()["id"]
            .as_str()
            .unwrap()
            .to_owned();
        written(dm.clone(), first).await;
        assert_eq!(named(&dm), "1. it looks super compressed here the image we pasted");
        let mut events = engine.events();
        let BridgeResponse { ok, text, .. } = engine.bridge_call(grant(&dm), name("\"Compressed pasted image.\"")).await;
        assert!(ok, "{text}");
        assert_eq!(named(&dm), "Compressed pasted image");
        let heard: Value = serde_json::from_str(&events.try_recv().unwrap()).unwrap();
        assert_eq!(
            (heard["event"].as_str(), heard["data"]["id"].as_str(), heard["data"]["name"].as_str()),
            (Some("channel"), Some(dm.as_str()), Some("Compressed pasted image"))
        );
        // Once: a second title changes nothing, and says so calmly.
        let again = engine.bridge_call(grant(&dm), name("Send button placement")).await;
        assert!(again.ok && again.text.contains("already named Compressed pasted image"), "{}", again.text);
        assert_eq!(named(&dm), "Compressed pasted image");
        // A title with no words is refused.
        assert!(!engine.bridge_call(grant(&dm), name(" \"\" ")).await.ok);

        // Renamed by the person before the agent names it, the chat keeps the person's name.
        let renamed = engine.call("dms.create", &json!({"projectId": scratch_proj, "provider": "claude", "model": "opus"})).await.unwrap()["id"]
            .as_str()
            .unwrap()
            .to_owned();
        written(renamed.clone(), "Why does the build take so long on CI?").await;
        engine.call("channels.rename", &json!({"id": renamed, "name": "CI speed"})).await.unwrap();
        assert!(engine.bridge_call(grant(&renamed), name("Slow CI builds")).await.ok);
        assert_eq!(named(&renamed), "CI speed");
        // And after: the person's rename of what the agent named holds too.
        engine.call("channels.rename", &json!({"id": dm, "name": "Image quality"})).await.unwrap();
        engine.bridge_call(grant(&dm), name("Compressed pasted image")).await;
        assert_eq!(named(&dm), "Image quality");

        // A chat whose first message was only a picture is still "New chat" until its agent names it.
        let pictured = engine.call("dms.create", &json!({"projectId": scratch_proj, "provider": "claude", "model": "opus"})).await.unwrap()["id"]
            .as_str()
            .unwrap()
            .to_owned();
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
        engine.store.set_session(&id, LEAD, lead_provider, Some("sess-1"), "m", "").unwrap();
        engine.record_lead_usage(
            &id,
            &crate::model::Agent {
                handle: LEAD.to_owned(),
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
        let id =
            engine.call("dms.create", &json!({"projectId": proj, "provider": "claude", "model": "opus"})).await.unwrap()["id"].as_str().unwrap().to_owned();
        let mut at_work = run();
        at_work.asked = [("subagent-1".to_owned(), Vec::new())].into();
        held(&engine.runs).insert(id.clone(), at_work);

        let to_it = engine.send(&id, ("@Subagent-1, use blue instead", &[]), None, None).unwrap();
        assert_eq!(to_it.to, ["subagent-1"]);
        assert!(to_it.main);
        // One that is not at work, and one that is only spoken of, leave the message with the agent.
        assert_eq!(engine.send(&id, ("@subagent-2 use red", &[]), None, None).unwrap().to, ["lead"]);
        assert_eq!(engine.send(&id, ("What is @subagent-1 doing?", &[]), None, None).unwrap().to, ["lead"]);
        assert_eq!(held(&engine.runs)[&id].waiting.len(), 2);

        // Another run's subagent of the same name reads nothing of it.
        assert!(engine.asked(&id, "r0", "subagent-1").is_empty());
        let read = engine.asked(&id, "r1", "subagent-1");
        assert_eq!(read.iter().map(|(body, _)| body.as_str()).collect::<Vec<_>>(), ["@Subagent-1, use blue instead"]);
        // With nothing more to read it stops listening: the next one is the agent's.
        assert!(engine.asked(&id, "r1", "subagent-1").is_empty());
        assert_eq!(engine.send(&id, ("@subagent-1 and add a test", &[]), None, None).unwrap().to, ["lead"]);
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

        engine.send(&id, ("use blue", &[]), None, None).unwrap();
        let left = engine.finish(&id);
        assert_eq!(left.iter().map(|item| (item.text.as_str(), item.person)).collect::<Vec<_>>(), [("You (in use blue): use blue", true)]);
        // Read, the run ends with nothing left.
        assert!(engine.finish(&id).is_empty());
        assert!(!held(&engine.runs).contains_key(&id));
        // No thread takes a message for a task that is not there.
        assert_eq!(engine.send(&id, ("use red", &[]), Some("7"), None).unwrap_err(), "There is no task 7 in this channel.");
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
        assert_eq!(channel.pending.queued, [ids[1].clone(), ids[3].clone()]);
        assert_eq!(channel.pending.sent, [ids[0].clone(), ids[2].clone()]);
        assert!(channel.pending.read.is_empty());
        engine.finish(&id);
        let channel = engine.single_channel(&id).unwrap();
        assert!(channel.pending.queued.is_empty());
        assert_eq!(channel.pending.read, [ids[1].clone(), ids[3].clone()]);
        // The CLI says it read the prompt it was started with, then the first written to it.
        let read_one = json!({"type": "user", "isReplay": true});
        steering.hears(&read_one);
        steering.hears(&read_one);
        let channel = engine.single_channel(&id).unwrap();
        assert_eq!(channel.pending.sent, [ids[2].clone()]);
        assert_eq!(channel.pending.read, [ids[1].clone(), ids[3].clone(), ids[0].clone()]);

        let refused = engine.call("send", &json!({"channelId": id, "body": "x", "queue": "yes"})).await.unwrap_err();
        assert!(refused.starts_with("The engine cannot read that request"), "{refused}");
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
        assert!(engine.single_channel(&id).unwrap().pending.send_now);

        engine.call("send.now", &json!({"channelId": id})).await.unwrap();
        let line = |reading: &mut tokio::sync::mpsc::UnboundedReceiver<String>| {
            let line: Value = serde_json::from_str(reading.try_recv().unwrap().trim()).unwrap();
            line["message"]["content"][0]["text"].as_str().unwrap().to_owned()
        };
        assert_eq!(line(&mut reading), "You (in first): first");
        assert_eq!(line(&mut reading), "You (in first): second");
        let channel = engine.single_channel(&id).unwrap();
        assert!(channel.pending.queued.is_empty() && !channel.pending.send_now);
        assert_eq!(channel.pending.sent, ids);

        // A CLI that has answered is written to no more: what waits stays for the next turn.
        steering.hears(&json!({"type": "result", "result": "Done."}));
        engine.call("send", &json!({"channelId": id, "body": "third", "queue": true})).await.unwrap();
        engine.call("send.now", &json!({"channelId": id})).await.unwrap();
        assert!(reading.try_recv().is_err());
        assert_eq!(engine.single_channel(&id).unwrap().pending.queued.len(), 1);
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
        assert!(engine.single_channel(&id).unwrap().pending.send_now);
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
        assert_eq!(engine.single_channel(&id).unwrap().pending.queued.len(), 1);

        // Steering on a non-live CLI interrupts immediately once a session is resumable, and stays in `sent` (never
        // flashing in `queued` or showing the queued bar).
        let notified2 = interrupt.notified();
        tokio::pin!(notified2);
        notified2.as_mut().enable();
        engine.call("send", &json!({"channelId": id, "body": "steer now", "queue": false})).await.unwrap();
        tokio::time::timeout(Duration::from_secs(1), notified2).await.unwrap();
        let ids = message_ids(&engine, &id);
        let after_steer = engine.single_channel(&id).unwrap();
        assert_eq!(after_steer.pending.queued, [ids[0].clone()]);
        assert_eq!(after_steer.pending.sent, [ids[1].clone()]);

        // Cancelling a pending message removes it and deletes its chat row, returning its body.
        let removed = engine.call("send.cancel", &json!({"channelId": id, "messageId": ids[1]})).await.unwrap();
        assert_eq!(removed, json!("steer now"));
        assert_eq!(engine.single_channel(&id).unwrap().pending.queued, [ids[0].clone()]);
        assert!(engine.single_channel(&id).unwrap().pending.sent.is_empty());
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
        assert!(channel.pending.queued.is_empty());
        assert_eq!(channel.pending.sent.len(), 1);
        assert!(channel.pending.send_now);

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
        assert_eq!(
            (&channels[0]["name"], &channels[0]["kind"], &channels[0]["folder"], &channels[0]["projectId"]),
            (&json!(super::NEW_CHAT), &json!("channel"), &Value::Null, &projects[0]["id"])
        );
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
        assert!(refused.contains("missing field `images`"), "{refused}");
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
        assert_eq!(
            initial["settings"]["browser"],
            json!({"claude": false, "codex": false, "antigravity": false, "grok": false, "opencode": false, "chosen": null})
        );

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
        assert_eq!(
            restarted["settings"]["browser"],
            json!({"claude": false, "codex": true, "antigravity": false, "grok": false, "opencode": true, "chosen": "chromium"})
        );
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
        let workspace_entries: Vec<String> =
            std::fs::read_dir(&workspace).unwrap().map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned()).collect();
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
            grok.connection.signed_in = true;
            engine.found(grok.clone());
            let snap = engine.call("snapshot", &json!({})).await.unwrap();
            let entry = snap["providers"].as_array().unwrap().iter().find(|p| p["id"] == "grok").unwrap();
            assert_eq!(entry["signedIn"], true);
            assert_eq!(entry["wasConnected"], true);

            // Disconnecting keeps `wasConnected` true so the sidebar ring stays visible with a red dot.
            grok.connection.signed_in = false;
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
        engine.allow(&id, "q-1", super::Choice::Once, Some(&chosen)).unwrap();
        assert!(cli.try_recv().unwrap().contains("SQLite"));
        let line = engine.store.messages(&id).unwrap().pop().unwrap();
        assert_eq!((line.from.as_str(), line.main, line.to.as_slice()), (ANSWERS, true, [LEAD.to_owned()].as_slice()));
        assert_eq!(
            serde_json::from_str::<Value>(&line.body).unwrap(),
            json!({"questions": [{"question": "Which database?", "answer": "SQLite"}, {"question": "Which name?", "answer": "umbra"}]})
        );
        assert_eq!(engine.store.channel(&id).unwrap().unread, 0, "answers are not a reply");

        let kept = engine.store.messages(&id).unwrap().len();
        engine.asks_person(&id, &lead, ask("q-2"));
        engine.allow(&id, "q-2", super::Choice::Deny, None).unwrap();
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

        let error = engine.start_task(&context, ("Fix the crash", "Fix it."), (false, None), &["triage-bug".to_owned(), "nope".to_owned()]).await.unwrap_err();
        assert_eq!(error, "There is no skill nope. The skills are triage-bug.");
        assert!(engine.store.tasks(&id).unwrap().is_empty());

        engine.start_task(&context, ("Fix the crash", "Fix it."), (false, None), &["triage-bug".to_owned()]).await.unwrap();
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
        let saved =
            engine.call("skills.save", &json!({"name": "release-notes", "description": "Write release notes", "body": "Summarize commits."})).await.unwrap();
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
            assert_eq!(
                (message.from.as_str(), message.to.as_slice(), message.main, message.author.is_none()),
                (AUTOMATION, [LEAD.to_owned()].as_slice(), true, true)
            );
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

        let refused =
            engine.lead_schedules(&context, ("Weekly update", "Draft the weekly update."), weekly.clone(), (&["weekly-update".into()], None)).unwrap_err();
        assert_eq!(refused, "There is no skill weekly-update. There are no skills yet.");
        assert!(engine.lead_schedules(&context, ("Weekly update", "Draft it."), json!({"kind": "every", "minutes": 5}), (&[], None)).is_err());
        assert!(engine.store.automations().unwrap().is_empty());
        engine.lead_saves_skill(&context, "weekly-update", "Write the weekly update", "1. Read what shipped.").unwrap();
        let said = engine.lead_schedules(&context, ("Weekly update", "Draft the weekly update."), weekly, (&["weekly-update".into()], None)).unwrap();
        assert!(said.contains("'Weekly update': Fridays at 9:00 AM, next Fri, "), "{said}");
        assert!(said.ends_with("at 9:00 AM, with the skills weekly-update."), "{said}");
        let kept = engine.store.automations().unwrap().remove(0);
        assert_eq!(
            (kept.channel_id.as_str(), kept.skills.as_slice(), kept.last_run, kept.paused),
            (id.as_str(), ["weekly-update".to_owned()].as_slice(), None, false)
        );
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
        let once =
            engine.add_automation(&id, ("Reminder", "Check the release."), Schedule::Once { at: now + 3_600_000, until: None }, (Vec::new(), None)).unwrap();
        assert!(engine.add_automation(&id, ("Too late", "Check it."), Schedule::Once { at: now - 1, until: None }, (Vec::new(), None)).is_err());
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
        let kept = engine.add_automation(&id, ("Morning brief", "Write it."), schedule.clone(), (Vec::new(), None)).unwrap();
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
        let fresh = engine.add_automation(&id, ("Fresh brief", "Write it."), schedule, (Vec::new(), None)).unwrap();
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
                provider.connection.signed_in = true;
            }
        }
        let id = channel_in(&engine, &project).await;
        // A file where the automations' folders go: none can be made.
        std::fs::write(scratch.path().join("data/automations"), "in the way").unwrap();
        let seat = crate::model::Seat { provider: ProviderId::Claude, model: "opus".into(), effort: "default".into(), fast: false };
        let hourly = engine.add_automation(&id, ("Hourly", "Look."), Schedule::Every { minutes: 60 }, (Vec::new(), Some(seat))).unwrap();
        let once = engine.add_automation(&id, ("Reminder", "Check it."), Schedule::Once { at: hourly.next_run, until: None }, (Vec::new(), None)).unwrap();
        let errors = || {
            engine.store.messages(&id).unwrap().into_iter().filter(|message| message.kind == MessageKind::Error).map(|message| message.body).collect::<Vec<_>>()
        };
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
        let first = engine.add_automation(&id, ("First", "Do it."), daily(), (vec!["only-one".into(), "shared".into()], None)).unwrap();
        let second = engine.add_automation(&id, ("Second", "Do it."), daily(), (vec!["shared".into()], None)).unwrap();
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
        engine.add_automation(&id, ("Reminder", "Check the release."), Schedule::Once { at, until: None }, (Vec::new(), None)).unwrap();
        time.store(at, Ordering::SeqCst);
        // Changing an automation has the scheduler look again: by now the reminder is due.
        engine.add_automation(&id, ("Later", "Check again."), Schedule::Daily { time: "09:00".into(), until: None }, (Vec::new(), None)).unwrap();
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
        let automation = engine
            .add_automation(&id, ("Weekly update", "Draft it."), Schedule::Daily { time: "09:00".into(), until: None }, (vec!["weekly-update".into()], None))
            .unwrap();
        engine
            .add_automation(&other, ("Nightly check", "Check the dependencies."), Schedule::Daily { time: "02:00".into(), until: None }, (Vec::new(), None))
            .unwrap();
        engine.call("automations.run", &json!({"id": automation.id})).await.unwrap();
        let stored = engine.store.channel(&id).unwrap();
        assert_eq!(stored.paused_until, Some(until));
        assert!(!held(&engine.runs).contains_key(&id));
        assert_eq!(stored.paused_items.len(), 2);
        let (asked, wakes) = &stored.paused_items[1];
        assert!(
            asked.starts_with("Automation 'Weekly update' (in New chat), on its schedule: Draft it.\n\nGive its task the skills weekly-update.\n\n"),
            "{asked}"
        );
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
        let said = engine.say_lead(&context, MessageKind::Message, body, None).unwrap();
        assert_eq!(said.images.iter().map(|image| image.source.as_deref()).collect::<Vec<_>>(), [Some("shots/rail.png")]);
        std::fs::remove_file(project.join("shots/rail.png")).unwrap();
        let shown = engine.call("images.read", &json!({"path": said.images[0].path})).await.unwrap();
        assert!(shown.as_str().unwrap().starts_with("data:image/png;base64,"));
        let opened = engine.call("channels.open", &json!({"id": id})).await.unwrap();
        assert_eq!(opened["messages"][0]["images"][0]["source"], "shots/rail.png");
        assert!(engine
            .call("projects.update", &json!({"id": engine.store.channel(&id).unwrap().project_id, "notes": "x".repeat(super::MOST_NOTES + 1)}))
            .await
            .is_err());
    }

    /// Each single-model automation creates its own dedicated DM chat the first time it runs, reuses only that chat
    /// on subsequent runs, never collides with other automations or personal chats, and is not taken for a person's own chat.
    #[tokio::test]
    async fn each_model_automation_creates_and_reuses_its_own_dedicated_dm() {
        let (_scratch, project, engine, _time) = started_at(crate::store::now()).await;
        for provider in held(&engine.providers).iter_mut() {
            if provider.id == ProviderId::Claude {
                provider.installed = true;
                provider.connection.signed_in = true;
            }
        }
        let channel_id = channel_in(&engine, &project).await;
        let project_id = engine.store.channel(&channel_id).unwrap().project_id;
        let seat = crate::model::Seat { provider: ProviderId::Claude, model: "claude-sonnet-4-5".into(), effort: "high".into(), fast: false };

        // Start a personal DM with the same model and folder, with a user message in it.
        let personal = engine.call("dms.create", &json!({"projectId": project_id, "provider": "claude", "model": "claude-sonnet-4-5"})).await.unwrap();
        let personal_id = personal["id"].as_str().unwrap().to_owned();
        engine.store.post(super::written(&personal_id, "r0", "Working on a feature", Vec::new())).unwrap();

        let bugs = engine
            .add_automation(
                &channel_id,
                ("Daily bug hunt", "Hunt bugs."),
                Schedule::Daily { time: "07:00".into(), until: None },
                (Vec::new(), Some(seat.clone())),
            )
            .unwrap();
        let scout = engine
            .add_automation(
                &channel_id,
                ("Daily feature scout", "Scout features."),
                Schedule::Daily { time: "08:00".into(), until: None },
                (Vec::new(), Some(seat.clone())),
            )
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
            .add_automation(&channel_id, ("Weekly summary", "Summarize."), Schedule::Daily { time: "09:00".into(), until: None }, (Vec::new(), Some(seat)))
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
        let fresh = engine.call("dms.create", &json!({"projectId": project_id, "provider": "claude", "model": "claude-sonnet-4-5"})).await.unwrap();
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
            channel_id: &id,
            run_id: "r1",
            from: LEAD,
            to: vec!["user".into()],
            kind: MessageKind::Message,
            main: true,
            body,
            images: Vec::new(),
            verdict: None,
            author: None,
            thread: None,
        };
        assert!(engine.requested(&id).is_empty());
        engine.store.post(super::written(&id, "r1", "Fix the login", Vec::new())).unwrap();
        let said = engine.store.post(lead("Fixed.")).unwrap().seq;
        engine.store.post(super::written(&id, "r1", "Map the code", Vec::new())).unwrap();
        engine.store.post(super::written(&id, "r1", "And the docs", Vec::new())).unwrap();
        assert_eq!(engine.requested(&id), ["Map the code", "And the docs"]);
        held(&engine.asked_since).insert(id.clone(), said);
        let after = engine.store.post(lead("Started two tasks.")).unwrap().seq;
        assert_eq!(engine.requested(&id), ["Map the code", "And the docs"]);
        held(&engine.asked_since).insert(id.clone(), after);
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
            channel_id: &id,
            run_id,
            from,
            to: vec!["user".into()],
            kind: MessageKind::Message,
            main,
            body,
            images: Vec::new(),
            verdict: None,
            author: None,
            thread: None,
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
        let author =
            Author { name: "Codex".into(), role: crate::model::Role::Worker, provider: ProviderId::Codex, model: "gpt".into(), effort: None, speed: None };
        engine.store.add_task(&one, "worker-1", "Fix login", true, "Fix it.", &author, 0, &[]).unwrap();
        engine.store.add_task(&two, "worker-1", "Read docs", false, "Read them.", &author, 0, &[]).unwrap();
        engine.store.set_task_status(&two, "1", crate::model::TaskStatus::Done).unwrap();
        let board = engine.call("board", &json!({})).await.unwrap();
        let mut titles: Vec<&str> = board["tasks"].as_array().unwrap().iter().map(|task| task["title"].as_str().unwrap()).collect();
        titles.sort_unstable();
        assert_eq!(titles, ["Fix login", "Read docs"]);

        let draft = crate::store::Draft {
            channel_id: &one,
            run_id: "r1",
            from: LEAD,
            to: vec!["user".into()],
            kind: MessageKind::Message,
            main: true,
            body: "QUESTION: Keep the old flag?\n- Yes\n- No",
            images: Vec::new(),
            verdict: None,
            author: None,
            thread: None,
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
        held(&engine.runs).insert(
            "c1".into(),
            crate::engine::Run {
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
            },
        );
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
        let dm =
            engine.call("dms.create", &json!({"projectId": proj, "provider": "claude", "model": "opus"})).await.unwrap()["id"].as_str().unwrap().to_owned();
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
        let dm_frontend = engine.call("dms.create", &json!({"projectId": frontend_proj, "provider": "claude", "model": "opus"})).await.unwrap()["id"]
            .as_str()
            .unwrap()
            .to_owned();
        let other_proj = project_in(&engine, "unrelated", Some(&other)).await;
        let other_ch = engine.call("channels.create", &json!({"projectId": other_proj})).await.unwrap()["id"].as_str().unwrap().to_owned();
        let scratch_proj = project_in(&engine, "scratch-pad", None).await;
        let scratch_ch = engine.call("channels.create", &json!({"projectId": scratch_proj})).await.unwrap()["id"].as_str().unwrap().to_owned();
        let archived_dm = engine.call("dms.create", &json!({"projectId": backend_proj, "provider": "codex", "model": "default"})).await.unwrap()["id"]
            .as_str()
            .unwrap()
            .to_owned();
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
                crate::mcp::BridgeRequest::MessagePeer {
                    token: "t".into(),
                    peer: "backend".into(),
                    message: "Please expose /health.".into(),
                    wait: Some(false),
                },
            )
            .await;
        assert!(delivered.ok && delivered.text.contains("Delivered to backend"), "{}", delivered.text);
        let msgs = engine.store.messages(&backend_ch).unwrap();
        let last = msgs.last().unwrap();
        assert_eq!(last.from, "peer");
        assert_eq!(last.to, vec![LEAD.to_owned(), dm_frontend.clone()]);
        assert!(last.body.contains("Please expose /health."), "{}", last.body);
        let channel = engine.single_channel(&backend_ch).unwrap();
        assert!(channel.pending.queued.is_empty(), "a peer's message steers, it is not queued");
        assert_eq!(channel.pending.sent, [last.id.clone()]);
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
        assert!(channel.pending.queued.is_empty());
        assert_eq!(channel.pending.sent, [engine.store.messages(&backend_ch).unwrap().last().unwrap().id.clone()]);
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
        let models = vec![
            model("claude-fable-5-2", "Claude Fable 5.2", &claude),
            model("claude-opus-5-5", "Claude Opus 5.5", &claude),
            model("claude-haiku-5-5", "Claude Haiku 5.5", &[]),
        ];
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
            connection: crate::model::ProviderConnection { signed_in: true, free_only: false, was_connected: true },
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
            capabilities: crate::model::ProviderCapabilities { can_sign_in: true, can_sign_out: true, tells_limits: false },
            account: None,
            plan_link: None,
            busy: None,
            link: None,
            needs_code: false,
            sign_in_code: None,
            error: None,
            limits: Vec::new(),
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
        use super::ComputerGrant;
        use crate::model::Access;
        use std::collections::HashMap;
        use std::sync::Arc;

        let scratch = tempfile::tempdir().unwrap();
        let engine = Engine::start(scratch.path(), false).unwrap();
        let folder = scratch.path().join("proj");
        std::fs::create_dir_all(&folder).unwrap();
        let proj_cua = project_in(&engine, "cua", Some(&folder)).await;
        let ch = engine.call("channels.create", &json!({"projectId": proj_cua})).await.unwrap()["id"].as_str().unwrap().to_owned();
        let stored = engine.store.channel(&ch).unwrap();
        let mut settings = engine.settings().unwrap();
        settings.computer.enabled.insert(ProviderId::Claude, true);
        settings.computer.enabled.insert(ProviderId::Codex, true);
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
        engine.allow(&ch, &asking.id, super::Choice::Deny, None).unwrap();
        let resp = call.await.unwrap();
        assert!(!resp.ok && resp.text.contains("did not allow"), "{}", resp.text);
        assert!(engine.pending_for(&ch).asking.is_none());

        // Nor may it see and control a window that is already open without asking.
        let window = crate::computer::WindowInfo {
            id: "7".into(),
            app: "foot".into(),
            title: "~/secrets".into(),
            x: 0,
            y: 0,
            width: 80,
            height: 40,
            background: false,
            pid: None,
        };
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
            engine.allow(&ch, &asking.id, if allow { super::Choice::Once } else { super::Choice::Deny }, None).unwrap();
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
            .call(
                "projects.create",
                &json!({
                    "name": "Alpha",
                    "folder": project_dir,
                    "extraFolders": [extra_dir],
                    "seed": "deadbeef",
                    "picture": png1,
                }),
            )
            .await
            .unwrap();
        let pid = created["id"].as_str().unwrap().to_owned();
        assert_eq!((created["name"].as_str(), created["seed"].as_str()), (Some("Alpha"), Some("deadbeef")));
        let kept1 = created["picture"].as_str().expect("copied picture path").to_owned();
        assert!(std::path::Path::new(&kept1).is_file());
        assert!(engine.call("images.read", &json!({"path": kept1})).await.unwrap().as_str().unwrap().starts_with("data:image/png;base64,"));

        // Update project: replace picture (old copy removed), rename, change seed; omit folder to keep it.
        let updated = engine.call("projects.update", &json!({"id": pid, "name": "Alpha 2", "seed": "cafebabe", "picture": png2})).await.unwrap();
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
                p.connection.signed_in = p.id == ProviderId::Codex;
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
        assert_eq!(engine.call("dms.create", &json!({"projectId": pid, "provider": "claude", "model": "opus"})).await.unwrap()["id"], dm1_id,);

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
        engine.store.exec_test_sql(&format!("update channels set paused_until = {} where id = '{paused}';", crate::store::now() + 100 * HOUR_MS));

        engine.store.exec_test_sql("insert or ignore into authors (id, name, role, provider, model, effort) values (1, 'worker', 1, 0, 'opus', '');");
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
        engine
            .store
            .exec_test_sql(&format!("update channels set folder = '{repo_str}', branch = 'feat/landed', base_branch = 'main' where id = '{old_landed}';"));

        // Dirty worktree chat.
        let dirty_wt = worktrees::channel_root(&engine.data_dir, &old_dirty).join("team");
        std::fs::create_dir_all(dirty_wt.parent().unwrap()).unwrap();
        git(repo.path(), &["worktree", "add", "-b", "feat/dirty", dirty_wt.to_str().unwrap(), "main"]);
        std::fs::write(dirty_wt.join("uncommitted.txt"), "wip\n").unwrap();
        engine
            .store
            .exec_test_sql(&format!("update channels set folder = '{repo_str}', branch = 'feat/dirty', base_branch = 'main' where id = '{old_dirty}';"));

        // Unmerged branch chat.
        git(repo.path(), &["branch", "feat/unmerged", "main"]);
        let unmerged_wt = worktrees::channel_root(&engine.data_dir, &old_unmerged).join("team");
        std::fs::create_dir_all(unmerged_wt.parent().unwrap()).unwrap();
        git(repo.path(), &["worktree", "add", unmerged_wt.to_str().unwrap(), "feat/unmerged"]);
        std::fs::write(unmerged_wt.join("ahead.txt"), "new commit\n").unwrap();
        git(&unmerged_wt, &["add", "."]);
        git(&unmerged_wt, &["commit", "-m", "ahead"]);
        engine
            .store
            .exec_test_sql(&format!("update channels set folder = '{repo_str}', branch = 'feat/unmerged', base_branch = 'main' where id = '{old_unmerged}';"));

        engine.store.set_archived_at(&[old_plain.clone(), old_auto.clone(), old_dirty.clone(), old_unmerged.clone(), old_landed.clone()], true, t0).unwrap();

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
        let agy_ask = |named: (&str, &str), input: Value, shown: (&str, &str)| {
            let (tx, rx) = tokio::sync::oneshot::channel::<bool>();
            let rule = providers::acp_allow_rule("Antigravity", named, &input, &[], shown);
            (providers::Asked::by_acp(crate::link::fresh_token(), shown.0.to_owned(), shown.1.to_owned(), rule, tx), rx)
        };
        let agy_runs = |command: &str| agy_ask(("run_command", "execute"), json!({"CommandLine": command}), ("Command", command));

        // Pending twins in the same project are answered when one is Always-allowed; another project stays pending.
        let (a1, _k1, mut r1) = claude_ask("cmd-1", "Bash", json!({"command": "git push"}));
        let (a1_twin, mut r1_twin) = agy_runs("git push");
        let (a2_other, mut r2_other) = agy_runs("git push");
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
        let (exact, mut rx_exact) = agy_runs("git push");
        engine.asks_person(&ch1, &lead, exact);
        assert_eq!(rx_exact.try_recv().unwrap(), true);
        assert!(engine.pending_for(&ch1).asking.is_none());
        assert!(events.try_recv().is_err(), "matched rule must not emit a channel event flicker");

        for variant in ["git push --force", "git push && rm x"] {
            let (q, mut rx) = agy_runs(variant);
            engine.asks_person(&ch1, &lead, q);
            assert!(rx.try_recv().is_err(), "{variant} must still ask");
            let asking_id = engine.pending_for(&ch1).asking.unwrap().id;
            engine.call("channels.allow", &json!({"channelId": ch1, "id": asking_id, "allow": false})).await.unwrap();
        }

        // Tool-wide MCP rule per provider: Claude rule covers different inputs in Claude, not Antigravity.
        let (m1, _km1, mut rm1) = claude_ask("mcp-1", "mcp__notes__add", json!({"text": "first"}));
        engine.asks_person(&ch1, &lead, m1);
        assert_eq!(engine.pending_for(&ch1).asking.as_ref().unwrap().always.as_deref(), Some("add from notes"));
        engine.call("channels.allow", &json!({"channelId": ch1, "id": "mcp-1", "allow": true, "always": true})).await.unwrap();
        assert!(rm1.try_recv().unwrap().contains("\"allow\""));

        let (m2, _km2, mut rm2) = claude_ask("mcp-2", "mcp__notes__add", json!({"text": "second"}));
        engine.asks_person(&ch1, &lead, m2);
        assert!(rm2.try_recv().unwrap().contains("\"allow\""));

        let (m_agy, mut rm_agy) =
            agy_ask(("call_mcp_tool", "other"), json!({"ServerName": "notes", "ToolName": "add", "Arguments": {"text": "first"}}), ("notes / add", "first"));
        engine.asks_person(&ch1, &lead, m_agy);
        assert!(rm_agy.try_recv().is_err(), "Claude MCP rule must not cover Antigravity");
        let agy_id = engine.pending_for(&ch1).asking.unwrap().id;
        engine.call("channels.allow", &json!({"channelId": ch1, "id": agy_id, "allow": false})).await.unwrap();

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
        let user_writable =
            crate::apps::Described { app: AskApp { name: "Fake".into(), icon: None, command: Some("/Users/me/Fake.app".into()) }, identity: None };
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
        let q_open =
            providers::Asked::by_computer("app-1".into(), ("Open app", "Calculator".into()), installed_open.app.clone(), Some(open_rule.clone()), tx_open);
        engine.asks_person(&ch1, &lead, q_open);
        assert_eq!(engine.pending_for(&ch1).asking.as_ref().unwrap().always.as_deref(), Some("Calculator"));
        engine.call("channels.allow", &json!({"channelId": ch1, "id": "app-1", "allow": true, "always": true})).await.unwrap();
        assert_eq!(rx_open.try_recv().unwrap(), true);

        let (tx_use, mut rx_use) = tokio::sync::oneshot::channel::<bool>();
        let q_use =
            providers::Asked::by_computer("app-2".into(), ("Use app", "Window: Calc".into()), installed_window.app.clone(), Some(use_rule.clone()), tx_use);
        engine.asks_person(&ch2, &lead, q_use);
        assert_eq!(rx_use.try_recv().unwrap(), true);

        let (tx_args, mut rx_args) = tokio::sync::oneshot::channel::<bool>();
        let q_args =
            providers::Asked::by_computer("app-3".into(), ("Open app", "Calculator --flag".into()), installed_with_args.app.clone(), Some(args_rule), tx_args);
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
        let (q_again, mut rx_again) = agy_runs("git push");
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

    #[tokio::test]
    async fn hit_limit_ignores_expired_and_other_model_buckets() {
        use crate::model::{Limit, Model};
        let data = tempfile::tempdir().unwrap();
        let engine = Engine::start(data.path(), false).unwrap();
        engine.ready().await;
        let now_secs = crate::store::now() / 1000;
        let past = now_secs - 60;
        let future = now_secs + 1800;
        let model = |id: &str, label: &str, default: bool| Model {
            id: id.into(),
            label: label.into(),
            efforts: Vec::new(),
            context_window: None,
            fast: false,
            default,
            local: false,
        };
        let set_limits = |limits: Vec<Limit>| {
            engine.provider(ProviderId::Claude, |known| {
                known.connection.signed_in = true;
                known.limited_until = None;
                known.models = vec![model("opus", "Opus 5.5", true), model("sonnet", "Sonnet 5.5", false)];
                known.limits = limits;
            });
        };

        // An expired 100% bucket must not hijack an unrelated failure into a 1-hour usage limit.
        set_limits(vec![Limit { minutes: 300, used: 100.0, resets_at: Some(past), label: None }]);
        assert_eq!(engine.hit_limit(ProviderId::Claude, "opus", "Connection reset"), None);

        // A model-scoped 100% bucket must not pause a different model, but must apply to its own model.
        set_limits(vec![Limit { minutes: 10_080, used: 100.0, resets_at: Some(future), label: Some("Opus weekly limit".into()) }]);
        assert_eq!(engine.hit_limit(ProviderId::Claude, "sonnet", "The turn failed."), None);
        assert_eq!(engine.hit_limit(ProviderId::Claude, "opus", "The turn failed."), Some(future * 1000));

        // An auth failure must never be turned into a usage limit even when a window is full.
        set_limits(vec![Limit { minutes: 300, used: 100.0, resets_at: Some(future), label: None }]);
        assert_eq!(engine.hit_limit(ProviderId::Claude, "opus", "Not logged in"), None);

        // An active account-wide 100% bucket uses its reset timestamp.
        assert_eq!(engine.hit_limit(ProviderId::Claude, "sonnet", "The turn failed."), Some(future * 1000));
    }
}
