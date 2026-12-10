//! The shapes the interface and the engine exchange. `packages/app/src/protocol.ts` holds the same ones.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ProviderId {
    Claude,
    Codex,
    Antigravity,
    Grok,
}

impl ProviderId {
    pub const ALL: [ProviderId; 4] = [ProviderId::Claude, ProviderId::Codex, ProviderId::Antigravity, ProviderId::Grok];

    pub fn as_str(self) -> &'static str {
        match self {
            ProviderId::Claude => "claude",
            ProviderId::Codex => "codex",
            ProviderId::Antigravity => "antigravity",
            ProviderId::Grok => "grok",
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
}

/// The model of `models` a seat's `id` means: the one with that id, or else the one whose id has it as a word. A
/// seat kept from before its CLI listed the model by its whole id still says the short one, which the CLI takes
/// too: "fable" for "claude-fable-5-2[1m]".
pub fn listed<'a>(models: &'a [Model], id: &str) -> Option<&'a Model> {
    let word = |model: &&Model| !id.is_empty() && model.id.split(|letter: char| !letter.is_ascii_alphanumeric()).any(|part| part == id);
    models.iter().find(|model| model.id == id).or_else(|| models.iter().find(word))
}

/// What the engine is doing with a CLI now.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum Busy {
    Installing,
    Updating,
    SigningIn,
    SigningOut,
}

/// The account a CLI is signed in with, in the CLI's own words.
#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Account {
    /// The e-mail it is signed in with, or what the CLI says in place of one: "grok.com", "API key".
    pub name: Option<String>,
    /// The plan the account is on: "Max", "Plus", "SuperGrok".
    pub plan: Option<String>,
}

/// One window of a CLI's usage limit, as the CLI itself reports it.
#[derive(Clone, Debug, PartialEq, Serialize)]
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

#[derive(Clone, Debug, Serialize)]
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
    pub signed_in: bool,
    /// True once this CLI has ever been connected on this computer, so a disconnected CLI stays easy to spot and reconnect.
    pub was_connected: bool,
    pub models: Vec<Model>,
    pub install: String,
    pub sign_in: String,
    pub can_sign_in: bool,
    /// True when "providers.signOut" can sign it out; false for a CLI that signs out only inside its own interface.
    pub can_sign_out: bool,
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
    /// Whether the CLI reports its limits to other programs at all.
    pub tells_limits: bool,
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
}

/// How fast an automatic team works: the reasoning effort of every seat.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Speed {
    Fast,
    #[default]
    Balanced,
    Thorough,
}

/// A team Umbratic seats itself. A role is on the CLI the person chose for it here while that one is signed in, and
/// else on the one `auto.rs` finds best for it; the model is `auto.rs`'s choice either way.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Auto {
    pub lead: Option<ProviderId>,
    pub workers: Option<ProviderId>,
    pub reviewer: Option<ProviderId>,
    pub speed: Speed,
}

/// How a workstream runs: automatic team, custom team, or direct single-CLI chat ("you are the Lead").
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum TeamMode {
    Auto,
    Custom,
    Direct,
}

/// A team as the person chose it and as it is stored. While it is `auto`, `auto.rs` seats it and the seats here
/// are the ones it goes back to when the person chooses them again (once `customized` is true).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct TeamChoice {
    pub lead: Seat,
    pub workers: Vec<Seat>,
    pub reviewer: Option<Seat>,
    pub access: Access,
    #[serde(default)]
    pub auto: Option<Auto>,
    /// Explicit team mode (`auto`, `custom`, `direct`); legacy rows without it derive from `auto`.
    #[serde(default)]
    pub mode: Option<TeamMode>,
    /// True once this workstream has been switched to or edited in Custom mode, so returning to Custom restores
    /// these seats instead of starting fresh with a single worker.
    #[serde(default)]
    pub customized: bool,
}

impl TeamChoice {
    pub fn resolved_mode(&self) -> TeamMode {
        self.mode.unwrap_or(if self.auto.is_some() { TeamMode::Auto } else { TeamMode::Custom })
    }
}

#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct Agent {
    pub handle: String,
    pub role: Role,
    pub name: String,
    pub provider: ProviderId,
    pub model: String,
    pub effort: String,
}

/// Previously customized seats carried on an automatic team so switching back to Custom previews them at once.
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct SavedSeats {
    pub lead: Seat,
    pub workers: Vec<Seat>,
    pub reviewer: Option<Seat>,
}

#[derive(Clone, Debug, Serialize)]
pub struct Team {
    pub agents: Vec<Agent>,
    pub access: Access,
    pub auto: Option<Auto>,
    pub mode: TeamMode,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub saved: Option<SavedSeats>,
}

#[derive(Clone, Debug, Serialize)]
pub struct Folder {
    pub id: String,
    pub name: String,
    pub path: String,
}

/// Live context window usage of a workstream's lead CLI session, kept in memory by the engine.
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

/// Why a workstream waits on the person, read from the lead's latest reply to them (`team::waiting`).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Waiting {
    /// The reply ends with a `QUESTION:` line.
    Question,
    /// The run ended with an error: the lead's turn failed.
    Stopped,
}

/// End-of-task landing card status when changes remain isolated on a workstream branch.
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

/// User-triggered or automatic landing actions for a workstream's branch changes.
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

/// How changes on a workstream's isolated branch are handled at the end of a run.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum LandingMode {
    #[default]
    Ask,
    ApplyLocal,
    ApplyAndPush,
}

/// End-of-task landing summary and current integration status for a workstream.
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

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Workstream {
    pub id: String,
    pub folder_id: String,
    pub name: String,
    pub team: Team,
    /// Queued team change while a run is active, shown in the picker and applied when the current turn ends.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pending_team: Option<Team>,
    pub working: bool,
    pub unread: u32,
    /// What the person has to answer before the team goes on. The person writing back clears it.
    pub waiting: Option<Waiting>,
    /// When the lead last replied to the person, in milliseconds since 1970.
    pub replied_at: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub context: Option<ContextUsage>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub landing: Option<Landing>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Theme {
    #[default]
    System,
    Light,
    Dark,
}

/// Browser access through Playwright MCP: a global switch plus per-CLI switches.
/// Defaults to off globally while keeping every CLI opted in so enabling the global switch activates all CLIs
/// immediately without losing per-CLI choices when toggled off.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct BrowserSettings {
    pub enabled: bool,
    pub claude: bool,
    pub codex: bool,
    pub antigravity: bool,
    pub grok: bool,
}

impl Default for BrowserSettings {
    fn default() -> Self {
        Self { enabled: false, claude: true, codex: true, antigravity: true, grok: true }
    }
}

impl BrowserSettings {
    pub fn provider_enabled(&self, id: ProviderId) -> bool {
        match id {
            ProviderId::Claude => self.claude,
            ProviderId::Codex => self.codex,
            ProviderId::Antigravity => self.antigravity,
            ProviderId::Grok => self.grok,
        }
    }

    pub fn active_for(&self, id: ProviderId) -> bool {
        self.enabled && self.provider_enabled(id)
    }
}

/// When the reviewer checks work: once at completion on the unified diff, after each worker task, or off.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum ReviewCadence {
    #[default]
    Completion,
    PerWorker,
    Off,
}

/// What the person set in Settings. A field that was never stored has its value from `default`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Settings {
    pub theme: Theme,
    pub send_with_enter: bool,
    pub review_rounds: usize,
    /// The most workers an automatic team has. A team of the person's own has the ones they chose, up to
    /// `MOST_WORKERS`.
    pub max_workers: usize,
    pub access: Access,
    pub check_updates: bool,
    pub shortcuts: BTreeMap<String, Option<String>>,
    /// The person's display name for chat messages and their face at the foot of the rail. Blank shows "You".
    pub user_name: String,
    /// Saved horizontal width of the composer prompt box in logical pixels; None uses the default width.
    pub composer_width: Option<u32>,
    /// Saved horizontal width of the right-hand team panel in logical pixels; None uses the default width.
    pub panel_width: Option<u32>,
    /// Saved width of the workstreams beside the folders in logical pixels; None uses the default width.
    pub sidebar_width: Option<u32>,
    /// The lead's context ring in the chat's corner.
    pub show_context: bool,
    /// Prevent idle system sleep while Umbratic is open.
    pub keep_awake: bool,
    /// Browser access through Playwright MCP, globally and per CLI.
    pub browser: BrowserSettings,
    /// Isolate workstreams and parallel workers in per-seat git worktrees.
    pub worktrees: bool,
    /// Relative paths or patterns of small local ignored files (such as `.env`) copied into fresh worktrees.
    pub copy_ignored: Vec<String>,
    /// When the reviewer runs: once at completion, after each worker task, or off.
    pub review_cadence: ReviewCadence,
    /// How isolated workstream changes are landed when a run finishes.
    pub landing_mode: LandingMode,
    /// Unlocks custom teams, access controls, context ring, and workspace settings.
    pub expert: bool,
    /// Starts a fresh background CLI session when starting an unrelated task in Team mode.
    pub auto_new_topic: bool,
    /// Also auto-resets background CLI sessions on unrelated tasks in Direct mode.
    pub auto_new_topic_direct: bool,
    /// On Direct, the first message after switching models carries a summary of the chat so far.
    pub bring_chat_on_switch: bool,
    /// What is written while the team works waits for the run's answer, instead of steering it.
    pub queue_messages: bool,
    /// The effort last chosen for a model on Direct, by `provider/model`: what the message box offers that model at.
    pub efforts: BTreeMap<String, String>,
}

impl Settings {
    pub const MOST_REVIEW_ROUNDS: usize = 5;
    pub const MOST_WORKERS: usize = 8;
    const MOST_SHORTCUTS: usize = 64;
    const MOST_EFFORTS: usize = 256;
    const LONGEST_MODEL: usize = 160;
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
        if !(1..=Self::MOST_REVIEW_ROUNDS).contains(&self.review_rounds) {
            return Err(format!("The reviewer can send work back between 1 and {} times.", Self::MOST_REVIEW_ROUNDS));
        }
        if !(1..=Self::MOST_WORKERS).contains(&self.max_workers) {
            return Err(format!("A team can have between 1 and {} workers.", Self::MOST_WORKERS));
        }
        if self.user_name.chars().count() > Self::LONGEST_NAME {
            return Err(format!("Your name can be at most {} characters.", Self::LONGEST_NAME));
        }
        if let Some(width) = self.composer_width {
            if !(Self::MIN_COMPOSER_WIDTH..=Self::MAX_COMPOSER_WIDTH).contains(&width) {
                return Err(format!("Message box width must be between {} and {} pixels.", Self::MIN_COMPOSER_WIDTH, Self::MAX_COMPOSER_WIDTH));
            }
        }
        if let Some(width) = self.panel_width {
            if !(Self::MIN_PANEL_WIDTH..=Self::MAX_PANEL_WIDTH).contains(&width) {
                return Err(format!("Team panel width must be between {} and {} pixels.", Self::MIN_PANEL_WIDTH, Self::MAX_PANEL_WIDTH));
            }
        }
        if let Some(width) = self.sidebar_width {
            if !(Self::MIN_SIDEBAR_WIDTH..=Self::MAX_SIDEBAR_WIDTH).contains(&width) {
                return Err(format!("The workstreams can be between {} and {} pixels wide.", Self::MIN_SIDEBAR_WIDTH, Self::MAX_SIDEBAR_WIDTH));
            }
        }
        let fits = |text: &str| !text.is_empty() && text.len() <= Self::LONGEST_CHORD;
        if self.shortcuts.len() > Self::MOST_SHORTCUTS || !self.shortcuts.iter().all(|(id, chord)| fits(id) && chord.as_deref().is_none_or(fits)) {
            return Err("Those shortcuts cannot be kept.".to_owned());
        }
        let named = |text: &str, longest: usize| !text.is_empty() && text.len() <= longest;
        if self.efforts.len() > Self::MOST_EFFORTS || !self.efforts.iter().all(|(model, effort)| named(model, Self::LONGEST_MODEL) && named(effort, Self::LONGEST_CHORD)) {
            return Err("Those efforts cannot be kept.".to_owned());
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
        Ok(())
    }
}

impl Default for Settings {
    fn default() -> Self {
        Settings {
            theme: Theme::System,
            send_with_enter: true,
            review_rounds: 2,
            max_workers: 3,
            access: Access::Auto,
            check_updates: true,
            shortcuts: BTreeMap::new(),
            user_name: String::new(),
            composer_width: None,
            panel_width: None,
            sidebar_width: None,
            show_context: false,
            keep_awake: false,
            browser: BrowserSettings::default(),
            worktrees: true,
            copy_ignored: vec![".env".to_owned(), ".env.local".to_owned(), ".env.development".to_owned()],
            review_cadence: ReviewCadence::Completion,
            landing_mode: LandingMode::default(),
            expert: false,
            auto_new_topic: true,
            auto_new_topic_direct: false,
            bring_chat_on_switch: false,
            queue_messages: false,
            efforts: BTreeMap::new(),
        }
    }
}

#[derive(Clone, Debug, Serialize)]
pub struct Snapshot {
    pub providers: Vec<Provider>,
    pub folders: Vec<Folder>,
    pub workstreams: Vec<Workstream>,
    pub current: Option<String>,
    pub settings: Settings,
    pub drafts: BTreeMap<String, String>,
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
}

impl From<&Agent> for Author {
    fn from(agent: &Agent) -> Self {
        Author { name: agent.name.clone(), role: agent.role, provider: agent.provider, model: agent.model.clone() }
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
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Message {
    pub id: String,
    pub workstream_id: String,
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
    pub at: i64,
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

/// One thing an agent did in a turn, as its CLI said it: the detail behind its thread.
#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Step {
    pub id: i64,
    pub workstream_id: String,
    pub run_id: String,
    pub handle: String,
    /// The `seq` of the workstream's newest message when the turn this happened in began: the step comes after that
    /// message.
    pub after: i64,
    pub kind: StepKind,
    /// The words written, a few words on the tool ("Reading app.ts"), or what was printed.
    pub body: String,
    /// The whole of what a tool was given, when the few words leave some out: the command, the path, the search.
    pub detail: Option<String>,
    pub at: i64,
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Activity {
    pub workstream_id: String,
    pub handle: String,
    pub working: bool,
    pub note: String,
    /// Who is at work, for an agent with no seat on the team: a subagent, which no message names until it reports.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub author: Option<Author>,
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
}

/// The person, as a message's `from` or `to`.
pub const USER: &str = "user";
pub const LEAD: &str = "lead";
pub const REVIEWER: &str = "reviewer";

/// The agents of a team with their handles: the lead, `worker-1`…, then `reviewer`.
pub fn agents(team: &TeamChoice, name: impl Fn(ProviderId) -> String) -> Vec<Agent> {
    let seat = |handle: String, role, seat: &Seat| Agent {
        handle,
        role,
        name: name(seat.provider),
        provider: seat.provider,
        model: seat.model.clone(),
        effort: seat.effort.clone(),
    };
    let mut all = vec![seat(LEAD.into(), Role::Lead, &team.lead)];
    if team.resolved_mode() != TeamMode::Direct {
        all.extend(team.workers.iter().enumerate().map(|(index, worker)| seat(format!("worker-{}", index + 1), Role::Worker, worker)));
        all.extend(team.reviewer.iter().map(|reviewer| seat(REVIEWER.into(), Role::Reviewer, reviewer)));
    }
    all
}
