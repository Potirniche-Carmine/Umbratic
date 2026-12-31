//! The shapes the interface and the engine exchange. `packages/app/src/protocol.ts` holds the same ones.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

use crate::automations::Schedule;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ProviderId {
    Claude,
    Codex,
    Antigravity,
    Grok,
    OpenCode,
}

impl ProviderId {
    pub const ALL: [ProviderId; 5] = [ProviderId::Claude, ProviderId::Codex, ProviderId::Antigravity, ProviderId::Grok, ProviderId::OpenCode];

    pub fn as_str(self) -> &'static str {
        match self {
            ProviderId::Claude => "claude",
            ProviderId::Codex => "codex",
            ProviderId::Antigravity => "antigravity",
            ProviderId::Grok => "grok",
            ProviderId::OpenCode => "opencode",
        }
    }
}

/// A seat's model or effort that is left to the CLI: nothing is named on its command line.
pub const DEFAULT: &str = "default";

fn unchosen() -> String {
    DEFAULT.to_owned()
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Model {
    pub id: String,
    pub label: String,
    /// The reasoning efforts it takes, lowest first. Empty when it has none to choose.
    pub efforts: Vec<String>,
    /// Context window capacity in tokens, when the CLI lists it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub context_window: Option<u64>,
    /// The model has a fast mode. Whether the account may use it is the CLI's to say when it runs.
    #[serde(default)]
    pub fast: bool,
    /// The CLI says this is its default model. False for every model of a CLI that does not say.
    #[serde(default)]
    pub default: bool,
    /// A model that runs on this computer (`LocalModel`), listed among OpenCode's once it is downloaded.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub local: bool,
}

/// What serves the local models on this computer: Splash on a Mac with Apple silicon; on Windows Strata where the
/// graphics card is one Strata is built for, and llama.cpp on any other.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum LocalEngine {
    Splash,
    Llamacpp,
    Strata,
}

/// Where a local model stands on this computer.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum LocalState {
    /// Not on this computer, or only part of it after a download that was stopped: `done` says how much.
    Absent,
    Downloading,
    /// On this computer, and listed among OpenCode's models.
    Ready,
    /// Its last download failed: `error` says why. Downloading again goes on from what is on disk.
    Failed,
}

/// What a download is doing now.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum LocalStep {
    /// Fetching the program that serves the models (`LocalModels::engine_size`), once for all of them.
    Engine,
    /// Fetching the model's own files.
    Model,
    /// Checking what was fetched against its checksum, unpacking it, or setting the model up.
    Checking,
    /// Bringing a GGUF file the person chose into the models folder.
    Importing,
}

/// Whether this computer runs a model with the settings chosen for it.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum LocalFit {
    /// It fits where it runs fast: this Mac's memory, or on Windows the graphics card's, beside which a model's
    /// experts may wait in main memory.
    Good,
    /// It runs slowly, if it loads: on Windows with part of what every token goes through in main memory, not on the
    /// graphics card; on a Mac with Splash streaming what does not fit from the disk.
    Slow,
    /// This computer has too little memory for it.
    None,
}

/// Whether this computer can run local models at all.
#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct LocalSupport {
    /// None on a computer that has no engine: neither a Mac with Apple silicon nor Windows.
    pub engine: Option<LocalEngine>,
    pub supported: bool,
    /// Why not, in words for the person: "Local models need a Mac with Apple silicon.", "… macOS 26.4 or newer."
    pub reason: Option<String>,
    /// The memory of this computer, in bytes. 0 when it could not be told.
    pub memory: u64,
    /// What of it a model may take: on a Mac what Metal lets the graphics use (two thirds of up to 36 GB, three
    /// quarters of more), the rest being the system's; on Windows the same share of main memory, which a model has
    /// beside the graphics card's.
    pub room: u64,
    /// The memory of the graphics card llama.cpp or Strata runs on, in bytes: as Windows says it until llama.cpp is
    /// here to list them, and 0 without one.
    pub graphics: u64,
}

/// On the wire the server state is two flags, as read by older clients.
#[derive(Clone, Copy, Debug, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct LocalRun {
    /// Its server is running: the model is in memory. One model is at a time.
    pub loaded: bool,
    /// A turn is using it now: it is not unloaded until that ends.
    pub in_use: bool,
}

/// One model this computer can run, as offered: the same few on every computer, each served by its engine.
#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct LocalModel {
    /// "qwen4-35b-a3b".
    pub id: String,
    /// "Qwen4 35B A3B".
    pub name: String,
    /// Its id among OpenCode's models, which a seat or a direct message names: "umbratic/qwen4-35b-a3b".
    pub model: String,
    /// What it downloads, in bytes: its files, and for Splash its draft model, but not the engine. For a model the
    /// person brought, its files.
    pub size: u64,
    /// A file the person brought into the models folder, not one Umbratic offers.
    pub imported: bool,
    /// What its file says of it, beside its size: "Q4_K_M".
    pub detail: Option<String>,
    /// The memory it needs with its settings, in bytes, and whether this computer has it. A download is refused
    /// when it does not fit.
    pub needs: u64,
    pub fit: LocalFit,
    /// The context it is given, in tokens (`LocalModelSettings`), the most it takes, and the lengths offered.
    pub context: u64,
    pub max_context: u64,
    pub contexts: Vec<u64>,
    /// The bits each entry of its KV cache takes, and the ones its engine offers for it.
    pub kv: u8,
    pub kvs: Vec<u8>,
    /// The most it writes in one answer.
    pub output: u64,
    pub state: LocalState,
    /// Bytes on this computer, of `total`: while downloading, the engine's and the model's together; otherwise what a
    /// stopped download left, which the next one goes on from.
    pub done: u64,
    pub total: u64,
    /// What the download is doing now; None unless downloading.
    pub step: Option<LocalStep>,
    /// Why its last download failed.
    pub error: Option<String>,
    #[serde(flatten)]
    pub run: LocalRun,
    /// Whether this local model is allowed to spawn subagents in direct messages (`LocalModelSettings::subagents`).
    pub subagents: bool,
}

/// The local models and whether this computer can run them. Sent with `local.*` and as the `local` event.
#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct LocalModels {
    pub support: LocalSupport,
    /// The folder all of them are in: those Umbratic downloads, and the GGUF files the person brings.
    pub folder: String,
    /// Whether the engine is on this computer already; until it is, the first download fetches it first.
    pub engine_ready: bool,
    /// What the engine downloads, in bytes.
    pub engine_size: u64,
    /// The engine's release; none on a computer that has no engine.
    pub engine: Option<LocalEngineState>,
    pub models: Vec<LocalModel>,
    pub dictation: DictationModel,
}

/// The model that takes dictation on this computer in place of the system's dictation, and where it stands. It is
/// here once the person turns it on, and gone when they turn it off.
#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DictationModel {
    /// Whether this computer runs it: llama.cpp, which it runs in, is published for it.
    pub supported: bool,
    /// What turning it on downloads, in bytes: its files, and llama.cpp when that is not here.
    pub size: u64,
    pub state: LocalState,
    /// Bytes on this computer, of `total`, while it downloads.
    pub done: u64,
    pub total: u64,
    /// Why its last download failed.
    pub error: Option<String>,
}

/// What a dictation heard so far, told as it goes and as it ends (the `dictation` event).
#[derive(Clone, Debug, Default, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Dictated {
    /// Which dictation: the number `dictation.start` gave.
    pub id: u64,
    /// All of it, as the model writes it now: what was said last may still change.
    pub text: String,
    /// True while the local dictation model server is starting up into memory before recording begins.
    #[serde(default)]
    pub loading: bool,
    /// It ended: it was stopped, another took its place, the microphone gave nothing, or it went on too long.
    pub done: bool,
    /// Why it ended, when something went wrong, in words for the person.
    pub error: Option<String>,
}

/// Which dictation engine the desktop mic uses.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum DictationEngine {
    #[default]
    Local,
    System,
}

/// One microphone input device available on this computer.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DictationDevice {
    pub id: String,
    pub name: String,
    pub default: bool,
}

/// The release of the engine in use, and the newest its makers publish once they were asked.
#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct LocalEngineState {
    /// The version in use: "1.9.0" of Splash, "b13361" of llama.cpp.
    pub version: String,
    /// The version Umbratic comes with.
    pub tested: String,
    /// The newest its makers publish, once they were asked.
    pub latest: Option<String>,
    /// That one is later than the one in use.
    pub newer: bool,
    pub checking: bool,
    /// It is being brought up to `latest`: `done` of `total` bytes are here.
    pub updating: bool,
    pub done: u64,
    pub total: u64,
    /// Why its makers could not be asked, or why it was not brought up to date.
    pub error: Option<String>,
}

/// The model of `models` a seat's `id` means: the one with that id, or else the one whose id has it as a word. A
/// seat kept from before its CLI listed the model by its whole id still says the short one, which the CLI takes
/// too: "fable" for "claude-fable-5-2[1m]".
pub fn listed<'a>(models: &'a [Model], id: &str) -> Option<&'a Model> {
    let word = |model: &&Model| !id.is_empty() && model.id.split(|letter: char| !letter.is_ascii_alphanumeric()).any(|part| part == id);
    models.iter().find(|model| model.id == id).or_else(|| models.iter().find(word))
}

/// What the engine is doing with a CLI now.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Busy {
    Installing,
    Updating,
    SigningIn,
    SigningOut,
}

/// The account a CLI is signed in with, in the CLI's own words.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Account {
    /// The e-mail it is signed in with, or what the CLI says in place of one: "grok.com", "API key".
    pub name: Option<String>,
    /// The plan the account is on: "Max", "Plus", "SuperGrok".
    pub plan: Option<String>,
}

/// One window of a CLI's usage limit, as the CLI itself reports it.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Limit {
    /// How long the window is, in minutes: 300 for a five-hour limit, 10080 for a weekly one.
    pub minutes: u32,
    /// How much of it is used, in percent. It can pass 100.
    pub used: f64,
    /// When it starts over, in seconds since 1970, when the CLI says.
    pub resets_at: Option<i64>,
    /// Optional model-scoped label, such as "Fable weekly limit", when the limit applies to a specific model bucket.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub label: Option<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProviderConnection {
    /// Ready to run: signed in, or for OpenCode, listing any model.
    pub signed_in: bool,
    /// Ready to run on its maker's free hosted models alone: none of the person's own providers is connected in it,
    /// which they may still do.
    pub free_only: bool,
    /// True once this CLI has ever been connected on this computer, so a disconnected CLI stays easy to spot and reconnect.
    pub was_connected: bool,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProviderCapabilities {
    pub can_sign_in: bool,
    /// True when "providers.signOut" can sign it out; false for a CLI that signs out only inside its own interface.
    pub can_sign_out: bool,
    /// Whether the CLI reports its limits to other programs at all.
    pub tells_limits: bool,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Provider {
    pub id: ProviderId,
    pub name: String,
    pub agent: String,
    pub cli: String,
    pub installed: bool,
    pub version: Option<String>,
    /// A newer version than the installed one, when the last look for updates found one.
    pub newer: Option<String>,
    #[serde(flatten)]
    pub connection: ProviderConnection,
    pub models: Vec<Model>,
    pub install: String,
    pub sign_in: String,
    #[serde(flatten)]
    pub capabilities: ProviderCapabilities,
    /// Who it is signed in as, once the CLI has said. Asked for with the limits, and not kept.
    pub account: Option<Account>,
    /// Where its maker lets the person see and change their plan, as an address a browser opens.
    pub plan_link: Option<String>,
    pub busy: Option<Busy>,
    pub link: Option<String>,
    /// True while `signingIn` when the CLI asks for an authentication code pasted from the browser.
    pub needs_code: bool,
    /// A verification code the CLI showed during sign-in for the person to confirm or enter in their browser.
    pub sign_in_code: Option<String>,
    pub error: Option<String>,
    /// The account's usage limits, shortest window first, as the CLI last reported them. Empty until it has.
    pub limits: Vec<Limit>,
    /// The command that keeps it working until a condition is met, written first in a message: "/goal". None for a CLI
    /// with none that works the way Umbratic runs it.
    pub goal: Option<String>,
    /// Until when it is at a usage limit, in milliseconds since 1970: a turn stopped at the limit, or a window of it
    /// reached 100. None while it has room.
    pub limited_until: Option<i64>,
}

/// Something a CLI's plugin system has: installed on this computer, or offered by a marketplace the CLI knows.
#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Plugin {
    /// What the CLI's own commands take: "formatter@acme".
    pub id: String,
    pub name: String,
    /// The marketplace it comes from, when the CLI says.
    pub from: Option<String>,
    pub version: Option<String>,
    /// What it is for, in full: its row shows the start, and all of it when clicked.
    pub description: Option<String>,
    /// Who its own manifest, or its marketplace's list, says made it.
    pub author: Option<String>,
    /// Where to read more of it, as an address a browser opens: the repository it comes from, or its maker's page.
    pub link: Option<String>,
    pub installed: bool,
    /// Switched on. An installed plugin can be off.
    pub enabled: bool,
    /// The person installed it and can remove it. One that came with the CLI or with an account stays.
    pub removable: bool,
}

/// An MCP server a CLI is set up with: its connector to a tool or a service.
#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Connector {
    pub name: String,
    /// The address it is reached at, or the command that starts it. Never its headers or its environment.
    pub target: String,
    /// What the CLI says of it: "Connected", "Needs authentication". None when it does not say.
    pub status: Option<String>,
    pub enabled: bool,
    /// The person added it and can remove it. One that came with a plugin or an account goes with that.
    pub removable: bool,
}

/// A skill or command in one of the CLI's own folders or enabled plugins.
#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Skill {
    pub name: String,
    pub description: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub author: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub link: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub path: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub content: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub from: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub kind: Option<String>,
}

/// One of Umbratic's own skills: instructions for recurring work that any CLI follows, kept in
/// `<data>/skills/<name>.md`. The CLIs' own skills are `Skill`.
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct UmbraticSkill {
    /// Kebab-case, unique: "weekly-update".
    pub name: String,
    /// One line on what it is for and when to use it.
    pub description: String,
}

/// One of Umbratic's skills with its instructions.
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct SkillText {
    pub name: String,
    pub description: String,
    pub body: String,
}

/// Work a channel's lead (or a single model) is given on a schedule (`automations.rs`).
#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Automation {
    pub id: String,
    pub channel_id: String,
    pub title: String,
    /// What the lead (or the chosen model) is asked each time it runs.
    pub prompt: String,
    pub schedule: Schedule,
    /// Umbratic's skills the lead gives the task it starts for it, or the chosen model reads.
    pub skills: Vec<String>,
    /// The single model that runs this automation; `None` runs it through the channel's team (lead + workers).
    pub model: Option<Seat>,
    /// The DM channel id where this automation last ran; `None` when it last ran with the team or has not run yet.
    pub last_channel_id: Option<String>,
    /// When it runs next, in milliseconds since 1970.
    pub next_run: i64,
    pub last_run: Option<i64>,
    pub paused: bool,
    pub created_at: i64,
}

/// What a CLI has beyond its own tools, as the CLI itself lists it. Asked for when its page opens and never
/// written down: all of it lives in the CLI's own files.
#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Extensions {
    pub provider: ProviderId,
    /// The installed ones, then the first of the ones its marketplaces offer, in the CLI's own order.
    pub plugins: Vec<Plugin>,
    /// How many plugins its marketplaces offer in all. A search finds the ones that are not in `plugins`.
    pub offered: usize,
    /// Why the plugins could not be listed, in the CLI's words.
    pub plugins_error: Option<String>,
    pub connectors: Vec<Connector>,
    pub connectors_error: Option<String>,
    pub skills: Vec<Skill>,
    /// The CLI has a command that switches a plugin on and off, and one that does it for a connector.
    pub switches_plugins: bool,
    pub switches_connectors: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ExtensionKind {
    Plugin,
    Connector,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ExtensionAction {
    /// A plugin from a marketplace, or a new connector, whose `target` is its address or its command.
    Install,
    Remove,
    Enable,
    Disable,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Role {
    Lead,
    Worker,
    Reviewer,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Access {
    Read,
    Auto,
    Full,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Seat {
    pub provider: ProviderId,
    pub model: String,
    #[serde(default = "unchosen")]
    pub effort: String,
    /// Runs in the model's fast mode, where its CLI has one.
    #[serde(default)]
    pub fast: bool,
}

/// The global team as the person set it on the members panel. A seat left `None` is not chosen yet: `seating.rs`
/// seats a null lead on the first signed-in CLI's default, and a null worker or reviewer where the lead sits.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct TeamSetup {
    pub lead: Option<Seat>,
    pub workers: Vec<Option<Seat>>,
    pub reviewer: Option<Seat>,
    /// The reviewer checks the team's work at the end of a run. Off, the team has no reviewer.
    pub review: bool,
    pub access: Access,
}

impl Default for TeamSetup {
    fn default() -> Self {
        TeamSetup { lead: None, workers: vec![None], reviewer: None, review: true, access: Access::Auto }
    }
}

impl TeamSetup {
    pub const MOST_WORKERS: usize = 8;

    /// Says what is wrong with a team the interface sent, if anything is.
    pub fn check(&self) -> Result<(), String> {
        if !(1..=Self::MOST_WORKERS).contains(&self.workers.len()) {
            return Err(format!("A team has between 1 and {} workers.", Self::MOST_WORKERS));
        }
        Ok(())
    }
}

/// The seats a run sits on, every one of them resolved to a CLI and a model.
#[derive(Clone, Debug, PartialEq)]
pub struct Seating {
    pub lead: Seat,
    pub workers: Vec<Seat>,
    pub reviewer: Option<Seat>,
    pub access: Access,
}

#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct Agent {
    pub handle: String,
    pub role: Role,
    pub name: String,
    pub provider: ProviderId,
    pub model: String,
    pub effort: String,
    /// Runs in its model's fast mode.
    pub fast: bool,
}

#[derive(Clone, Debug, Serialize)]
pub struct Team {
    pub agents: Vec<Agent>,
    pub access: Access,
}

/// Live context window usage of a channel's lead CLI session, kept in memory by the engine.
#[derive(Clone, Debug, Default, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ContextUsage {
    /// Tokens currently occupying the lead's context window (uncached + cache read + cache write input tokens).
    pub used: u64,
    /// Context window capacity in tokens, from the CLI or model catalog.
    pub window: u64,
    /// Input tokens served from the provider's prompt cache on the latest model call.
    pub cached: u64,
    /// True while the engine is compacting the lead's CLI session.
    pub compacting: bool,
    /// True when the lead currently has a saved CLI session that can be compacted or reset.
    pub has_session: bool,
}

/// Why a channel waits on the person, read from the lead's latest reply to them (`team::waiting`).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Waiting {
    /// The reply ends with a `QUESTION:` line.
    Question,
    /// The run ended with an error: the lead's turn failed.
    Stopped,
    /// The usage limit that paused it has reset, and it goes on only when the person says so. Worked out from the pause,
    /// never stored.
    Limit,
}

/// End-of-task landing card status when changes remain isolated on a channel's branch.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum LandingStatus {
    Ready,
    AppliedLocal,
    AppliedPushed,
    KeptSeparate,
    BranchPushed,
    Conflict,
    PushBlocked,
}

/// User-triggered or automatic landing actions for a channel's branch changes.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum LandingAction {
    Apply,
    ApplyAndPush,
    Push,
    Keep,
    PushBranch,
    ResolveConflicts,
}

/// End-of-task landing summary and current integration status for a channel.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Landing {
    pub status: LandingStatus,
    pub run_id: String,
    pub branch: String,
    pub base_branch: String,
    pub remote_label: Option<String>,
    pub files_changed: u32,
    pub insertions: u32,
    pub deletions: u32,
    pub error: Option<String>,
}

/// A project, an icon down the left of the window: the folders its new chats work in, and all its chats.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Project {
    pub id: String,
    pub name: String,
    /// The folder its new chats work in. None: each new chat works in a scratch folder of its own.
    pub folder: Option<String>,
    /// Folders its new chats may read and change besides `folder`.
    pub extra_folders: Vec<String>,
    /// What its generated picture is drawn from (`projectArt.ts`): another seed is another picture.
    pub seed: String,
    /// The picture the person chose in place of the generated one: a file the engine keeps, read with `images.read`.
    pub picture: Option<String>,
    /// What the person wrote for every agent in its chats to follow, as an AGENTS.md is; empty when there is nothing.
    pub notes: String,
    /// Milliseconds since 1970.
    pub created_at: i64,
}

/// The two kinds of chat a project has: a `channel` is a chat with the lead of a team; a `dm`, a direct chat, is with
/// one CLI on one model.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ChannelKind {
    Channel,
    Dm,
}

/// What an agent's CLI asks the person before it goes on: whether it may use a tool. Its turn waits for the answer.
#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Asking {
    /// Names the question to `channels.allow`.
    pub id: String,
    /// Who asks, by name: "Claude Opus 5.5", "Worker 1".
    pub agent: String,
    /// The tool, as its CLI names it: "Write", "Bash".
    pub tool: String,
    /// What it would do with it, in a line: the file, the command. Empty when the CLI does not say.
    pub detail: String,
    /// A question to the person rather than a tool to allow: answered with `answers` on `channels.allow`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub questions: Option<Vec<AskQuestion>>,
    /// The app it would open, when that is what it asks.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub app: Option<AskApp>,
    /// Plain short name of what "Always allow" would cover, for a tooltip. Absent when Always is not offered.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub always: Option<String>,
}

/// A kept "Always allow" rule, listed and removable in Settings.
#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Approval {
    pub id: String,
    pub kind: String,
    pub name: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub detail: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub icon: Option<String>,
    /// The project this rule is limited to, by name; absent for rules that hold everywhere (apps).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub project: Option<String>,
}

/// An app an agent asks to open, as this computer knows it.
#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AskApp {
    pub name: String,
    /// A picture as a `data:` URL, when it has one.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub icon: Option<String>,
    /// The command to show with it, when it is more than opening the app of that name.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub command: Option<String>,
}

/// One of the questions a CLI asks the person to choose an answer to (Claude Code's AskUserQuestion).
#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AskQuestion {
    pub question: String,
    pub header: String,
    pub options: Vec<AskOption>,
    pub multi_select: bool,
}

/// One answer to choose for an `AskQuestion`.
#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AskOption {
    pub label: String,
    pub description: String,
}

#[derive(Clone, Debug, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Pending {
    pub working: bool,
    /// The ids of the person's messages that wait for the lead's next turn, oldest first: written while it worked, and
    /// not read as it went.
    pub queued: Vec<String>,
    /// The ids of the person's messages written to the lead's CLI as it works that it has not read yet.
    pub sent: Vec<String>,
    /// The ids of the person's messages written while the lead worked, in the run under way, that it has read.
    pub read: Vec<String>,
    /// Whether Send now can hand what is queued to the lead at once: its CLI reads as it works, or its turn under way
    /// can end early and go on in the same session.
    pub send_now: bool,
    /// What an agent's CLI asks before it goes on, the oldest of what is asked: `channels.allow` answers it.
    pub asking: Option<Asking>,
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ChannelPause {
    /// Until when its lead is paused at a usage limit, in milliseconds since 1970.
    pub paused_until: Option<i64>,
    /// The CLIs whose limits paused it.
    pub paused_by: Vec<ProviderId>,
    /// Whether any task in this channel is paused at a usage limit (display-only; does not set `working`).
    #[serde(default)]
    pub tasks_paused: bool,
    /// Whether what a usage limit paused in it goes on by itself once the limit resets.
    pub auto_continue: bool,
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Channel {
    pub id: String,
    /// The project it is in.
    pub project_id: String,
    pub kind: ChannelKind,
    pub name: String,
    /// The folder it works in. None works in a scratch folder of its own in Umbratic's data folder.
    pub folder: Option<String>,
    /// Folders its team may read and change besides `folder`, which stays the one it works and commits in. Each CLI
    /// is handed them as they are, with no worktree of their own. Always empty on a DM.
    pub extra_folders: Vec<String>,
    /// The model a DM chats with. None on a channel.
    pub model: Option<Seat>,
    /// This channel's team, as resolved now (lead, workers, optional reviewer, and access). None on a DM.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub team: Option<Team>,
    /// A DM works in a git worktree of its own instead of in the folder itself. A channel's team always does.
    pub worktree: bool,
    #[serde(flatten)]
    pub pending: Pending,
    pub unread: u32,
    /// What the person has to answer before the team goes on. The person writing back clears it.
    pub waiting: Option<Waiting>,
    /// The line of the lead's reply that asks, while `waiting` is a question.
    pub question: Option<String>,
    /// When the lead last replied to the person, in milliseconds since 1970.
    pub replied_at: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub context: Option<ContextUsage>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub landing: Option<Landing>,
    #[serde(flatten)]
    pub pause: ChannelPause,
    /// The message the person would likely send next, as the lead's latest reply suggests it, until either writes again.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub suggestion: Option<String>,
    /// A chat (team channel or direct chat) put away: kept compressed with everything in it, but left off the lists,
    /// the sidebar's dot and the Board. Writing in it brings it back. Deleted 30 days after `archived_at`.
    pub archived: bool,
    /// When it was archived, while it is: it is deleted 30 days after.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub archived_at: Option<i64>,
    /// A DM chat an automation made for itself: a model's row opens it only while it is the chat last open with
    /// that model.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub automation: bool,
    pub created_at: i64,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Theme {
    #[default]
    System,
    Light,
    Dark,
}

/// When Umbratic keeps the computer and its screen on: never, while agents on this computer work, or while it is open.
/// Settings stored before there was a choice say `true` or `false`, read as `Always` and `Off`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase", from = "KeepAwakeStored")]
pub enum KeepAwake {
    #[default]
    Off,
    Working,
    Always,
}

#[derive(Deserialize)]
#[serde(untagged)]
enum KeepAwakeStored {
    Was(bool),
    Is(KeepAwakeChoice),
}

#[derive(Deserialize)]
#[serde(rename_all = "lowercase")]
enum KeepAwakeChoice {
    Off,
    Working,
    Always,
}

impl From<KeepAwakeStored> for KeepAwake {
    fn from(stored: KeepAwakeStored) -> Self {
        match stored {
            KeepAwakeStored::Was(true) | KeepAwakeStored::Is(KeepAwakeChoice::Always) => Self::Always,
            KeepAwakeStored::Was(false) | KeepAwakeStored::Is(KeepAwakeChoice::Off) => Self::Off,
            KeepAwakeStored::Is(KeepAwakeChoice::Working) => Self::Working,
        }
    }
}

/// A browser the Playwright MCP server drives.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Browser {
    /// Chrome's headless shell, which Umbratic downloads into Playwright's cache once the person agrees.
    Chromium,
    /// Google Chrome, when it is installed.
    Chrome,
    /// Microsoft Edge, when it is installed.
    Edge,
}

/// Browser and computer access are granted separately, both per CLI. Omitted and new CLIs start blocked.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(transparent)]
pub struct ComputerSettings {
    #[serde(deserialize_with = "provider_switches")]
    pub enabled: BTreeMap<ProviderId, bool>,
}

impl Default for ComputerSettings {
    fn default() -> Self {
        Self { enabled: ProviderId::ALL.into_iter().map(|id| (id, false)).collect() }
    }
}

fn provider_switches<'de, D: serde::Deserializer<'de>>(input: D) -> Result<BTreeMap<ProviderId, bool>, D::Error> {
    let mut access = ComputerSettings::default();
    let switches = BTreeMap::<String, serde_json::Value>::deserialize(input)?;
    for (id, on) in &mut access.enabled {
        if let Some(value) = switches.get(id.as_str()) {
            *on = bool::deserialize(value).map_err(serde::de::Error::custom)?;
        }
    }
    Ok(access.enabled)
}

impl ComputerSettings {
    pub fn active_for(&self, id: ProviderId) -> bool {
        self.enabled.get(&id).copied().unwrap_or(false)
    }
}

/// Browser access through Playwright MCP and the browser all CLIs use.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct BrowserSettings {
    #[serde(flatten)]
    pub access: ComputerSettings,
    /// None, or one no longer installed: Google Chrome if installed, else Microsoft Edge, else Chromium.
    pub chosen: Option<Browser>,
}

/// Who makes a big job, such as a video of several scenes or a site of several pages: set in Settings › Team.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum BigJobs {
    /// The lead asks the person before it builds one.
    Ask,
    /// The lead designs it and its workers build the volume.
    #[default]
    Workers,
    /// The lead makes all of it.
    Lead,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct NotificationEvents {
    pub questions: bool,
    pub tasks: bool,
    pub automations: bool,
}

impl Default for NotificationEvents {
    fn default() -> Self {
        Self { questions: true, tasks: true, automations: true }
    }
}

/// Which system notifications the desktop shows, set in Settings › Notifications.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct NotificationSettings {
    #[serde(flatten)]
    pub events: NotificationEvents,
    pub sound: bool,
}

impl Default for NotificationSettings {
    fn default() -> Self {
        Self { events: NotificationEvents::default(), sound: true }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct ComposerSettings {
    pub send_with_enter: bool,
    /// The message box offers the person's likely next message (`Channel::suggestion`).
    pub suggest_replies: bool,
    /// What is written while the team works waits for the run's answer, instead of steering it.
    pub queue_messages: bool,
}

impl Default for ComposerSettings {
    fn default() -> Self {
        Self { send_with_enter: true, suggest_replies: true, queue_messages: false }
    }
}

/// What the person set in Settings. A field that was never stored has its value from `default`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Settings {
    pub theme: Theme,
    #[serde(flatten)]
    pub composer: ComposerSettings,
    pub check_updates: bool,
    pub shortcuts: BTreeMap<String, Option<String>>,
    /// The person's display name for chat messages and their face at the foot of the rail. Blank shows "You".
    pub user_name: String,
    /// Saved horizontal width of the composer prompt box in logical pixels; None uses the default width.
    pub composer_width: Option<u32>,
    /// Saved horizontal width of the right-hand team panel in logical pixels; None uses the default width.
    pub panel_width: Option<u32>,
    /// Saved width of the sidebar in logical pixels; None uses the default width.
    pub sidebar_width: Option<u32>,
    /// When to keep the computer and its screen on.
    pub keep_awake: KeepAwake,
    /// The Board shows the workers' tasks. Off, it shows only those that need the person.
    pub board_workers: bool,
    /// How far back the Board's Done goes, in hours: 12, 24 or 168.
    pub board_hours: u16,
    /// After how many hours without anything new a chat is archived by itself: 24, 48 or 72, or 0 for never.
    pub auto_archive_hours: u16,
    /// Browser access through Playwright MCP, globally and per CLI.
    pub browser: BrowserSettings,
    /// Computer use in isolated background windows, per CLI.
    pub computer: ComputerSettings,
    /// Relative paths or patterns of small local ignored files (such as `.env`) copied into fresh worktrees.
    pub copy_ignored: Vec<String>,
    /// Who makes a big job in a chat with a team.
    pub big_jobs: BigJobs,
    /// The effort last chosen for a model in a DM, by `provider/model`: what a new chat with it starts at.
    pub efforts: BTreeMap<String, String>,
    /// The chat last open in a project or with a model in a project: the one its icon or row opens.
    pub last_chats: BTreeMap<String, String>,
    /// The models the person keeps in the list of Direct Messages.
    pub dm_models: Vec<Seat>,
    /// Agents on local models may use the internet. Without it their sandbox lets them reach only their model and
    /// Umbratic's tools (`sandbox.rs`).
    pub local_internet: bool,
    /// How each local model runs, by its id: what is not set is its default.
    pub local_models: BTreeMap<String, LocalModelSettings>,
    /// Which dictation engine the desktop composer mic uses when pressed.
    pub dictation_engine: DictationEngine,
    /// Selected microphone device name for local dictation, or None for the system default.
    pub dictation_device: Option<String>,
    /// Which system notifications the desktop shows.
    pub notifications: NotificationSettings,
}

/// How a local model runs, set in Settings › Local models. A change applies the next time it starts.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct LocalModelSettings {
    /// The context it is given, in tokens: 64K when not set, or the model's own when that is less.
    pub context: Option<u64>,
    /// The bits each entry of its KV cache takes, 4, 8 or 16: 8 when not set.
    pub kv: Option<u8>,
    /// Whether this local model may spawn subagents in direct messages: allowed when not set.
    pub subagents: Option<bool>,
}

impl Settings {
    const MOST_SHORTCUTS: usize = 64;
    const MOST_EFFORTS: usize = 256;
    const MOST_DM_MODELS: usize = 64;
    const MOST_LAST_CHATS: usize = 1024;
    const MOST_LOCAL_MODELS: usize = 256;
    const LONGEST_MODEL: usize = 200;
    const LONGEST_CHORD: usize = 40;
    const LONGEST_NAME: usize = 80;
    const MIN_COMPOSER_WIDTH: u32 = 440;
    const MAX_COMPOSER_WIDTH: u32 = 1200;
    const MIN_PANEL_WIDTH: u32 = 260;
    const MAX_PANEL_WIDTH: u32 = 540;
    const MIN_SIDEBAR_WIDTH: u32 = 200;
    const MAX_SIDEBAR_WIDTH: u32 = 400;

    /// Says what is wrong with settings the interface sent, if anything is.
    pub fn check(&self) -> Result<(), String> {
        let range = |val: Option<u32>, min, max, msg: &str| match val {
            Some(w) if !(min..=max).contains(&w) => Err(msg.to_owned()),
            _ => Ok(()),
        };
        if self.user_name.chars().count() > Self::LONGEST_NAME {
            return Err(format!("Your name can be at most {} characters.", Self::LONGEST_NAME));
        }
        range(
            self.composer_width,
            Self::MIN_COMPOSER_WIDTH,
            Self::MAX_COMPOSER_WIDTH,
            &format!("Message box width must be between {} and {} pixels.", Self::MIN_COMPOSER_WIDTH, Self::MAX_COMPOSER_WIDTH),
        )?;
        range(
            self.panel_width,
            Self::MIN_PANEL_WIDTH,
            Self::MAX_PANEL_WIDTH,
            &format!("Team panel width must be between {} and {} pixels.", Self::MIN_PANEL_WIDTH, Self::MAX_PANEL_WIDTH),
        )?;
        range(
            self.sidebar_width,
            Self::MIN_SIDEBAR_WIDTH,
            Self::MAX_SIDEBAR_WIDTH,
            &format!("The sidebar can be between {} and {} pixels wide.", Self::MIN_SIDEBAR_WIDTH, Self::MAX_SIDEBAR_WIDTH),
        )?;
        if !matches!(self.board_hours, 12 | 24 | 168) {
            return Err("The Board can show the last 12 hours, 24 hours or 7 days.".to_owned());
        }
        if !matches!(self.auto_archive_hours, 0 | 24 | 48 | 72) {
            return Err("Chats can be archived after 24, 48 or 72 hours, or never.".to_owned());
        }
        let named = |text: &str, longest: usize| !text.is_empty() && text.len() <= longest;
        if self.shortcuts.len() > Self::MOST_SHORTCUTS
            || !self.shortcuts.iter().all(|(id, chord)| named(id, Self::LONGEST_CHORD) && chord.as_deref().is_none_or(|c| named(c, Self::LONGEST_CHORD)))
        {
            return Err("Those shortcuts cannot be kept.".to_owned());
        }
        if self.efforts.len() > Self::MOST_EFFORTS
            || !self.efforts.iter().all(|(model, effort)| named(model, Self::LONGEST_MODEL) && named(effort, Self::LONGEST_CHORD))
        {
            return Err("Those efforts cannot be kept.".to_owned());
        }
        if self.last_chats.len() > Self::MOST_LAST_CHATS
            || !self.last_chats.iter().all(|(model, chat)| named(model, Self::LONGEST_MODEL) && named(chat, Self::LONGEST_NAME))
        {
            return Err("Those chats cannot be kept.".to_owned());
        }
        if self.dm_models.len() > Self::MOST_DM_MODELS
            || !self.dm_models.iter().all(|seat| named(&seat.model, Self::LONGEST_MODEL) && named(&seat.effort, Self::LONGEST_CHORD))
        {
            return Err("Those direct message models cannot be kept.".to_owned());
        }
        if self.local_models.len() > Self::MOST_LOCAL_MODELS
            || !self.local_models.iter().all(|(id, chosen)| {
                named(id, Self::LONGEST_MODEL)
                    && chosen.context.is_none_or(|context| (1024..=1_048_576).contains(&context))
                    && chosen.kv.is_none_or(|kv| matches!(kv, 4 | 8 | 16))
            })
        {
            return Err("Those model settings cannot be kept.".to_owned());
        }
        if self.copy_ignored.len() > 32
            || self.copy_ignored.iter().any(|entry| {
                entry.trim().is_empty()
                    || entry.chars().count() > 120
                    || entry.contains('\0')
                    || entry.starts_with(['/', '\\'])
                    || entry.split(['/', '\\']).any(|seg| seg == "..")
            })
        {
            return Err("Local files to copy must be up to 32 relative paths inside the folder.".to_owned());
        }
        if self.dictation_device.as_deref().is_some_and(|name| name.chars().count() > 200) {
            return Err("Microphone name is too long.".to_owned());
        }
        Ok(())
    }
}

impl Default for Settings {
    fn default() -> Self {
        Settings {
            theme: Theme::System,
            composer: ComposerSettings::default(),
            check_updates: true,
            shortcuts: BTreeMap::new(),
            user_name: String::new(),
            composer_width: None,
            panel_width: None,
            sidebar_width: None,
            keep_awake: KeepAwake::Off,
            board_workers: true,
            board_hours: 24,
            auto_archive_hours: 48,
            browser: BrowserSettings::default(),
            computer: ComputerSettings::default(),
            copy_ignored: vec![".env".to_owned(), ".env.local".to_owned(), ".env.development".to_owned()],
            big_jobs: BigJobs::Workers,
            efforts: BTreeMap::new(),
            last_chats: BTreeMap::new(),
            dm_models: Vec::new(),
            local_internet: false,
            local_models: BTreeMap::new(),
            dictation_engine: DictationEngine::default(),
            dictation_device: None,
            notifications: NotificationSettings::default(),
        }
    }
}

/// Something Umbratic downloads for itself: how far a download that runs has got, and why the last one failed.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Download {
    /// Percent done while it runs; None while none runs.
    pub progress: Option<u8>,
    /// Why the last one failed. Cleared when another starts.
    pub error: Option<String>,
}

/// The browser agents use with Browser access, and Chromium's download.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct BrowserState {
    /// The browser in effect: the one chosen when it is there, else Google Chrome, else Microsoft Edge, else Chromium.
    pub current: Browser,
    /// Google Chrome and Microsoft Edge, those installed on this computer.
    pub installed: Vec<Browser>,
    /// Chromium for this version of Umbratic is downloaded.
    pub downloaded: bool,
    pub download: Download,
    /// About how many megabytes Chromium's download is.
    pub megabytes: u32,
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Startup {
    /// The data could not be read when the engine started: it was moved to `backups/` and Umbratic started afresh.
    pub recovered: bool,
    /// True once on the first launch of 0.5.1 over an earlier database with existing data, until the person continues
    /// past the clean-slate disclaimer (`app.reset`).
    pub fresh_start: bool,
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Snapshot {
    pub providers: Vec<Provider>,
    /// The engine has looked for the CLIs since it started. Until then `providers` are those it found last time, and
    /// none on a first start.
    pub looked: bool,
    /// In the order the person put them, new ones last.
    pub projects: Vec<Project>,
    pub channels: Vec<Channel>,
    pub team: Team,
    pub current: Option<String>,
    pub settings: Settings,
    /// The browser agents use with Browser access, and whether it is ready.
    pub browser: BrowserState,
    /// Whether the dictation model (Cohere Transcribe) is on this computer and ready.
    pub dictation: bool,
    pub drafts: BTreeMap<String, String>,
    /// The ids of the channels with images kept in their unsent draft. The images are read with `channels.draftImages`.
    pub draft_images: Vec<String>,
    #[serde(flatten)]
    pub startup: Startup,
    pub home: String,
    pub data: String,
    pub version: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum MessageKind {
    Message,
    Task,
    Report,
    Review,
    Error,
    /// A quiet line in a task's thread: its work moved to another CLI at a usage limit. Its body is
    /// `{"from": ProviderId, "to": ProviderId, "until": ms}`.
    Moved,
    /// A quiet line in the main chat: the lead saved one of Umbratic's skills. Its body is the skill's name.
    Skill,
    /// An automation's run, in the main chat from `automation` to the lead. Its body is
    /// `{"id": string, "title": string, "prompt": string, "skills": string[]}`.
    Automation,
    /// A quiet line in the main chat: the lead made an automation. Its body is `{"id": string, "title": string}`.
    Scheduled,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Verdict {
    Pass,
    Fail,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Author {
    pub name: String,
    pub role: Role,
    pub provider: ProviderId,
    pub model: String,
    /// The reasoning effort the seat was pinned to, if any (e.g. `"high"`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub effort: Option<String>,
    /// The tokens a second a model of this computer's wrote the message's turn at, as its server said.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub speed: Option<f64>,
}

impl From<&Agent> for Author {
    fn from(agent: &Agent) -> Self {
        Author {
            name: agent.name.clone(),
            role: agent.role,
            provider: agent.provider,
            model: agent.model.clone(),
            effort: (!agent.effort.is_empty() && agent.effort != "default").then(|| agent.effort.clone()),
            speed: None,
        }
    }
}

impl Author {
    /// The author of a message whose turn was written at `speed`.
    pub fn at(mut self, speed: Option<f64>) -> Author {
        self.speed = speed;
        self
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ImageAttachment {
    pub uri: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub media_type: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MessageImage {
    pub path: String,
    pub media_type: String,
    /// The address the reply shows it by, `![what it shows](address)`: it is drawn there. None for a picture that was sent.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source: Option<String>,
    /// Intrinsic pixel dimensions read from the image header when kept, so the UI sizes its box before pixels load.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub width: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub height: Option<u32>,
    /// The kept video this is a still of, which `files.read` opens. `path` is empty when no still could be made.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub video: Option<String>,
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Message {
    pub id: String,
    pub channel_id: String,
    pub run_id: String,
    pub seq: i64,
    pub from: String,
    pub to: Vec<String>,
    pub kind: MessageKind,
    pub main: bool,
    pub body: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub images: Vec<MessageImage>,
    pub verdict: Option<Verdict>,
    pub author: Option<Author>,
    /// The task whose thread it is in, or none for the main chat and what is around it.
    pub thread: Option<String>,
    pub at: i64,
}

/// Where a task of a channel stands.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum TaskStatus {
    /// Its worker is at it, or has reported and the lead has not finished it yet.
    Working,
    /// Its worker asked something, merging its work hit conflicts, or the reviewer sent it back.
    Waiting,
    Done,
    /// Its worker's turn failed.
    Failed,
    Stopped,
    /// Its worker's CLI is at a usage limit and no other could take it on: it goes on by itself at `resumes_at`.
    Paused,
    /// Waiting in the channel's queue until a worker seat frees up.
    Queued,
    /// Its work is merged and the reviewer is checking its diff in the background while its worker seat is free.
    Reviewing,
}

/// Work the lead handed to one worker seat, with the thread it is talked over in.
#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Task {
    /// Its number in the channel: "1", "2"…
    pub id: String,
    pub channel_id: String,
    /// The worker seat it is on: "worker-2".
    pub handle: String,
    pub title: String,
    pub status: TaskStatus,
    /// It changes files, in a worktree of its own; else it only reads.
    pub writes: bool,
    /// What the lead asked of it: the prompt its worker was given, and what the reviewer checks it against.
    pub request: String,
    /// The worker it runs on, and its model.
    pub author: Author,
    /// How many messages its thread holds.
    pub replies: u32,
    /// The `seq` of the lead's message in the main chat it hangs under.
    pub root_seq: i64,
    /// Where its changes went once it was done: a writing task's, on the branch the person's folder is on.
    pub landing: Option<TaskLanding>,
    /// When a paused task goes on, in milliseconds since 1970.
    pub resumes_at: Option<i64>,
    pub created_at: i64,
    pub updated_at: i64,
}

/// Where a finished task's changes stand in the person's folder.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum TaskLandingStatus {
    /// They are on the folder's branch, as one commit; in a folder that is not a git repository, in the folder itself.
    Applied,
    /// Undo took them off again.
    Undone,
    /// The folder's branch went to its remote with them.
    Pushed,
    /// Git refused them, and nothing changed: `error` says why and what to do.
    Blocked,
}

/// What a finished writing task changed, and where that went.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TaskLanding {
    pub status: TaskLandingStatus,
    /// The branch the person's folder is on. Empty for a folder that is not a git repository.
    pub branch: String,
    /// The commit they landed as. None while blocked, and in a folder that is not a git repository.
    pub commit: Option<String>,
    pub files_changed: u32,
    pub insertions: u32,
    pub deletions: u32,
    /// The paths changed, at most `TaskLanding::MOST_FILES`.
    pub files: Vec<String>,
    /// Where the branch's remote is, such as `github.com/owner/repo`. None without one.
    pub remote_label: Option<String>,
    /// The pull request opened for them, or the page to open one on.
    pub pr_url: Option<String>,
    pub error: Option<String>,
}

impl TaskLanding {
    pub const MOST_FILES: usize = 50;
}

/// What a step of a turn is.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum StepKind {
    /// Something the agent wrote on the way to its answer.
    Text,
    /// A tool it used.
    Tool,
    /// What a command it ran printed.
    Output,
}

/// What kind of thing a tool step did, for the line that sums up a stretch of them: "Read 9 files, ran 3 commands".
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum StepAct {
    /// It read a file.
    Read,
    /// It changed a file.
    Edit,
    /// It ran a command.
    Run,
    /// It searched the folder.
    Search,
    /// It searched or read the web.
    Web,
    /// It started a sub-agent of its CLI's own.
    Agent,
    /// A sub-agent of its CLI's own or a command it left in the background ended: the last step under the call that
    /// started it.
    AgentDone,
    /// It added a task to its to-do list.
    TaskAdded,
    /// It started a task of its to-do list.
    TaskStarted,
    /// It completed a task of its to-do list.
    TaskCompleted,
    /// Any other tool.
    Other,
}

/// One thing an agent did in a turn, as its CLI said it: the detail behind its thread.
#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Step {
    pub id: i64,
    pub channel_id: String,
    pub run_id: String,
    pub handle: String,
    /// The `seq` of the channel's newest message when the turn this happened in began: the step comes after that
    /// message.
    pub after: i64,
    pub kind: StepKind,
    /// The words written, a few words on the tool ("Reading app.ts"), or what was printed.
    pub body: String,
    /// The whole of what a tool was given, when the few words leave some out: the command, the path, the search.
    pub detail: Option<String>,
    pub at: i64,
    /// The id its CLI gave a tool call that started a sub-agent of the CLI's own or a command in the background, on the
    /// step for that call.
    pub call: Option<String>,
    /// On a step a CLI's own sub-agent did: the `call` that started it.
    pub within: Option<String>,
    /// On a tool step: what kind of thing the tool did.
    pub act: Option<StepAct>,
    /// On a tool step: the pictures it looked at, kept as copies in Umbratic's `images/` folder.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub images: Vec<MessageImage>,
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Activity {
    pub channel_id: String,
    pub handle: String,
    pub working: bool,
    pub note: String,
    /// Who is at work, for an agent with no seat on the team: a subagent, which no message names until it reports.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub author: Option<Author>,
    /// Live tokens-per-second speed when running on a local model.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub speed: Option<f64>,
}

#[derive(Clone, Debug, Serialize)]
pub struct BrowseEntry {
    pub name: String,
    pub path: String,
    pub folder: bool,
}

#[derive(Clone, Debug, Serialize)]
pub struct Browse {
    pub path: String,
    pub parent: Option<String>,
    pub entries: Vec<BrowseEntry>,
}

/// A page, document or picture an agent kept for the person (`artifacts.rs`).
#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Artifact {
    pub id: String,
    pub project_id: String,
    /// The chat it was last kept from.
    pub channel_id: String,
    pub title: String,
    pub path: String,
    /// The CLI of the agent that last kept it.
    pub provider: Option<ProviderId>,
    pub created_at: i64,
    pub updated_at: i64,
}

/// An artifact on the person's Claude account.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ClaudeArtifact {
    pub title: String,
    pub url: String,
    /// When it last changed, as claude.ai writes it (RFC 3339).
    pub updated_at: String,
    /// A web page, which can be shown here; anything else opens on claude.ai.
    pub page: bool,
    /// The kind claude.ai listed it as (e.g. "web page", "Design", "Docs").
    #[serde(default)]
    pub kind: String,
}

/// The person's Claude artifacts as they were last listed; `at` is none when they never were.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ClaudeArtifacts {
    pub at: Option<i64>,
    pub items: Vec<ClaudeArtifact>,
}

/// One file read from a workspace folder for the in-app file viewer.
#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct FileView {
    pub path: String,
    pub relative_path: String,
    pub name: String,
    pub content: String,
    pub lines: usize,
    pub truncated: bool,
    pub binary: bool,
    pub size: u64,
    /// How to show a file that is not text: a PDF, a picture or an Office file.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub document: Option<DocumentView>,
}

/// `kind` is `pdf` (pages drawn by `files.page`), `image`, `slides`, `document` or `sheets` (content read from the
/// file), or `none`, with `message` saying why.
#[derive(Clone, Debug, Default, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DocumentView {
    pub kind: String,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub pages: Vec<PageSize>,
    /// The pages the file has, which may be more than are listed.
    #[serde(skip_serializing_if = "is_zero")]
    pub page_total: usize,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub url: Option<String>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub sections: Vec<DocumentSection>,
    /// Whether some of the content was left out for being too much.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub cut: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub message: Option<String>,
}

fn is_zero<T: PartialEq + Default>(n: &T) -> bool {
    *n == T::default()
}

/// A piece of a video, from the place asked, in base64. Empty past its end.
#[derive(Clone, Debug, Serialize)]
pub struct FilePart {
    pub data: String,
}

/// A page's size in points.
#[derive(Clone, Copy, Debug, PartialEq, Serialize)]
pub struct PageSize {
    pub width: f32,
    pub height: f32,
}

/// A slide, a sheet, or a whole text document.
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct DocumentSection {
    pub title: Option<String>,
    pub blocks: Vec<DocumentBlock>,
}

/// `kind` is `heading`, `text`, `item` (a list line, `level` deep), `table` or `image`.
#[derive(Clone, Debug, Default, PartialEq, Serialize)]
pub struct DocumentBlock {
    pub kind: String,
    #[serde(skip_serializing_if = "is_zero")]
    pub level: u32,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub text: Option<String>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub rows: Vec<Vec<String>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub url: Option<String>,
}

/// One page as a PNG `data:` URL, with its size in pixels.
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct PageImage {
    pub url: String,
    pub width: u32,
    pub height: u32,
}

/// A file or folder in a channel's folder that `files.find` found, its path relative to the folder.
/// For an extra folder attached to the chat, `path` is absolute and `root` names that folder.
#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Found {
    pub path: String,
    pub folder: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub root: Option<String>,
}

/// What `channels.git` finds of the branch a chat's model works on, read with local git commands only.
#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct GitState {
    /// The branch checked out where the model works: the chat's folder, or the chat's own worktree.
    pub branch: String,
    /// The branch its work goes into: for a chat in a worktree of its own, the branch the person's folder is on (as
    /// its landing card has it); otherwise the repository's default branch. None when unknown or when it is `branch`.
    pub base: Option<String>,
    /// There are changes not yet committed, untracked files included.
    pub dirty: bool,
    /// Commits on `branch` that no remote-tracking branch has: not yet pushed. 0 without a remote.
    pub ahead: u32,
    /// Commits on `branch` that `base` lacks. 0 without a base.
    pub unmerged: u32,
    /// The repository has a remote to push to.
    pub remote: bool,
}

/// A live headless browser an agent currently has open through Playwright MCP.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BrowserSession {
    /// Unique id for this session, passed to `browser.watch`.
    pub id: String,
    /// Channel or direct message whose agent opened the browser.
    pub channel_id: String,
    /// Handle of the agent using it (`lead`, `worker-1`, `subagent-1`, …).
    pub handle: String,
    /// Page title of the active tab, when available.
    pub title: String,
    /// URL of the active tab.
    pub url: String,
    /// Milliseconds since 1970 when the browser was first seen open.
    pub started_at: i64,
}

/// One live JPEG frame from a watched browser session, carried as a `data:image/jpeg;base64,…` URI.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BrowserFrame {
    pub id: String,
    pub uri: String,
    pub width: u32,
    pub height: u32,
    pub url: String,
    pub title: String,
}

/// A live background or attached application window an agent currently controls through Computer use.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ComputerSession {
    /// Unique id for this session, passed to `computer.watch`.
    pub id: String,
    /// Channel or direct message whose agent opened or attached to this window.
    pub channel_id: String,
    /// Handle of the agent using it (`lead`, `worker-1`, `subagent-1`, …).
    pub handle: String,
    /// Application name (e.g. `Umbratic`).
    pub app: String,
    /// Current window title.
    pub title: String,
    /// Window width in pixels.
    pub width: u32,
    /// Window height in pixels.
    pub height: u32,
    /// Epoch milliseconds when this session started.
    pub started_at: i64,
    /// True when running isolated in the background without touching the user's desktop.
    pub background: bool,
}

/// One live JPEG frame from a watched computer-use window session, carried as a `data:image/jpeg;base64,…` URI.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ComputerFrame {
    pub id: String,
    pub uri: String,
    pub width: u32,
    pub height: u32,
    pub app: String,
    pub title: String,
}

/// The person, as a message's `from` or `to`.
pub const USER: &str = "user";
/// An automation, as the `from` of the message it posts when it runs.
pub const AUTOMATION: &str = "automation";
/// The person's answers to an agent's questions, as the `from` of the quiet line in the main chat that keeps them once
/// they are sent. Its body is `{"questions": [{"question": string, "answer": string}]}`.
pub const ANSWERS: &str = "answers";
pub const LEAD: &str = "lead";
pub const REVIEWER: &str = "reviewer";

/// The agents of a team with their handles: the lead, `worker-1`…, then `reviewer`.
pub fn agents(team: &Seating, name: impl Fn(ProviderId) -> String) -> Vec<Agent> {
    let seat = |handle: String, role, seat: &Seat| Agent {
        handle,
        role,
        name: name(seat.provider),
        provider: seat.provider,
        model: seat.model.clone(),
        effort: seat.effort.clone(),
        fast: seat.fast,
    };
    let mut all = vec![seat(LEAD.into(), Role::Lead, &team.lead)];
    all.extend(team.workers.iter().enumerate().map(|(index, worker)| seat(format!("worker-{}", index + 1), Role::Worker, worker)));
    all.extend(team.reviewer.iter().map(|reviewer| seat(REVIEWER.into(), Role::Reviewer, reviewer)));
    all
}

/// Another computer this one reaches, added by the person (`remote/environments.rs`): through remote control, with the
/// pairing as the interface's remote client keeps it, opaque to the engine; or a server over SSH (`remote/ssh.rs`),
/// with where `ssh` reaches it and no pairing. And the name shown for it.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Environment {
    pub id: String,
    pub name: String,
    pub pairing: serde_json::Value,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ssh: Option<String>,
    /// For a server over SSH, the private key file the person chose, offered alone; none for their SSH's own.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub identity: Option<String>,
    /// For a server over SSH, the CLIs signed in on this computer that this computer has already set up there once
    /// (installed, or found installed): the window installs each of the others there when it opens it, and never one
    /// of these again, so one the person removed on the server stays removed.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub clis: Vec<ProviderId>,
}

/// How remote control stands (`remote.rs`, `docs/remote.md`): the `remote` event sends it whole at every change.
#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Remote {
    pub on: bool,
    /// This computer's device key, for a relay's `OWNER`, and its code. None while remote is off.
    pub key: Option<String>,
    pub code: Option<String>,
    /// How a phone reaches this computer: over Tailscale, or through a relay of the person's own.
    pub relay: Option<RemoteRelay>,
    /// A pairing under way: the QR's modules by row, "1" dark, and the link it holds.
    pub pairing: Option<RemotePairing>,
    pub phones: Vec<RemotePhone>,
    pub status: RemoteStatus,
    pub error: Option<String>,
}

/// The way to this computer, and its address: with Tailscale, this computer's own there while Tailscale runs.
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct RemoteRelay {
    pub kind: RemoteRelayKind,
    pub origin: Option<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum RemoteRelayKind {
    Tailscale,
    Address,
}

#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RemotePairing {
    pub rows: Vec<String>,
    pub link: String,
    /// 16-word pairing phrase of common everyday words (`remote/phrase.rs`), when supported by the connection.
    pub phrase: Option<String>,
    /// In milliseconds since 1970.
    pub expires_at: i64,
}

#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RemotePhone {
    pub id: String,
    pub name: String,
    pub paired_at: i64,
    pub here: bool,
    pub seen_at: Option<i64>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum RemoteStatus {
    Off,
    Connecting,
    Ready,
    Offline,
}

#[cfg(test)]
mod tests {
    use super::{KeepAwake, Settings};
    use serde_json::json;

    #[test]
    fn partial_settings_keep_the_flat_wire_and_defaults() {
        let settings: Settings = serde_json::from_value(json!({
            "browser": {"claude": true, "chosen": "edge"},
            "computer": {"codex": true},
            "queueMessages": true,
            "notifications": {"questions": false}
        }))
        .unwrap();
        let wire = serde_json::to_value(&settings).unwrap();
        assert_eq!(wire["browser"], json!({"claude": true, "codex": false, "antigravity": false, "opencode": false, "grok": false, "chosen": "edge"}));
        assert_eq!(wire["computer"]["codex"], true);
        assert_eq!(wire["computer"]["claude"], false);
        assert_eq!(wire["notifications"], json!({"questions": false, "tasks": true, "automations": true, "sound": true}));
        assert_eq!(wire["queueMessages"], true);
        assert_eq!(wire["sendWithEnter"], true);
        assert_eq!(wire["suggestReplies"], true);
        assert_eq!(serde_json::from_value::<Settings>(wire).unwrap(), settings);
    }

    #[test]
    fn keep_awake_reads_the_old_switch_and_the_new_choice() {
        let read = |value| serde_json::from_value::<Settings>(json!({"keepAwake": value})).unwrap().keep_awake;
        assert_eq!(read(json!(true)), KeepAwake::Always);
        assert_eq!(read(json!(false)), KeepAwake::Off);
        assert_eq!(read(json!("working")), KeepAwake::Working);
        assert_eq!(serde_json::to_value(KeepAwake::Working).unwrap(), json!("working"));
        assert!(serde_json::from_value::<Settings>(json!({"keepAwake": "sometimes"})).is_err());
    }
}
