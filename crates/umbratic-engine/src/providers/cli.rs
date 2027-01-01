//! One table of what differs per coding CLI, plus shared text, version, and time helpers.

use std::path::Path;

use crate::model::{Access, Model, ProviderId, StepAct, DEFAULT};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum NewestUrl {
    Fixed(&'static str),
    AntigravityManifest,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct AcpModes {
    pub read: &'static [&'static str],
    pub auto: &'static [&'static str],
    pub full: &'static [&'static str],
}

impl AcpModes {
    pub(crate) fn for_access(self, access: Access) -> &'static [&'static str] {
        match access {
            Access::Read => self.read,
            Access::Auto => self.auto,
            Access::Full => self.full,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Transport {
    StreamJson,
    CodexExec,
    Acp(AcpModes),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum CompactKind {
    SlashCompact,
    CodexAppServer,
    Summarize,
}

#[derive(Clone, Copy, Debug)]
pub(crate) struct ExtSpec {
    /// The arguments that list the plugins as JSON: with the ones a marketplace offers first, then without.
    pub plugins: &'static [&'static [&'static str]],
    pub install: &'static str,
    pub remove: &'static str,
    /// The CLI has a command that switches a plugin on and off, and one that does it for a connector.
    pub switches_plugins: bool,
    pub switches_connectors: bool,
    /// Claude Code then says how it went in one line of JSON.
    pub plugin_flags: &'static [&'static str],
    /// Grok Build asks whether the plugin is trusted, and nobody is there to answer: pressing Install was the answer.
    pub install_flags: &'static [&'static str],
    pub mcp_add_http_prefix: &'static [&'static str],
    pub mcp_add_http_url_flag: Option<&'static str>,
    pub mcp_add_stdio_prefix: &'static [&'static str],
    /// The arguments that bring the CLI's copy of its marketplaces up to date, which it otherwise does only while
    /// it is open in a terminal.
    pub refresh: Option<&'static [&'static str]>,
    /// Where its maker's own marketplace is, for a CLI that knows it only once it has been opened in a terminal.
    pub marketplace: Option<&'static str>,
    /// Where a plugin's manifest is in the plugin's folder, and where a marketplace's list of its plugins is in the
    /// marketplace's.
    pub manifests: &'static [&'static str],
    pub catalogues: &'static [&'static str],
    /// The skill folders in the person's home.
    pub skills: &'static [&'static str],
    /// The command or workflow folders in the person's home.
    pub commands: &'static [&'static str],
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum SignInSpec {
    None,
    Args(&'static [&'static str]),
    /// Codex's browser sign-in returns to localhost on the computer that ran it, which a server reached over SSH is
    /// not: there it shows a link and a one-time code instead (`--device-auth`), opened on the person's own computer.
    DeviceAuthWhenHeadless(&'static [&'static str]),
}

impl SignInSpec {
    pub(crate) const fn supported(self) -> bool {
        !matches!(self, Self::None)
    }

    pub(crate) fn args(self, headless: bool) -> Option<&'static [&'static str]> {
        match self {
            Self::None => None,
            Self::Args(a) => Some(a),
            Self::DeviceAuthWhenHeadless(a) => Some(if headless { &["login", "--device-auth"] } else { a }),
        }
    }
}

pub(crate) struct Cli {
    pub name: &'static str,
    pub agent: &'static str,
    pub cli: &'static str,
    /// The maker's installer, as one line for the system's shell (Unix).
    pub install_unix: &'static str,
    /// The maker's installer, as one line for the system's shell (Windows).
    pub install_windows: &'static str,
    pub update_verb: &'static str,
    pub reinstall_dir: &'static str,
    pub sign_in: &'static str,
    /// The arguments that start the CLI's sign-in without a terminal, when it has such a command.
    pub sign_in_spec: SignInSpec,
    /// The arguments that sign the CLI out, when it has such a command.
    pub sign_out_args: Option<&'static [&'static str]>,
    /// The maker's page for the account's plan.
    pub plan: Option<&'static str>,
    /// Where the maker says which version is the newest: the same address its installer asks. It answers with JSON
    /// that has a `version`, or with the version alone.
    pub newest: NewestUrl,
    pub transport: Transport,
    pub default_window: u64,
    pub limit_phrases: &'static [&'static str],
    pub tells_limits: bool,
    pub takes_system: bool,
    pub live_steering: bool,
    pub compact: CompactKind,
    pub extensions: ExtSpec,
}

impl Cli {
    pub(crate) const fn install(&self) -> &'static str {
        if cfg!(windows) {
            self.install_windows
        } else {
            self.install_unix
        }
    }

    /// Whether a provider runs turns through the shared ACP client (`providers/acp.rs`).
    pub(crate) const fn uses_acp(&self) -> bool {
        matches!(self.transport, Transport::Acp(_))
    }

    pub(crate) fn newest_url(&self) -> String {
        match self.newest {
            NewestUrl::Fixed(url) => url.to_owned(),
            NewestUrl::AntigravityManifest => {
                let system = match std::env::consts::OS {
                    "macos" => "darwin",
                    other => other,
                };
                let chip = match std::env::consts::ARCH {
                    "x86_64" => "amd64",
                    "aarch64" => "arm64",
                    other => other,
                };
                format!("https://antigravity-cli-auto-updater-974169037036.us-central1.run.app/manifests/{system}_{chip}.json")
            }
        }
    }
}

const CLAUDE: Cli = Cli {
    name: "Claude Code",
    agent: "Claude",
    cli: "claude",
    install_unix: "curl -fsSL https://claude.ai/install.sh | bash",
    install_windows: "irm https://claude.ai/install.ps1 | iex",
    update_verb: "update",
    reinstall_dir: ".local/bin",
    sign_in: "claude auth login",
    sign_in_spec: SignInSpec::Args(&["auth", "login"]),
    sign_out_args: Some(&["auth", "logout"]),
    plan: Some("https://claude.ai/settings/billing"),
    newest: NewestUrl::Fixed("https://downloads.claude.ai/claude-code-releases/latest"),
    transport: Transport::StreamJson,
    default_window: 1_000_000,
    // "Claude AI usage limit reached|1765900800", "5-hour limit reached ∙ resets 3pm", "You've hit your limit · resets 3pm".
    limit_phrases: &["usage limit", "limit reached", "hit your limit", "limit · resets ", "reached your limit", "out of extra usage"],
    tells_limits: true,
    takes_system: true,
    live_steering: true,
    compact: CompactKind::SlashCompact,
    extensions: ExtSpec {
        plugins: &[&["plugin", "list", "--json", "--available"], &["plugin", "list", "--json"]],
        install: "install",
        remove: "uninstall",
        switches_plugins: true,
        switches_connectors: false,
        plugin_flags: &["--json"],
        install_flags: &[],
        mcp_add_http_prefix: &["mcp", "add", "--scope", "user", "--transport", "http"],
        mcp_add_http_url_flag: None,
        mcp_add_stdio_prefix: &["mcp", "add", "--scope", "user"],
        refresh: Some(&["plugin", "marketplace", "update"]),
        marketplace: Some("anthropics/claude-plugins-official"),
        manifests: &[".claude-plugin/plugin.json"],
        catalogues: &[".claude-plugin/marketplace.json"],
        skills: &[".claude/skills"],
        commands: &[".claude/commands"],
    },
};

const CODEX: Cli = Cli {
    name: "Codex",
    agent: "Codex",
    cli: "codex",
    install_unix: "curl -fsSL https://chatgpt.com/codex/install.sh | sh",
    install_windows: "irm https://chatgpt.com/codex/install.ps1 | iex",
    update_verb: "update",
    reinstall_dir: ".local/bin",
    sign_in: "codex login",
    sign_in_spec: SignInSpec::DeviceAuthWhenHeadless(&["login"]),
    sign_out_args: Some(&["logout"]),
    plan: Some("https://chatgpt.com/codex/settings/usage"),
    newest: NewestUrl::Fixed("https://registry.npmjs.org/@openai/codex/latest"),
    transport: Transport::CodexExec,
    default_window: 272_000,
    // `turn.failed` "usage limit reached", "You've hit your usage limit. … try again in 4 days 2 hours".
    limit_phrases: &["usage limit", "usage_limit_reached"],
    tells_limits: true,
    takes_system: false,
    live_steering: false,
    compact: CompactKind::CodexAppServer,
    // Codex has its maker's marketplace built in, and brings that one up to date as it starts a turn.
    extensions: ExtSpec {
        plugins: &[&["plugin", "list", "--available", "--json"], &["plugin", "list", "--json"]],
        install: "add",
        remove: "remove",
        switches_plugins: false,
        switches_connectors: false,
        plugin_flags: &[],
        install_flags: &[],
        mcp_add_http_prefix: &["mcp", "add"],
        mcp_add_http_url_flag: Some("--url"),
        mcp_add_stdio_prefix: &["mcp", "add"],
        refresh: Some(&["plugin", "marketplace", "upgrade"]),
        marketplace: None,
        manifests: &[".codex-plugin/plugin.json"],
        catalogues: &[".agents/plugins/marketplace.json", ".claude-plugin/marketplace.json"],
        skills: &[".agents/skills", ".codex/skills"],
        commands: &[],
    },
};

// Antigravity signs in and out only inside its own terminal interface, and does not say who is signed in.
const ANTIGRAVITY: Cli = Cli {
    name: "Antigravity",
    agent: "Antigravity",
    cli: "agy",
    install_unix: "curl -fsSL https://antigravity.google/cli/install.sh | bash",
    install_windows: "irm https://antigravity.google/cli/install.ps1 | iex",
    update_verb: "update",
    reinstall_dir: ".local/bin",
    sign_in: "agy",
    sign_in_spec: SignInSpec::None,
    sign_out_args: None,
    plan: None,
    newest: NewestUrl::AntigravityManifest,
    transport: Transport::Acp(AcpModes { read: &["default"], auto: &["auto", "default"], full: &["auto", "default"] }),
    default_window: 1_000_000,
    // Gemini's quota errors: "RESOURCE_EXHAUSTED", "Quota exceeded for …".
    limit_phrases: &["resource_exhausted", "quota exceeded", "exceeded your quota", "quota has been exhausted", "usage limit"],
    tells_limits: true,
    takes_system: false,
    live_steering: false,
    compact: CompactKind::Summarize,
    // Antigravity shows what its marketplaces offer only on its own screen: it has no command that lists them.
    extensions: ExtSpec {
        plugins: &[&["plugin", "list", "--json"]],
        install: "install",
        remove: "uninstall",
        switches_plugins: true,
        switches_connectors: true,
        plugin_flags: &[],
        install_flags: &[],
        mcp_add_http_prefix: &["mcp", "add", "-t", "http"],
        mcp_add_http_url_flag: None,
        mcp_add_stdio_prefix: &["mcp", "add", "-t", "stdio"],
        refresh: None,
        marketplace: None,
        manifests: &["plugin.json", ".antigravity-plugin/plugin.json"],
        catalogues: &[],
        skills: &[".gemini/config/skills", ".gemini/antigravity-cli/skills", ".gemini/skills"],
        commands: &[".gemini/workflows", ".gemini/config/workflows", ".gemini/antigravity-cli/workflows"],
    },
};

const GROK: Cli = Cli {
    name: "Grok Build",
    agent: "Grok",
    cli: "grok",
    install_unix: "curl -fsSL https://x.ai/cli/install.sh | bash",
    install_windows: "irm https://x.ai/cli/install.ps1 | iex",
    update_verb: "update",
    reinstall_dir: ".grok/bin",
    sign_in: "grok login",
    sign_in_spec: SignInSpec::Args(&["login"]),
    sign_out_args: Some(&["logout"]),
    plan: Some("https://grok.com/?_s=billing"),
    newest: NewestUrl::Fixed("https://x.ai/cli/stable"),
    transport: Transport::Acp(AcpModes { read: &["plan"], auto: &["auto", "default"], full: &["bypassPermissions", "auto", "default"] }),
    default_window: 500_000,
    // Its "too many requests" is short-term burst throttling, handled as a transient retry rather than an account quota pause.
    limit_phrases: &["individual quota reached", "usage limit", "out of credits", "credit limit", "insufficient credits"],
    tells_limits: true,
    takes_system: true,
    live_steering: false,
    compact: CompactKind::SlashCompact,
    // Grok Build's documentation names these commands and not their arguments: they are taken to be Claude
    // Code's, whose plugins and marketplaces it reads.
    extensions: ExtSpec {
        plugins: &[&["plugin", "list", "--json", "--available"], &["plugin", "list", "--json"]],
        install: "install",
        remove: "uninstall",
        switches_plugins: true,
        switches_connectors: false,
        plugin_flags: &[],
        install_flags: &["--trust"],
        mcp_add_http_prefix: &["mcp", "add", "--transport", "http"],
        mcp_add_http_url_flag: None,
        mcp_add_stdio_prefix: &["mcp", "add"],
        refresh: Some(&["plugin", "marketplace", "update"]),
        marketplace: Some("xai-org/plugin-marketplace"),
        manifests: &[".grok-plugin/plugin.json", ".claude-plugin/plugin.json"],
        catalogues: &[".grok-plugin/marketplace.json", ".claude-plugin/marketplace.json"],
        skills: &[".grok/skills", ".agents/skills"],
        commands: &[".grok/commands"],
    },
};

// OpenCode runs its maker's free hosted models, and those of whichever providers the person connected in it.
// It needs no sign-in to run. Connecting a provider asks for a key or a browser sign-in on a terminal, and
// signing out names the credential, so both stay in its own terminal.
// Windows has no installer script of its maker's: its npm package is the one route there with no download.
const OPENCODE: Cli = Cli {
    name: "OpenCode",
    agent: "OpenCode",
    cli: "opencode",
    install_unix: "curl -fsSL https://opencode.ai/v2/install | bash",
    install_windows: "npm install -g @opencode/cli",
    update_verb: "upgrade",
    reinstall_dir: ".opencode/bin",
    sign_in: "opencode auth login",
    sign_in_spec: SignInSpec::None,
    sign_out_args: None,
    plan: None,
    newest: NewestUrl::Fixed("https://registry.npmjs.org/@opencode/cli/latest"),
    transport: Transport::Acp(AcpModes { read: &["plan"], auto: &["build", "default"], full: &["build", "default"] }),
    default_window: 128_000,
    // What `opencode_error` writes of a provider's limit on OpenCode 2; OpenCode 1's `HTTP 429` counts only with a reset time.
    limit_phrases: &["provider.rate-limit", "provider.quota", "provider.go-limit", "provider.budget-limit", "provider.model-budget-limit"],
    tells_limits: false,
    takes_system: false,
    live_steering: false,
    compact: CompactKind::Summarize,
    // OpenCode's plugins and connectors are in its own configuration files, with no command that lists them as
    // JSON: its page lists none, and changes none.
    extensions: ExtSpec {
        plugins: &[],
        install: "",
        remove: "",
        switches_plugins: false,
        switches_connectors: false,
        plugin_flags: &[],
        install_flags: &[],
        mcp_add_http_prefix: &[],
        mcp_add_http_url_flag: None,
        mcp_add_stdio_prefix: &[],
        refresh: None,
        marketplace: None,
        manifests: &[],
        catalogues: &[],
        skills: &[],
        commands: &[],
    },
};

/// Single source of truth for per-CLI metadata and capabilities.
pub(crate) const fn cli(id: ProviderId) -> &'static Cli {
    match id {
        ProviderId::Claude => &CLAUDE,
        ProviderId::Codex => &CODEX,
        ProviderId::Antigravity => &ANTIGRAVITY,
        ProviderId::Grok => &GROK,
        ProviderId::OpenCode => &OPENCODE,
    }
}

/// What an agent run by this provider is called in a chat.
pub fn agent_name(id: ProviderId) -> String {
    cli(id).agent.to_owned()
}

pub fn sign_in_arguments(id: ProviderId) -> Option<&'static [&'static str]> {
    cli(id).sign_in_spec.args(no_screen())
}

/// A Linux computer with no display to open a browser on, as a server Umbratic was started on over SSH.
fn no_screen() -> bool {
    cfg!(target_os = "linux") && ["DISPLAY", "WAYLAND_DISPLAY"].iter().all(|name| std::env::var_os(name).is_none_or(|value| value.is_empty()))
}

/// Whether a CLI says how much of the account's usage limits is used. OpenCode runs on other makers' providers and
/// tells only of a limit a turn stops at.
pub fn tells_limits(id: ProviderId) -> bool {
    cli(id).tells_limits
}

/// Whether a CLI takes `Turn::system`: Claude Code adds it with `--append-system-prompt`, Grok Build with `--rules`.
pub fn takes_system(id: ProviderId) -> bool {
    cli(id).takes_system
}

/// The command that keeps a CLI working until a condition is met, where it works headless as Umbratic runs the CLI:
/// Claude Code answers `-p "/goal …"` itself, and Grok Build's headless run waits on its goal until it ends. Both take
/// it only first in what they read, which `Turn::system` lets a first turn do. Codex sets a goal only from its own
/// app, Antigravity was not seen to take one headless, and OpenCode has none.
pub fn goal(id: ProviderId) -> Option<&'static str> {
    cli(id).takes_system.then_some("/goal")
}

/// Whether a CLI is brought up to date by running its maker's installer again: on Linux, when it is in the folder that
/// installer puts it in. Anywhere else (npm's, a package manager's) the installer would add a second copy beside it, so
/// that one is left to its own `update`.
pub(crate) fn reinstalls(id: ProviderId, program: &Path, home: &Path) -> bool {
    cfg!(target_os = "linux") && program.parent() == Some(home.join(cli(id).reinstall_dir).as_path())
}

/// Best known context window capacity in tokens for a provider and model: prefers the CLI's own catalog value,
/// falling back to the maker's standard window until a turn reports `contextWindow` directly.
pub fn context_window_for(provider: ProviderId, model: &str, catalog: &[Model]) -> u64 {
    if let Some(found) = crate::model::listed(catalog, model).and_then(|entry| entry.context_window) {
        return found;
    }
    if model.is_empty() || model == DEFAULT {
        if let Some(first) = catalog.first().and_then(|entry| entry.context_window) {
            return first;
        }
    }
    if provider == ProviderId::Claude && model.to_ascii_lowercase().contains("haiku") {
        return 200_000;
    }
    cli(provider).default_window
}

/// True when an agent error or status line says the CLI is no longer authenticated.
pub fn is_auth_error(text: &str) -> bool {
    let lower = strip_ansi(text).to_ascii_lowercase();
    [
        "not authenticated",
        "not logged in",
        "session expired",
        "token expired",
        "authentication expired",
        "authentication required",
        "please log in",
        "run `grok login`",
        "run grok login",
        "invalid_grant",
        "unauthorized",
    ]
    .iter()
    .any(|needle| lower.contains(needle))
}

pub(crate) fn limit_notice(id: ProviderId, reply: &str) -> bool {
    let text = reply.trim();
    if text.contains('\n') {
        return false;
    }
    match id {
        ProviderId::Claude => text.starts_with("You've hit your ") && text.contains("limit · resets "),
        ProviderId::Grok => text.trim_start_matches(['⚠', '️', ' ']).starts_with("Individual quota reached.") && text.contains("Resets in "),
        ProviderId::Antigravity | ProviderId::Codex | ProviderId::OpenCode => false,
    }
}

/// Whether a turn's error says the account is at its usage limit, and, when it says, when the limit resets, in seconds
/// since 1970: `Some(None)` is a limit with no time given. Each CLI says it its own way, and only the phrases known to
/// mean a limit of the account count: a passing hiccup of the service is not one.
pub fn usage_limit(id: ProviderId, error: &str, now: i64) -> Option<Option<i64>> {
    let clean = strip_ansi(error);
    let lower = clean.to_ascii_lowercase();
    if cli(id).limit_phrases.iter().any(|phrase| lower.contains(phrase)) {
        return Some(reset_in(&lower, now).or_else(|| reset_clock(&clean, now)));
    }
    if id == ProviderId::OpenCode && lower.contains("http 429") {
        return reset_in(&lower, now).map(Some);
    }
    None
}

/// Whether a turn's error is a transient HTTP 429 / concurrency burst throttle rather than an exhausted account quota.
pub fn is_burst_rate_limit(id: ProviderId, error: &str) -> bool {
    if usage_limit(id, error, 0).is_some() {
        return false;
    }
    let lower = strip_ansi(error).to_ascii_lowercase();
    ["too many requests", "http 429", "status: 429", " 429 "].iter().any(|needle| lower.contains(needle))
}

// The CLI prints the account's local clock and IANA zone, which can differ from the engine's.
fn reset_clock(message: &str, now: i64) -> Option<i64> {
    let (time, zone) = message.split_once("resets ")?.1.trim().strip_suffix(')')?.split_once(" (")?;
    let zone = zone.parse::<chrono_tz::Tz>().ok()?;
    let time = chrono::NaiveTime::parse_from_str(time, "%I:%M%p")
        .or_else(|_| chrono::NaiveTime::parse_from_str(&time.replace("pm", ":00pm").replace("am", ":00am"), "%I:%M%p"))
        .ok()?;
    let today = chrono::DateTime::from_timestamp(now, 0)?.with_timezone(&zone).date_naive();
    [today, today.succ_opt()?]
        .into_iter()
        .filter_map(|day| day.and_time(time).and_local_timezone(zone).earliest())
        .map(|at| at.timestamp())
        .find(|at| *at > now)
}

/// When a limit error says its limit resets: a time in seconds since 1970 within the next month, such as Claude Code's
/// `|1765900800`; a time written out, such as `2026-12-15T15:40:00Z`; or a wait, such as `try again in 2 hours 5 minutes`.
pub(crate) fn reset_in(lower: &str, now: i64) -> Option<i64> {
    let soon = |at: i64| (now..now + 31 * 86_400).contains(&at);
    let stamp = lower
        .split(|c: char| c.is_whitespace() || matches!(c, '|' | ',' | '(' | ')' | '"' | '\'' | ';'))
        .map(|word| word.trim_end_matches('.'))
        .find_map(|word| {
            let numeric = word.len() == 10 && word.bytes().all(|b| b.is_ascii_digit());
            let at = if numeric { word.parse::<i64>().ok() } else { seconds_of(&word.to_ascii_uppercase()) };
            at.filter(|&at| soon(at))
        });
    if stamp.is_some() {
        return stamp;
    }
    let after = ["try again in ", "retry in ", "resets in ", "reset in ", "again in "].iter().find_map(|cue| lower.split_once(cue).map(|(_, rest)| rest))?;
    let mut wait = 0;
    // Some CLIs join the units ("1h26m26s").
    let spaced = after.chars().fold(String::new(), |mut out, c| {
        if c.is_ascii_digit() && out.ends_with(char::is_alphabetic) {
            out.push(' ');
        }
        out.push(c);
        out
    });
    let mut words = spaced.split(|c: char| c.is_whitespace() || c == ',').filter(|w| !w.is_empty() && *w != "and");
    while let Some(word) = words.next() {
        let (count, unit) = match word.find(|c: char| !c.is_ascii_digit()) {
            Some(0) => break,
            Some(at) => (&word[..at], word[at..].trim_end_matches('.')),
            None => (word, words.next().unwrap_or_default().trim_end_matches('.')),
        };
        let Ok(count) = count.parse::<i64>() else { break };
        let seconds = match unit {
            "d" | "day" | "days" => 86_400,
            "h" | "hr" | "hrs" | "hour" | "hours" => 3_600,
            "m" | "min" | "mins" | "minute" | "minutes" => 60,
            "s" | "sec" | "secs" | "second" | "seconds" => 1,
            _ => break,
        };
        wait = i64::checked_add(wait, count.checked_mul(seconds)?)?;
    }
    now.checked_add(wait).filter(|at| wait > 0 && soon(*at))
}

/// The seconds since 1970 of an ISO-8601 timestamp ("2026-12-07T00:00:00Z", with optional fractional seconds/offset).
pub(crate) fn seconds_of(time: &str) -> Option<i64> {
    let num = |from: usize, to: usize| time.get(from..to)?.parse::<i64>().ok();
    let (year, month, day, hour, minute, second) = (num(0, 4)?, num(5, 7)?, num(8, 10)?, num(11, 13)?, num(14, 16)?, num(17, 19)?);
    let zone = time.get(19..)?.trim_start_matches(|c: char| c == '.' || c.is_ascii_digit());
    let offset = match zone.as_bytes().first() {
        None | Some(b'Z' | b'z') => 0,
        Some(sign @ (b'+' | b'-')) => {
            let ahead = zone.get(1..3)?.parse::<i64>().ok()? * 3600 + zone.get(4..6)?.parse::<i64>().ok()? * 60;
            if *sign == b'-' {
                -ahead
            } else {
                ahead
            }
        }
        _ => return None,
    };
    // The days from 1970 to a date, counted in 400-year eras that begin in March.
    let year = if month <= 2 { year - 1 } else { year };
    let (era, of_era) = (year.div_euclid(400), year.rem_euclid(400));
    let of_year = (153 * (if month > 2 { month - 3 } else { month + 9 }) + 2) / 5 + day - 1;
    let days = era * 146_097 + of_era * 365 + of_era / 4 - of_era / 100 + of_year - 719_468;
    Some(days * 86_400 + hour * 3600 + minute * 60 + second - offset)
}

/// The version in a line a CLI or its maker prints: the first number with dots in it.
pub fn version_in(text: &str) -> Option<String> {
    text.split(|c: char| !(c.is_ascii_digit() || c == '.'))
        .map(|word| word.trim_matches('.'))
        .find(|word| word.contains('.') && word.split('.').all(|part| !part.is_empty()))
        .map(str::to_owned)
}

/// Whether one version is later than another, number by number: 2.1.10 is later than 2.1.9.
pub fn later(version: &str, than: &str) -> bool {
    let numbers = |v: &str| v.split('.').map(|part| part.parse::<u64>().unwrap_or(0)).collect::<Vec<_>>();
    let (mut version, mut than) = (numbers(version), numbers(than));
    let length = version.len().max(than.len());
    version.resize(length, 0);
    than.resize(length, 0);
    version > than
}

/// An effort's name as the CLIs write them: a word, safe inside a command line and a configuration value.
pub(crate) fn plain(effort: &str) -> bool {
    !effort.is_empty() && effort.chars().all(|c| c.is_ascii_alphanumeric())
}

/// What a CLI printed without the colours a terminal would draw it in.
pub fn strip_ansi(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut chars = text.chars().peekable();
    while let Some(ch) = chars.next() {
        if ch == '\u{1b}' && matches!(chars.peek(), Some('[')) {
            chars.next();
            for next in chars.by_ref() {
                if ('@'..='~').contains(&next) {
                    break;
                }
            }
            continue;
        }
        out.push(ch);
    }
    out
}

pub(crate) fn clip(text: &str, length: usize) -> String {
    let line = text.lines().next().unwrap_or_default().trim();
    if line.chars().count() <= length {
        line.to_owned()
    } else {
        format!("{}…", line.chars().take(length).collect::<String>())
    }
}

/// Text as it is shown, cut at `length` characters: unlike `clip`, it keeps all of its lines.
pub(crate) fn cut(text: &str, length: usize) -> String {
    let text = text.trim();
    if text.chars().count() <= length {
        text.to_owned()
    } else {
        format!("{}…", text.chars().take(length).collect::<String>())
    }
}

/// A permission prompt's detail: every line of it, never cut, so the person sees all of what they allow.
pub(crate) fn whole(text: &str) -> String {
    text.trim().to_owned()
}

/// Text of a permission prompt as it is shown: characters that would disguise it (controls, such as a lone carriage
/// return, and the invisible marks that reorder or hide text) are written out instead of obeyed.
pub(crate) fn visible(text: &str) -> String {
    let text = text.replace("\r\n", "\n");
    let mut shown = String::with_capacity(text.len());
    for ch in text.chars() {
        let hides = (ch.is_control() && ch != '\n' && ch != '\t')
            || matches!(ch, '\u{00AD}' | '\u{061C}' | '\u{180E}' | '\u{200B}'..='\u{200F}' | '\u{2028}'..='\u{202E}'
                | '\u{2060}'..='\u{2064}' | '\u{2066}'..='\u{206F}' | '\u{FEFF}' | '\u{E0000}'..='\u{E007F}');
        if hides {
            shown.push_str(&format!("\\u{{{:04X}}}", ch as u32));
        } else {
            shown.push(ch);
        }
    }
    shown
}

/// The end of what a CLI complained about: the last lines say what went wrong.
pub(crate) fn clip_end(text: &str) -> String {
    let text = text.trim();
    if text.is_empty() {
        return "it gave no reason.".to_owned();
    }
    let lines: Vec<&str> = text.lines().filter(|line| !line.trim().is_empty()).collect();
    let tail = lines[lines.len().saturating_sub(6)..].join("\n");
    if tail.chars().count() > 600 {
        tail.chars().rev().take(600).collect::<Vec<_>>().into_iter().rev().collect()
    } else {
        tail
    }
}

/// The tools of Umbratic's with which an agent hands out or collects work: a channel lead's tasks, a DM's subagents.
const HANDING_TOOLS: [&str; 5] = ["start_task", "message_task", "finish_task", "stop_task", "umbratic_spawn_agents"];

/// Whether a tool, by the name a CLI gives it (`start_task`, `mcp__umbratic__start_task`, `umbratic_start_task`,
/// `MCP Tool umbratic/start_task`), is one of `HANDING_TOOLS`.
pub(crate) fn hands_out_work(name: &str) -> bool {
    let name = name.trim().to_ascii_lowercase();
    HANDING_TOOLS.iter().any(|tool| name.strip_suffix(tool).is_some_and(|before| before.is_empty() || before.ends_with(['_', '/', ':', ' ', '.'])))
}

/// What kind of thing a tool does, by the name Claude Code or OpenCode gives it. None for any other.
pub(crate) fn named_act(name: &str) -> Option<StepAct> {
    Some(match name {
        "Bash" | "PowerShell" | "bash" | "shell" => StepAct::Run,
        "Read" | "read" => StepAct::Read,
        "Edit" | "Write" | "MultiEdit" | "NotebookEdit" | "edit" | "write" | "multiedit" | "patch" | "apply_patch" => StepAct::Edit,
        "Grep" | "Glob" | "grep" | "glob" | "list" => StepAct::Search,
        "WebSearch" | "WebFetch" | "websearch" | "webfetch" => StepAct::Web,
        "Task" | "Agent" | "task" | "subagent" => StepAct::Agent,
        _ => return None,
    })
}

/// What kind of thing a tool of a CLI whose tools have no names known here does, by the words its name is made of.
pub(crate) fn act_of(name: &str) -> StepAct {
    let name = name.to_ascii_lowercase();
    let has = |words: &[&str]| words.iter().any(|word| name.contains(word));
    if has(&["web", "fetch", "url", "browse"]) {
        StepAct::Web
    } else if has(&["run_command", "terminal", "shell"]) {
        StepAct::Run
    } else if has(&["edit", "write", "replace", "patch", "create_file", "delete"]) {
        StepAct::Edit
    } else if has(&["read", "view"]) {
        StepAct::Read
    } else if has(&["grep", "search", "find", "glob", "list_dir"]) {
        StepAct::Search
    } else {
        StepAct::Other
    }
}

/// What an agent is doing, said only as the kind of work: thinking, writing, working with its tools, or waiting for
/// what it left in the background. Which tool and on what is in its log.
pub(crate) fn gist(doing: String) -> String {
    match doing.as_str() {
        "Thinking" | "Writing" => doing,
        _ if doing.starts_with("Waiting for") => doing,
        _ => "Working".to_owned(),
    }
}
