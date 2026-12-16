//! The CLIs: finding them on this computer, installing and updating them, and running one headless turn of each.
//!
//! Each CLI keeps its own harness: its tools, its sandbox, its saved sessions. A turn here is one run of
//! `claude -p`, `codex exec`, `agy -p`, `grok -p` or `opencode run` that continues the agent's session, so the CLI's prompt cache is
//! reused.
//! Installing is the maker's own installer and updating the CLI's own `update`: Umbratic downloads nothing itself.

use std::collections::{HashMap, HashSet, VecDeque};
use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Mutex, RwLock};
use std::time::Duration;

use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::process::Command;
use tokio::sync::{mpsc, oneshot};

use crate::model::{Access, Account, Browser, Limit, MessageImage, Model, Provider, ProviderId, StepAct, StepKind, DEFAULT};

pub mod extensions;

struct Facts {
    name: &'static str,
    agent: &'static str,
    cli: &'static str,
    /// The maker's installer, as one line for the system's shell.
    install: &'static str,
    sign_in: &'static str,
    /// The arguments that start the CLI's sign-in without a terminal, when it has such a command.
    sign_in_arguments: Option<&'static [&'static str]>,
    /// The arguments that sign the CLI out, when it has such a command.
    sign_out_arguments: Option<&'static [&'static str]>,
    /// The maker's page for the account's plan.
    plan: Option<&'static str>,
    /// Where the maker says which version is the newest: the same address its installer asks. It answers with JSON
    /// that has a `version`, or with the version alone.
    newest: String,
}

fn facts(id: ProviderId) -> Facts {
    let windows = cfg!(windows);
    match id {
        ProviderId::Claude => Facts {
            name: "Claude Code",
            agent: "Claude",
            cli: "claude",
            install: if windows { "irm https://claude.ai/install.ps1 | iex" } else { "curl -fsSL https://claude.ai/install.sh | bash" },
            sign_in: "claude auth login",
            sign_in_arguments: Some(&["auth", "login"]),
            sign_out_arguments: Some(&["auth", "logout"]),
            plan: Some("https://claude.ai/settings/billing"),
            newest: "https://downloads.claude.ai/claude-code-releases/latest".to_owned(),
        },
        ProviderId::Codex => Facts {
            name: "Codex",
            agent: "Codex",
            cli: "codex",
            install: if windows { "irm https://chatgpt.com/codex/install.ps1 | iex" } else { "curl -fsSL https://chatgpt.com/codex/install.sh | sh" },
            sign_in: "codex login",
            sign_in_arguments: Some(&["login"]),
            sign_out_arguments: Some(&["logout"]),
            plan: Some("https://chatgpt.com/codex/settings/usage"),
            newest: "https://registry.npmjs.org/@openai/codex/latest".to_owned(),
        },
        // Antigravity signs in and out only inside its own terminal interface, and does not say who is signed in.
        ProviderId::Antigravity => Facts {
            name: "Antigravity",
            agent: "Antigravity",
            cli: "agy",
            install: if windows {
                "irm https://antigravity.google/cli/install.ps1 | iex"
            } else {
                "curl -fsSL https://antigravity.google/cli/install.sh | bash"
            },
            sign_in: "agy",
            sign_in_arguments: None,
            sign_out_arguments: None,
            plan: None,
            newest: {
                let system = match std::env::consts::OS {
                    "macos" => "darwin",
                    system => system,
                };
                let chip = match std::env::consts::ARCH {
                    "x86_64" => "amd64",
                    "aarch64" => "arm64",
                    chip => chip,
                };
                format!("https://antigravity-cli-auto-updater-974169037036.us-central1.run.app/manifests/{system}_{chip}.json")
            },
        },
        ProviderId::Grok => Facts {
            name: "Grok Build",
            agent: "Grok",
            cli: "grok",
            install: if windows { "irm https://x.ai/cli/install.ps1 | iex" } else { "curl -fsSL https://x.ai/cli/install.sh | bash" },
            sign_in: "grok login",
            sign_in_arguments: Some(&["login"]),
            sign_out_arguments: Some(&["logout"]),
            plan: Some("https://grok.com/?_s=billing"),
            newest: "https://x.ai/cli/stable".to_owned(),
        },
        // OpenCode runs its maker's free hosted models, and those of whichever providers the person connected in it.
        // It needs no sign-in to run. Connecting a provider asks for a key or a browser sign-in on a terminal, and
        // signing out names the credential, so both stay in its own terminal.
        // Windows has no installer script of its maker's: its npm package is the one route there with no download.
        ProviderId::OpenCode => Facts {
            name: "OpenCode",
            agent: "OpenCode",
            cli: "opencode",
            install: if windows { "npm install -g @opencode/cli" } else { "curl -fsSL https://opencode.ai/v2/install | bash" },
            sign_in: "opencode auth login",
            sign_in_arguments: None,
            sign_out_arguments: None,
            plan: None,
            newest: "https://registry.npmjs.org/@opencode/cli/latest".to_owned(),
        },
    }
}

/// What an agent run by this provider is called in a chat.
pub fn agent_name(id: ProviderId) -> String {
    facts(id).agent.to_owned()
}

pub fn sign_in_arguments(id: ProviderId) -> Option<&'static [&'static str]> {
    facts(id).sign_in_arguments
}

/// Where commands are looked for. An app started from the Dock gets a bare PATH, so the person's shell is asked
/// for theirs, and the places the CLIs install into are added.
pub struct Paths {
    ask_shell: bool,
    places: RwLock<Places>,
    /// Cached `command -> resolved path` lookups, cleared whenever `look_again` refreshes PATH.
    resolved: RwLock<std::collections::HashMap<String, Option<PathBuf>>>,
}

struct Places {
    directories: Vec<PathBuf>,
    joined: OsString,
}

pub fn home() -> PathBuf {
    std::env::var_os(if cfg!(windows) { "USERPROFILE" } else { "HOME" }).map(PathBuf::from).unwrap_or_else(|| PathBuf::from("/"))
}

/// Output from running `git` through `Paths`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct GitOutput {
    pub success: bool,
    pub code: Option<i32>,
    pub stdout: String,
    pub stderr: String,
}

impl Paths {
    pub async fn resolve(ask_shell: bool) -> Paths {
        Paths {
            ask_shell,
            places: RwLock::new(Self::places(ask_shell).await),
            resolved: RwLock::new(std::collections::HashMap::new()),
        }
    }

    /// Asks again where commands are: an installer may have added a place to the person's PATH.
    pub async fn look_again(&self) {
        let places = Self::places(self.ask_shell).await;
        *self.places.write().unwrap_or_else(|poisoned| poisoned.into_inner()) = places;
        self.resolved.write().unwrap_or_else(|poisoned| poisoned.into_inner()).clear();
    }

    async fn places(ask_shell: bool) -> Places {
        let mut directories: Vec<PathBuf> = std::env::split_paths(&std::env::var_os("PATH").unwrap_or_default()).collect();
        if ask_shell {
            directories.extend(shell_path().await);
        }
        let home = home();
        directories
            .extend([".local/bin", ".claude/local", ".grok/bin", ".opencode/bin", ".npm-global/bin", ".bun/bin", ".volta/bin", ".cargo/bin"].map(|place| home.join(place)));
        if cfg!(unix) {
            directories.extend(["/opt/homebrew/bin", "/usr/local/bin"].map(PathBuf::from));
        }
        if cfg!(windows) {
            if let Some(local) = std::env::var_os("LOCALAPPDATA").map(PathBuf::from) {
                directories.extend(["Programs\\OpenAI\\Codex\\bin", "agy\\bin", "Microsoft\\WindowsApps"].map(|place| local.join(place)));
            }
            if let Some(roaming) = std::env::var_os("APPDATA").map(PathBuf::from) {
                directories.push(roaming.join("npm"));
            }
        }
        let mut seen = HashSet::new();
        directories.retain(|directory| !directory.as_os_str().is_empty() && seen.insert(directory.clone()));
        let joined = std::env::join_paths(&directories).unwrap_or_default();
        Places { directories, joined }
    }

    pub fn find(&self, command: &str) -> Option<PathBuf> {
        if let Some(Some(path)) = self.resolved.read().unwrap_or_else(|poisoned| poisoned.into_inner()).get(command) {
            if path.is_file() {
                return Some(path.clone());
            }
        }
        let names: Vec<String> = if cfg!(windows) { vec![format!("{command}.exe"), format!("{command}.cmd")] } else { vec![command.to_owned()] };
        let found = {
            let places = self.places.read().unwrap_or_else(|poisoned| poisoned.into_inner());
            places.directories.iter().flat_map(|directory| names.iter().map(move |name| directory.join(name))).find(|file| file.is_file())
        };
        if found.is_some() {
            self.resolved.write().unwrap_or_else(|poisoned| poisoned.into_inner()).insert(command.to_owned(), found.clone());
        }
        found
    }

    fn command(&self, program: &Path) -> Command {
        let mut command = Command::new(program);
        let places = self.places.read().unwrap_or_else(|poisoned| poisoned.into_inner());
        command.env("PATH", &places.joined).stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped()).kill_on_drop(true);
        // OpenCode updates itself as it starts unless told not to: its version changes only when the person updates it.
        if program.file_stem().is_some_and(|stem| stem == "opencode") {
            command.env("OPENCODE_DISABLE_AUTOUPDATE", "1");
        }
        // Prevent console windows from flashing when the Windows desktop app spawns CLIs or helpers.
        #[cfg(windows)]
        command.creation_flags(0x0800_0000);
        command
    }

    /// Runs a short command to its end: whether it succeeded, and what it printed.
    async fn output(&self, program: &Path, arguments: &[&str], limit: Duration) -> Option<(bool, String)> {
        let run = self.command(program).args(arguments).env("NO_COLOR", "1").stderr(Stdio::null()).output();
        let output = tokio::time::timeout(limit, run).await.ok()?.ok()?;
        Some((output.status.success(), String::from_utf8_lossy(&output.stdout).into_owned()))
    }

    /// A long-running command with piped stdin and output, such as a CLI's sign-in.
    pub fn spawn(&self, program: &Path, arguments: &[&str]) -> std::io::Result<tokio::process::Child> {
        self.command(program).args(arguments).stdin(Stdio::piped()).spawn()
    }

    /// Runs `git` inside `dir` non-interactively with a 60-second timeout.
    pub async fn git(&self, dir: &Path, args: &[&str]) -> Result<GitOutput, String> {
        self.git_with_timeout(dir, args, Duration::from_secs(60)).await
    }

    /// Runs `git` inside `dir` non-interactively with the given timeout using the resolved PATH.
    pub async fn git_with_timeout(&self, dir: &Path, args: &[&str], limit: Duration) -> Result<GitOutput, String> {
        let program = self.find("git").ok_or_else(|| "Git is not installed on this computer.".to_owned())?;
        let mut command = self.command(&program);
        command
            .args(args)
            .current_dir(dir)
            .env("GIT_TERMINAL_PROMPT", "0")
            .env("GIT_ASKPASS", "")
            .env("GCM_INTERACTIVE", "never")
            .env("LC_ALL", "C");
        let output = tokio::time::timeout(limit, command.output())
            .await
            .map_err(|_| "Git took too long to finish.".to_owned())?
            .map_err(|error| format!("Git could not run: {error}."))?;
        Ok(GitOutput {
            success: output.status.success(),
            code: output.status.code(),
            stdout: String::from_utf8_lossy(&output.stdout).into_owned(),
            stderr: String::from_utf8_lossy(&output.stderr).into_owned(),
        })
    }
}

impl Paths {
    /// Runs GitHub's `gh` inside `dir`, found where the other CLIs are, without ever asking anything. None when it is
    /// not installed, could not run or took longer than `limit`.
    pub async fn gh(&self, dir: &Path, args: &[&str], limit: Duration) -> Option<GitOutput> {
        let program = self.find("gh")?;
        let mut command = self.command(&program);
        command
            .args(args)
            .current_dir(dir)
            .env("GH_PROMPT_DISABLED", "1")
            .env("GH_NO_UPDATE_NOTIFIER", "1")
            .env("GH_SPINNER_DISABLED", "1")
            .env("NO_COLOR", "1")
            .env("GIT_TERMINAL_PROMPT", "0");
        let output = tokio::time::timeout(limit, command.output()).await.ok()?.ok()?;
        Some(GitOutput {
            success: output.status.success(),
            code: output.status.code(),
            stdout: String::from_utf8_lossy(&output.stdout).into_owned(),
            stderr: String::from_utf8_lossy(&output.stderr).into_owned(),
        })
    }

    /// Looks for commands only in `directories`, for tests that put stand-ins there.
    #[cfg(test)]
    pub(crate) fn within(directories: Vec<PathBuf>) -> Paths {
        let joined = std::env::join_paths(&directories).unwrap_or_default();
        Paths { ask_shell: false, places: RwLock::new(Places { directories, joined }), resolved: RwLock::new(std::collections::HashMap::new()) }
    }
}

#[cfg(unix)]
async fn shell_path() -> Vec<PathBuf> {
    let shell = std::env::var("SHELL").unwrap_or_else(|_| "/bin/sh".to_owned());
    let mut command = Command::new(shell);
    command.args(["-ilc", "printf '\\n__PATH__%s__PATH__\\n' \"$PATH\""]).stdin(Stdio::null()).stderr(Stdio::null()).kill_on_drop(true);
    let Ok(Ok(output)) = tokio::time::timeout(Duration::from_secs(5), command.output()).await else { return Vec::new() };
    let text = String::from_utf8_lossy(&output.stdout);
    let path = text.split("__PATH__").nth(1).unwrap_or_default();
    std::env::split_paths(path).collect()
}

#[cfg(windows)]
async fn reg_path(key: &str) -> String {
    let mut command = Command::new("reg");
    command
        .args(["query", key, "/v", "Path"])
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .kill_on_drop(true)
        .creation_flags(0x0800_0000);
    let Ok(Ok(output)) = tokio::time::timeout(Duration::from_secs(3), command.output()).await else { return String::new() };
    let text = String::from_utf8_lossy(&output.stdout);
    // `reg query` prints `    Path    REG_EXPAND_SZ    <value>`.
    for line in text.lines() {
        let trimmed = line.trim_start();
        if let Some(rest) = trimmed.strip_prefix("Path").or_else(|| trimmed.strip_prefix("PATH")).or_else(|| trimmed.strip_prefix("path")) {
            let rest = rest.trim_start();
            if let Some((_, value)) = rest.split_once(char::is_whitespace) {
                return value.trim().to_owned();
            }
        }
    }
    String::new()
}

#[cfg(windows)]
async fn shell_path() -> Vec<PathBuf> {
    // Re-read User and Machine PATH from the registry in parallel instead of launching PowerShell.
    let (user, machine) = tokio::join!(
        reg_path(r"HKCU\Environment"),
        reg_path(r"HKLM\SYSTEM\CurrentControlSet\Control\Session Manager\Environment"),
    );
    let combined = if user.is_empty() {
        machine
    } else if machine.is_empty() {
        user
    } else {
        format!("{user};{machine}")
    };
    std::env::split_paths(&combined).collect()
}

#[cfg(not(any(unix, windows)))]
async fn shell_path() -> Vec<PathBuf> {
    Vec::new()
}

const QUICK: Duration = Duration::from_secs(15);

/// Looks for one CLI: whether it is installed, signed in, and what it can run.
pub async fn detect(id: ProviderId, paths: &Paths) -> Provider {
    let facts = facts(id);
    let mut provider = Provider {
        id,
        name: facts.name.to_owned(),
        agent: facts.agent.to_owned(),
        cli: facts.cli.to_owned(),
        installed: false,
        version: None,
        newer: None,
        signed_in: false,
        free_only: false,
        was_connected: false,
        models: Vec::new(),
        install: facts.install.to_owned(),
        sign_in: facts.sign_in.to_owned(),
        can_sign_in: facts.sign_in_arguments.is_some(),
        can_sign_out: facts.sign_out_arguments.is_some(),
        account: None,
        plan_link: facts.plan.map(str::to_owned),
        busy: None,
        link: None,
        needs_code: false,
        sign_in_code: None,
        error: None,
        limits: Vec::new(),
        tells_limits: tells_limits(id),
        goal: goal(id).map(str::to_owned),
        limited_until: None,
    };
    let Some(program) = paths.find(facts.cli) else { return provider };
    provider.installed = true;
    // Run version, model catalog, and auth-status probes concurrently so startup waits for one CLI round-trip, not two.
    let (version, listed, authed) = tokio::join!(
        paths.output(&program, &["--version"], QUICK),
        async {
            if id == ProviderId::OpenCode {
                // A listing that fails says nothing of what there is to run, so it is asked for once more.
                let listed = match opencode_models(paths, &program).await {
                    None => opencode_models(paths, &program).await,
                    listed => listed,
                };
                listed.map(|(models, own)| (models, !own))
            } else {
                models(id, paths, &program).await.map(|models| (models, false))
            }
        },
        async {
            if matches!(id, ProviderId::Antigravity | ProviderId::Grok | ProviderId::OpenCode) {
                None
            } else {
                Some(signed_in_program(id, paths, &program).await)
            }
        }
    );
    // "2.1.337 (Claude Code)", "codex-cli 0.174.0": the number is the version.
    let said = version.and_then(|(_, text)| text.lines().next().map(|line| line.trim().to_owned())).filter(|line| !line.is_empty());
    provider.version = said.map(|line| version_in(&line).unwrap_or(line));
    // Antigravity and Grok Build have no command that says whether they are signed in. Antigravity lists its models
    // only when it is, and Grok Build says so above its list. OpenCode needs no sign-in: installed, it is ready, and
    // until it lists a provider of the person's it is offered one.
    let open = id == ProviderId::OpenCode;
    provider.signed_in = authed.unwrap_or_else(|| open || listed.is_some());
    let (models, free_only) = listed.unwrap_or((Vec::new(), open));
    provider.models = models;
    provider.free_only = free_only;
    crate::local::list_in(&mut provider);
    provider
}

/// The version in a line a CLI or its maker prints: the first number with dots in it.
pub fn version_in(text: &str) -> Option<String> {
    text.split(|letter: char| !(letter.is_ascii_digit() || letter == '.'))
        .map(|word| word.trim_matches('.'))
        .find(|word| word.contains('.') && word.split('.').all(|part| !part.is_empty()))
        .map(str::to_owned)
}

/// Whether one version is later than another, number by number: 2.1.10 is later than 2.1.9.
pub fn later(version: &str, than: &str) -> bool {
    let numbers = |version: &str| version.split('.').map(|part| part.parse::<u64>().unwrap_or(0)).collect::<Vec<_>>();
    let (mut version, mut than) = (numbers(version), numbers(than));
    let length = version.len().max(than.len());
    version.resize(length, 0);
    than.resize(length, 0);
    version > than
}

/// Asks the CLI's maker which version is the newest. None when it cannot be asked or the answer is not a version.
pub async fn newest(id: ProviderId, paths: &Paths) -> Option<String> {
    let curl = paths.find("curl")?;
    let (succeeded, text) = paths.output(&curl, &["-fsSL", "--max-time", "20", &facts(id).newest], Duration::from_secs(25)).await?;
    let text = text.trim();
    let said = match serde_json::from_str::<Value>(text) {
        Ok(Value::Object(manifest)) => manifest.get("version")?.as_str()?.to_owned(),
        // Anything longer is a page that says something went wrong.
        _ if text.len() <= 32 => text.to_owned(),
        _ => return None,
    };
    version_in(&said).filter(|version| succeeded && said.starts_with(version.as_str()))
}

/// How long an installer or an update may take.
const SLOW: Duration = Duration::from_secs(900);

/// Runs a command that changes what is installed to its end, in its own process group, so stopping it takes
/// everything it started with it. When it fails, the end of what it printed is why.
async fn tend(mut command: Command) -> Result<(), String> {
    #[cfg(unix)]
    command.process_group(0);
    let child = command.spawn().map_err(|error| format!("it could not be started: {error}."))?;
    let running = Running::of(&child);
    let output = match tokio::time::timeout(SLOW, child.wait_with_output()).await {
        Ok(output) => output.map_err(|error| format!("it stopped unexpectedly: {error}."))?,
        Err(_) => return Err("it took too long.".to_owned()),
    };
    running.ended();
    if output.status.success() {
        return Ok(());
    }
    Err(clip_end(&format!("{}\n{}", String::from_utf8_lossy(&output.stdout), String::from_utf8_lossy(&output.stderr))))
}

/// Installs a CLI with its maker's installer.
pub async fn install(id: ProviderId, paths: &Paths) -> Result<(), String> {
    let facts = facts(id);
    let (shell, arguments): (&str, &[&str]) =
        if cfg!(windows) { ("powershell", &["-NoProfile", "-ExecutionPolicy", "Bypass", "-Command"]) } else { ("sh", &["-c"]) };
    let program = paths.find(shell).ok_or_else(|| format!("{} could not be installed: this computer has no `{shell}`.", facts.name))?;
    let mut command = paths.command(&program);
    if cfg!(windows) {
        command.env_remove("PSModulePath");
    }
    command.args(arguments).arg(facts.install);
    // Nobody is at a keyboard to answer an installer. Codex's asks its questions on the terminal the engine was
    // started from, when there is one, unless it is told not to; the others ask nothing.
    command.env("CODEX_NON_INTERACTIVE", "1");
    tend(command).await.map_err(|why| format!("{} could not be installed: {why}", facts.name))
}

/// Brings a CLI up to date with its own `update` (OpenCode's `upgrade`), which knows how it was installed.
pub async fn update(id: ProviderId, paths: &Paths) -> Result<(), String> {
    let facts = facts(id);
    let program = paths.find(facts.cli).ok_or_else(|| format!("{} is not installed on this computer.", facts.name))?;
    let mut command = paths.command(&program);
    command.arg(if id == ProviderId::OpenCode { "upgrade" } else { "update" });
    tend(command).await.map_err(|why| format!("{} could not be updated: {why}", facts.name))
}

/// Signs a CLI out with its own command, which forgets the sign-in the CLI keeps.
pub async fn sign_out(id: ProviderId, paths: &Paths) -> Result<(), String> {
    let facts = facts(id);
    let (Some(arguments), Some(program)) = (facts.sign_out_arguments, paths.find(facts.cli)) else {
        return Err(format!("{} signs out only in its own interface: run `{}` in a terminal and sign out there.", facts.name, facts.cli));
    };
    let mut command = paths.command(&program);
    command.args(arguments);
    tend(command).await.map_err(|why| format!("{} could not be signed out: {why}", facts.name))
}

async fn signed_in_program(id: ProviderId, paths: &Paths, program: &Path) -> bool {
    match id {
        // `claude auth status` prints {"loggedIn": true, …}.
        ProviderId::Claude => paths
            .output(program, &["auth", "status"], QUICK)
            .await
            .is_some_and(|(succeeded, text)| serde_json::from_str::<Value>(&text).ok().and_then(|status| status["loggedIn"].as_bool()).unwrap_or(succeeded)),
        ProviderId::Codex => paths.output(program, &["login", "status"], QUICK).await.is_some_and(|(succeeded, _)| succeeded),
        ProviderId::Antigravity | ProviderId::Grok | ProviderId::OpenCode => models(id, paths, program).await.is_some(),
    }
}

/// Asks a CLI whether it is signed in.
pub async fn signed_in(id: ProviderId, paths: &Paths) -> bool {
    let Some(program) = paths.find(facts(id).cli) else { return false };
    signed_in_program(id, paths, &program).await
}

async fn models(id: ProviderId, paths: &Paths, program: &Path) -> Option<Vec<Model>> {
    match id {
        // Claude Code has no command that lists its models: it says them to a program that embeds it, in its answer
        // to the first thing such a program asks. A session that is sent no message, so no turn starts.
        ProviderId::Claude => {
            let arguments =
                ["-p", "--input-format", "stream-json", "--output-format", "stream-json", "--verbose", "--no-session-persistence", "--strict-mcp-config"];
            let request = [json!({"type": "control_request", "request_id": "models", "request": {"subtype": "initialize"}})];
            let replies = converse(paths, program, &arguments, &request).await;
            replied(&replies, 0).and_then(claude_models)
        }
        ProviderId::Codex => {
            let mut catalog = paths.output(program, &["debug", "models"], QUICK).await;
            if !catalog.as_ref().is_some_and(|(succeeded, _)| *succeeded) {
                catalog = paths.output(program, &["debug", "models", "--bundled"], QUICK).await;
            }
            codex_models(&serde_json::from_str(&catalog?.1).ok()?)
        }
        ProviderId::Antigravity => {
            let (succeeded, text) = paths.output(program, &["models"], QUICK).await?;
            let listed = agy_models(&text);
            (succeeded && !listed.is_empty()).then_some(listed)
        }
        // It prints who it is signed in as before it asks for its models, so what it printed counts even when the
        // asking failed. Retry once if the first call timed out (for example right after waking from sleep). That
        // list has the models' ids alone: their names and the efforts each takes it tells a program that embeds it.
        ProviderId::Grok => {
            let request = [json!({"jsonrpc": "2.0", "id": 0, "method": "initialize", "params": {"protocolVersion": 1, "clientCapabilities": {}}})];
            let (output, replies) = tokio::join!(paths.output(program, &["models"], QUICK), converse(paths, program, &["agent", "--no-leader", "stdio"], &request));
            let output = match output {
                Some(output) => Some(output),
                None => paths.output(program, &["models"], QUICK).await,
            };
            let mut listed = grok_models(&output?.1)?;
            if let Some(said) = replied(&replies, 0) {
                grok_told(&mut listed, said);
            }
            Some(listed)
        }
        ProviderId::OpenCode => opencode_models(paths, program).await.map(|(models, _)| models),
    }
}

/// The models in Claude Code's answer to `initialize`, which are those its own model picker offers the account:
/// each by the value the CLI takes for it, with the name and the efforts the CLI gives it. Its entry for "whatever
/// the default is" gives way to the model it stands for, which goes first, as the other CLIs list theirs.
fn claude_models(said: &Value) -> Option<Vec<Model>> {
    let entries: Vec<&Value> = said["models"].as_array()?.iter().filter(|entry| entry["value"].as_str().is_some_and(|id| !id.is_empty())).collect();
    let model = |entry: &Value| {
        let id = entry["value"].as_str().unwrap_or_default();
        let name = entry["displayName"].as_str().filter(|name| !name.is_empty()).unwrap_or(id);
        // "Opus 5.5 · Best for everyday, complex tasks": what it says of a model opens with the model's whole name.
        let whole = entry["description"].as_str().and_then(|about| about.split_once(" · ")).map(|(whole, _)| whole.trim());
        let efforts = entry["supportedEffortLevels"].as_array().map(Vec::as_slice).unwrap_or_default();
        Model {
            id: id.to_owned(),
            label: whole.filter(|whole| whole.starts_with(name)).unwrap_or(name).to_owned(),
            efforts: efforts.iter().filter_map(Value::as_str).filter(|effort| plain(effort)).map(str::to_owned).collect(),
            context_window: None,
            fast: entry["supportsFastMode"].as_bool() == Some(true),
            default: false,
            local: false,
        }
    };
    let default = entries.iter().position(|entry| entry["value"] == DEFAULT);
    let stands_for = default.and_then(|at| entries[at]["resolvedModel"].as_str());
    let same = entries.iter().position(|entry| entry["value"] != DEFAULT && stands_for.is_some() && entry["resolvedModel"].as_str() == stands_for);
    // Listed under no name of its own, the default stays as the entry that names it.
    let first = same.or(default);
    let rest = entries.iter().enumerate().filter(|(at, entry)| Some(*at) != first && (same.is_none() || entry["value"] != DEFAULT));
    // The entry for the default says which model it is: that one is marked so.
    let marked = |at: usize| Model { default: default.is_some(), ..model(entries[at]) };
    let models: Vec<Model> = first.map(marked).into_iter().chain(rest.map(|(_, entry)| model(entry))).collect();
    (!models.is_empty()).then_some(models)
}

/// The models in `codex debug models`, as its own model picker lists them. A model with a fast mode has a
/// `priority` service tier, or, as earlier versions say it, a `fast` speed tier.
fn codex_models(catalog: &Value) -> Option<Vec<Model>> {
    let listed = catalog["models"].as_array()?.iter().filter(|entry| entry["visibility"].as_str().is_none_or(|shown| shown == "list"));
    let words = |entry: &Value, key: &str| entry[key].as_array().map(Vec::as_slice).unwrap_or_default().to_vec();
    let model = |entry: &Value| {
        let slug = entry["slug"].as_str()?;
        let levels = words(entry, "supported_reasoning_levels");
        let fast = words(entry, "service_tiers").iter().any(|tier| tier["id"] == "priority") || words(entry, "additional_speed_tiers").iter().any(|tier| tier == "fast");
        Some(Model {
            id: slug.to_owned(),
            label: entry["display_name"].as_str().unwrap_or(slug).to_owned(),
            efforts: levels.iter().filter_map(|level| level["effort"].as_str()).filter(|effort| plain(effort)).map(str::to_owned).collect(),
            context_window: entry["context_window"].as_u64().filter(|&n| n > 0),
            fast,
            default: false,
            local: false,
        })
    };
    Some(listed.filter_map(model).collect())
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
    match provider {
        ProviderId::Claude => {
            if model.to_ascii_lowercase().contains("haiku") {
                200_000
            } else {
                1_000_000
            }
        }
        ProviderId::Codex => 272_000,
        ProviderId::Antigravity => 1_000_000,
        ProviderId::Grok => 500_000,
        ProviderId::OpenCode => 128_000,
    }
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

/// Whether a turn's error says the account is at its usage limit, and, when it says, when the limit resets, in seconds
/// since 1970: `Some(None)` is a limit with no time given. Each CLI says it its own way, and only the phrases known to
/// mean a limit of the account count: a passing hiccup of the service is not one.
pub fn usage_limit(id: ProviderId, error: &str, now: i64) -> Option<Option<i64>> {
    let clean = strip_ansi(error);
    let lower = clean.to_ascii_lowercase();
    let phrases: &[&str] = match id {
        // "Claude AI usage limit reached|1765900800", "5-hour limit reached ∙ resets 3pm", "You've hit your limit · resets 3pm".
        ProviderId::Claude => &["usage limit", "limit reached", "hit your limit", "reached your limit", "out of extra usage"],
        // `turn.failed` "usage limit reached", "You've hit your usage limit. … try again in 4 days 2 hours".
        ProviderId::Codex => &["usage limit", "usage_limit_reached"],
        // Gemini's quota errors: "RESOURCE_EXHAUSTED", "Quota exceeded for …".
        ProviderId::Antigravity => &["resource_exhausted", "quota exceeded", "exceeded your quota", "quota has been exhausted", "usage limit"],
        // Its "too many requests" reaches a turn only once it has tried again `GROK_RATE_LIMIT_ATTEMPTS` times.
        ProviderId::Grok => &["usage limit", "out of credits", "credit limit", "insufficient credits", "too many requests"],
        // What `opencode_error` writes of a provider's limit: its type on OpenCode 2, its HTTP status on OpenCode 1.
        ProviderId::OpenCode => &["provider.rate-limit", "provider.quota", "provider.go-limit", "provider.budget-limit", "provider.model-budget-limit", "http 429"],
    };
    if !phrases.iter().any(|phrase| lower.contains(phrase)) {
        return None;
    }
    Some(reset_in(&lower, now))
}

/// When a limit error says its limit resets: a time in seconds since 1970 within the next month, such as Claude Code's
/// `|1765900800`; a time written out, such as `2026-12-15T15:40:00Z`; or a wait, such as `try again in 2 hours 5 minutes`.
fn reset_in(lower: &str, now: i64) -> Option<i64> {
    let soon = |at: i64| (now..now + 31 * 86_400).contains(&at);
    let words: Vec<&str> = lower.split(|letter: char| letter.is_whitespace() || matches!(letter, '|' | ',' | '(' | ')' | '"' | '\'' | ';')).collect();
    let stamp = words.iter().map(|word| word.trim_end_matches('.')).find_map(|word| {
        let numeric = word.len() == 10 && word.bytes().all(|byte| byte.is_ascii_digit());
        let at = if numeric { word.parse::<i64>().ok() } else { seconds_of(&word.to_ascii_uppercase()) };
        at.filter(|at| soon(*at))
    });
    if stamp.is_some() {
        return stamp;
    }
    let after = ["try again in ", "retry in ", "resets in ", "reset in ", "again in "].iter().find_map(|cue| lower.split_once(cue).map(|(_, rest)| rest))?;
    let mut wait = 0;
    let mut said = after.split(|letter: char| letter.is_whitespace() || letter == ',').filter(|word| !word.is_empty() && *word != "and").peekable();
    while let Some(word) = said.next() {
        let (count, unit) = match word.find(|letter: char| !letter.is_ascii_digit()) {
            Some(0) => break,
            Some(at) => (&word[..at], word[at..].trim_end_matches('.')),
            None => (word, said.next().unwrap_or_default().trim_end_matches('.')),
        };
        let Ok(count) = count.parse::<i64>() else { break };
        let seconds = match unit {
            "d" | "day" | "days" => 86_400,
            "h" | "hr" | "hrs" | "hour" | "hours" => 3_600,
            "m" | "min" | "mins" | "minute" | "minutes" => 60,
            "s" | "sec" | "secs" | "second" | "seconds" => 1,
            _ => break,
        };
        wait += count * seconds;
    }
    (wait > 0).then_some(now + wait)
}

/// What `grok models` prints: a line on how it is signed in, then its models, each after a `-`, or after a `*` for
/// its default, which comes first here. None when it is not signed in. It does not say what a model is called or
/// which efforts it takes: `grok_told` has those.
fn grok_models(text: &str) -> Option<Vec<Model>> {
    let clean = strip_ansi(text);
    let lines: Vec<&str> = clean.lines().map(str::trim).filter(|line| !line.is_empty()).collect();
    if lines.is_empty() || lines.iter().any(|line| is_auth_error(line)) {
        return None;
    }
    let confirmed_auth = lines.iter().any(|line| {
        let lower = line.to_ascii_lowercase();
        lower.starts_with("you are logged in") || lower.starts_with("you are using ")
    });
    let named = |line: &'_ str, mark: &str| line.strip_prefix(mark)?.split_whitespace().next().map(str::to_owned);
    let mut listed: Vec<(bool, String)> =
        lines.iter().skip(1).filter_map(|line| named(line, "* ").map(|id| (false, id)).or(named(line, "- ").map(|id| (true, id)))).collect();
    if !confirmed_auth && listed.is_empty() {
        return None;
    }
    listed.sort_by_key(|(after, _)| *after);
    Some(
        listed
            .into_iter()
            .map(|(after, id)| Model { label: id.clone(), id, efforts: Vec::new(), context_window: None, fast: false, default: !after, local: false })
            .collect(),
    )
}

/// What Grok Build tells of its models in its answer to the first request of a program that embeds it: the name of
/// each and the efforts it takes, as its own model picker has them. It lists the efforts strongest first; they are
/// kept weakest first, as the other CLIs list theirs.
fn grok_told(listed: &mut [Model], said: &Value) {
    let Some(told) = said["_meta"]["modelState"]["availableModels"].as_array() else { return };
    for model in listed {
        let Some(entry) = told.iter().find(|entry| entry["modelId"].as_str() == Some(model.id.as_str())) else { continue };
        if let Some(name) = entry["name"].as_str().filter(|name| !name.is_empty()) {
            model.label = name.to_owned();
        }
        let efforts = entry["_meta"]["reasoningEfforts"].as_array().map(Vec::as_slice).unwrap_or_default();
        model.efforts = efforts.iter().rev().filter_map(|effort| effort["value"].as_str()).filter(|effort| plain(effort)).map(str::to_owned).collect();
    }
}

/// Parses `agy models` into base models with separate reasoning efforts. Slugs like `gemini-4-neon-high`
/// ("Gemini 4 Neon (High)") collapse into one model (`gemini-4-neon`, "Gemini 4 Neon") whose efforts are
/// passed via `--effort`, matching Claude, Codex and Grok Build.
fn agy_models(text: &str) -> Vec<Model> {
    const ORDER: [(&str, &str); 5] = [("low", "Low"), ("medium", "Medium"), ("high", "High"), ("xhigh", "XHigh"), ("max", "Max")];
    let mut models: Vec<Model> = Vec::new();
    for line in text.lines() {
        let Some((slug, raw_label)) = line.trim().split_once(char::is_whitespace) else { continue };
        let is_slug = slug.contains('-') && slug.chars().all(|letter| letter.is_ascii_lowercase() || letter.is_ascii_digit() || matches!(letter, '-' | '.'));
        if !is_slug {
            continue;
        }
        let label = raw_label.trim();
        let split = ORDER.iter().find_map(|(effort, tag)| {
            let base_id = slug.strip_suffix(&format!("-{effort}"))?;
            let base_label = label.strip_suffix(&format!(" ({tag})"))?;
            Some((base_id, base_label, *effort))
        });
        if let Some((base_id, base_label, effort)) = split {
            if let Some(existing) = models.iter_mut().find(|model| model.id == base_id) {
                if !existing.efforts.iter().any(|item| item == effort) {
                    existing.efforts.push(effort.to_owned());
                }
            } else {
                models.push(Model { id: base_id.to_owned(), label: base_label.to_owned(), efforts: vec![effort.to_owned()], context_window: None, fast: false, default: false, local: false });
            }
        } else {
            models.push(Model { id: slug.to_owned(), label: label.to_owned(), efforts: Vec::new(), context_window: None, fast: false, default: false, local: false });
        }
    }
    for model in &mut models {
        model.efforts.sort_by_key(|effort| ORDER.iter().position(|(name, _)| name == effort).unwrap_or(ORDER.len()));
    }
    models
}

/// An effort's name as the CLIs write them: a word, safe inside a command line and a configuration value.
fn plain(effort: &str) -> bool {
    !effort.is_empty() && effort.chars().all(|letter| letter.is_ascii_alphanumeric())
}

/// Whether a CLI says how much of the account's usage limits is used. OpenCode runs on other makers' providers and
/// tells only of a limit a turn stops at.
pub fn tells_limits(id: ProviderId) -> bool {
    id != ProviderId::OpenCode
}

/// Whether a CLI takes `Turn::system`: Claude Code adds it with `--append-system-prompt`, Grok Build with `--rules`.
pub fn takes_system(id: ProviderId) -> bool {
    matches!(id, ProviderId::Claude | ProviderId::Grok)
}

/// The command that keeps a CLI working until a condition is met, where it works headless as Umbratic runs the CLI:
/// Claude Code answers `-p "/goal …"` itself, and Grok Build's headless run waits on its goal until it ends. Both take
/// it only first in what they read, which `Turn::system` lets a first turn do. Codex sets a goal only from its own
/// app, Antigravity was not seen to take one headless, and OpenCode has none.
pub fn goal(id: ProviderId) -> Option<&'static str> {
    takes_system(id).then_some("/goal")
}

/// Asks a CLI about the account it is signed in with: who that is and on which plan, and how much of its usage
/// limits is used. The CLI says it with its own commands and over the protocol it has for programs that embed it,
/// asking its maker with its own sign-in. Each is None when the CLI cannot say.
pub async fn account(id: ProviderId, paths: &Paths) -> (Option<Account>, Option<Vec<Limit>>) {
    let Some(program) = paths.find(facts(id).cli) else { return (None, None) };
    let client = json!({"name": "umbratic", "title": "Umbratic", "version": env!("CARGO_PKG_VERSION")});
    match id {
        // A session that is sent no message: only the question a usage meter asks, which starts no turn.
        ProviderId::Claude => {
            let arguments =
                ["-p", "--input-format", "stream-json", "--output-format", "stream-json", "--verbose", "--no-session-persistence", "--strict-mcp-config"];
            let request = [json!({"type": "control_request", "request_id": "limits", "request": {"subtype": "get_usage", "skip_behaviors": true}})];
            let (status, replies) = tokio::join!(paths.output(&program, &["auth", "status"], QUICK), converse(paths, &program, &arguments, &request));
            let status = status.and_then(|(_, text)| serde_json::from_str::<Value>(&text).ok());
            let usage = replied(&replies, 0);
            (claude_account(status.as_ref(), usage), usage.and_then(claude_usage))
        }
        // The limits first: a Codex from before it said who is signed in still says those.
        ProviderId::Codex => {
            let requests = [
                json!({"method": "initialize", "id": 0, "params": {"clientInfo": client}}),
                json!({"method": "initialized", "params":{}}),
                json!({"method": "account/rateLimits/read", "id": 1}),
                json!({"method": "account/read", "id": 2, "params": {"refreshToken": false}}),
            ];
            let replies = converse(paths, &program, &["app-server"], &requests).await;
            (replied(&replies, 2).and_then(codex_account), replied(&replies, 1).and_then(codex_limits))
        }
        ProviderId::Grok => {
            let requests = [
                json!({"jsonrpc": "2.0", "id": 0, "method": "initialize", "params": {"protocolVersion": 1, "clientCapabilities": {}, "clientInfo": client}}),
                json!({"jsonrpc": "2.0", "id": 1, "method": "_x.ai/billing", "params": {}}),
            ];
            let (listed, replies) =
                tokio::join!(paths.output(&program, &["models"], QUICK), converse(paths, &program, &["agent", "--no-leader", "stdio"], &requests));
            let billing = replied(&replies, 1);
            (grok_account(listed.as_ref().map(|(_, text)| text.as_str()), billing), billing.and_then(grok_limits))
        }
        // It says how much is used, and nothing of whose account it is.
        ProviderId::Antigravity => {
            let mut command = paths.command(&program);
            command.args(["usage", "--json"]).current_dir(std::env::temp_dir()).stderr(Stdio::null());
            let output = tokio::time::timeout(QUICK, command.output()).await.ok().and_then(Result::ok).filter(|output| output.status.success());
            let said = output.and_then(|output| serde_json::from_slice::<Value>(&output.stdout).ok());
            (None, said.as_ref().and_then(antigravity_limits))
        }
        ProviderId::OpenCode => (None, None),
    }
}

/// Talks to a CLI over its own protocol of one JSON message a line: sends each request and, for one that names
/// itself, waits for the reply that carries its name. Returns what those replies held, in the order they were asked
/// for, as far as the CLI answered in time, and ends the CLI. It runs in the system's temporary folder, so that no
/// project's settings come into it.
async fn converse(paths: &Paths, program: &Path, arguments: &[&str], requests: &[Value]) -> Vec<Option<Value>> {
    let mut command = paths.command(program);
    command.args(arguments).current_dir(std::env::temp_dir()).stdin(Stdio::piped()).stderr(Stdio::null());
    let mut replies = Vec::new();
    let Ok(mut child) = command.spawn() else { return replies };
    let (Some(mut stdin), Some(stdout)) = (child.stdin.take(), child.stdout.take()) else { return replies };
    let mut lines = BufReader::new(stdout).lines();
    let talk = async {
        for request in requests {
            stdin.write_all(format!("{request}\n").as_bytes()).await.ok()?;
            // Claude Code names a request with `request_id`, the others with `id` as JSON-RPC does.
            let name = if request["request_id"].is_null() { &request["id"] } else { &request["request_id"] };
            if name.is_null() {
                continue;
            }
            loop {
                let Ok(reply) = serde_json::from_str::<Value>(&lines.next_line().await.ok()??) else { continue };
                let (answers, held) = if reply["type"] == "control_response" {
                    (&reply["response"]["request_id"], reply["response"].get("response"))
                } else if reply["method"].is_null() {
                    (&reply["id"], reply.get("result"))
                } else {
                    continue;
                };
                // A reply that holds nothing is the CLI saying it cannot answer that.
                if answers == name {
                    replies.push(held.cloned());
                    break;
                }
            }
        }
        Some(())
    };
    let _ = tokio::time::timeout(QUICK, talk).await;
    replies
}

/// What the reply to the named request `at` held, counting from the first.
fn replied(replies: &[Option<Value>], at: usize) -> Option<&Value> {
    replies.get(at)?.as_ref()
}

/// A plan as a CLI spells it, as a name: "max" is "Max", "self_serve_business" is "Self serve business".
fn plan_name(plan: &str) -> Option<String> {
    let words = plan.trim().replace('_', " ");
    let mut letters = words.chars();
    let first = letters.next()?;
    Some(first.to_uppercase().chain(letters).collect())
}

/// What Claude Code says of its account: `claude auth status` has the e-mail and, not always, the plan, which its
/// answer about usage has too.
fn claude_account(status: Option<&Value>, usage: Option<&Value>) -> Option<Account> {
    let said = |from: Option<&Value>, field: &str| from.and_then(|from| from[field].as_str()).filter(|word| !word.is_empty()).map(str::to_owned);
    let key = status.and_then(|status| status["authMethod"].as_str()).is_some_and(|method| method.starts_with("api_key"));
    let name = said(status, "email").or(key.then(|| "API key".to_owned()));
    let plan = said(status, "subscriptionType").or(said(usage, "subscription_type")).and_then(|plan| plan_name(&plan));
    (name.is_some() || plan.is_some()).then_some(Account { name, plan })
}

/// The reply of Codex's `account/read`: a ChatGPT account with its e-mail and plan, or an API key.
fn codex_account(said: &Value) -> Option<Account> {
    let account = &said["account"];
    match account["type"].as_str()? {
        "chatgpt" => {
            let name = account["email"].as_str().map(str::to_owned);
            let plan = account["planType"].as_str().filter(|plan| *plan != "unknown").and_then(plan_name);
            (name.is_some() || plan.is_some()).then_some(Account { name, plan })
        }
        "apiKey" => Some(Account { name: Some("API key".to_owned()), plan: None }),
        _ => None,
    }
}

/// What Grok Build says of its account: the first line of `grok models` names what it is signed in with, and its
/// billing reply the plan.
fn grok_account(listed: Option<&str>, billing: Option<&Value>) -> Option<Account> {
    let line = listed.and_then(|text| text.lines().map(str::trim).find(|line| !line.is_empty()));
    let name =
        line.and_then(|line| line.strip_prefix("You are logged in with ")).map(|with| with.trim_end_matches('.').to_owned()).filter(|with| !with.is_empty());
    let tier = |said: &Value| ["subscription_tier", "subscriptionTier"].iter().find_map(|field| said[*field].as_str().map(str::to_owned));
    let plan = billing.and_then(|said| tier(said).or(tier(&said["result"]))).filter(|plan| !plan.is_empty());
    (name.is_some() || plan.is_some()).then_some(Account { name, plan })
}

/// What Claude Code says of the account's limits as a turn goes: each window with the fraction of it that is used
/// and when it starts over. A Claude Code from before it named every window names the one that limits it now.
fn claude_limits(said: &Value) -> Option<Vec<Limit>> {
    // A fraction, kept to a tenth of a percent.
    let used = |window: &Value| Some((window["utilization"].as_f64()? * 1000.0).round() / 10.0);
    let window = |minutes: u32, window: &Value| Some(Limit { minutes, used: used(window)?, resets_at: window["resetsAt"].as_i64(), label: None });
    let mut limits: Vec<Limit> =
        [("five_hour", 300), ("seven_day", 10_080)].iter().filter_map(|(name, minutes)| window(*minutes, &said["unifiedWindows"][name])).collect();
    if limits.is_empty() {
        let minutes = match said["rateLimitType"].as_str()? {
            "five_hour" => 300,
            "seven_day" => 10_080,
            _ => return None,
        };
        limits.extend(window(minutes, said));
    }
    (!limits.is_empty()).then_some(limits)
}

/// What Claude Code answers when asked for its usage: the plan's windows plus any model-scoped weekly buckets
/// (such as Fable), each with the percentage used and reset timestamp.
fn claude_usage(said: &Value) -> Option<Vec<Limit>> {
    let pick_used = |whole: Option<f64>, finer: Option<f64>| {
        // The finer number is for showing; it can stay just under 100 on an account that has reached the limit.
        if whole.is_some_and(|whole| whole >= 100.0) {
            whole
        } else {
            finer.or(whole)
        }
    };
    let window = |minutes: u32, label: Option<String>, window: &Value| {
        let used = pick_used(window["utilization"].as_f64(), window["utilization_precise"].as_f64())?;
        Some(Limit { minutes, used, resets_at: window["resets_at"].as_str().and_then(seconds_of), label })
    };
    said.get("rate_limits_available")?;
    let rate_limits = &said["rate_limits"];
    let mut out: Vec<Limit> =
        [("five_hour", 300), ("seven_day", 10_080)].iter().filter_map(|(name, minutes)| window(*minutes, None, &rate_limits[name])).collect();
    let mut seen_scoped: HashSet<String> = HashSet::new();
    let mut push_scoped = |display_name: &str, minutes: u32, used: f64, resets_at: Option<i64>| {
        let name = display_name.trim();
        if name.is_empty() {
            return;
        }
        let key = name.to_ascii_lowercase();
        if seen_scoped.insert(key) {
            let period = if minutes == 10_080 { "weekly" } else { "session" };
            out.push(Limit { minutes, used, resets_at, label: Some(format!("{name} {period} limit")) });
        }
    };
    for scoped in [rate_limits["model_scoped"].as_array(), said["model_scoped"].as_array()].into_iter().flatten() {
        for item in scoped {
            if let (Some(name), Some(used)) = (item["display_name"].as_str(), pick_used(item["utilization"].as_f64(), item["utilization_precise"].as_f64())) {
                push_scoped(name, 10_080, used, item["resets_at"].as_str().and_then(seconds_of));
            }
        }
    }
    for entries in [rate_limits["limits"].as_array(), said["limits"].as_array()].into_iter().flatten() {
        for item in entries {
            if item["kind"].as_str() != Some("weekly_scoped") {
                continue;
            }
            if let (Some(name), Some(used)) =
                (item["scope"]["model"]["display_name"].as_str(), pick_used(item["percent"].as_f64(), item["percent_precise"].as_f64()))
            {
                push_scoped(name, 10_080, used, item["resets_at"].as_str().and_then(seconds_of));
            }
        }
    }
    for (field, name) in [("seven_day_opus", "Opus"), ("seven_day_sonnet", "Sonnet")] {
        if let Some(used) = pick_used(rate_limits[field]["utilization"].as_f64(), rate_limits[field]["utilization_precise"].as_f64()) {
            push_scoped(name, 10_080, used, rate_limits[field]["resets_at"].as_str().and_then(seconds_of));
        }
    }
    Some(out)
}

/// The reply of Codex's `account/rateLimits/read`: up to two windows, each with its length.
fn codex_limits(said: &Value) -> Option<Vec<Limit>> {
    let window = |window: &Value| {
        let minutes = u32::try_from(window["windowDurationMins"].as_i64()?).ok()?;
        Some(Limit { minutes, used: window["usedPercent"].as_f64()?, resets_at: window["resetsAt"].as_i64(), label: None })
    };
    let limits = said
        .get("rateLimits")
        .filter(|v| v.is_object())
        .or_else(|| said["rateLimitsByLimitId"].as_object().and_then(|by_id| by_id.get("codex").or_else(|| by_id.values().next())))?;
    let mut limits: Vec<Limit> = ["primary", "secondary"].iter().filter_map(|name| window(&limits[*name])).collect();
    limits.sort_by_key(|limit| limit.minutes);
    Some(limits)
}

/// The reply of Antigravity's `agy usage --json`: groups of models, each with five-hour and weekly buckets saying
/// what fraction remains. Only the Gemini groups count, since Antigravity's seats run on its Gemini models: the
/// Claude and GPT models it also offers have their own pool, which says nothing of a Gemini seat's limit. Keeps the
/// most-used bucket for each window across the Gemini groups.
fn antigravity_limits(said: &Value) -> Option<Vec<Limit>> {
    let groups = said["command"]["data"]["groups"].as_array()?;
    let gemini = groups.iter().filter(|group| group["name"].as_str().is_some_and(|name| name.to_lowercase().contains("gemini")));
    let mut by_window: Vec<Limit> = Vec::new();
    for bucket in gemini.filter_map(|group| group["buckets"].as_array()).flatten() {
        let minutes = match bucket["window"].as_str() {
            Some("5h") => 300,
            Some("weekly") => 10_080,
            _ => continue,
        };
        let Some(remaining) = bucket["remaining_fraction"].as_f64() else { continue };
        let used = (((1.0 - remaining) * 1000.0).round() / 10.0).clamp(0.0, 100.0);
        // Unused pools report the Unix epoch as their reset time.
        let resets_at = bucket["reset_time"].as_str().and_then(seconds_of).filter(|&seconds| seconds > 0);
        if let Some(existing) = by_window.iter_mut().find(|limit| limit.minutes == minutes) {
            if used > existing.used || (used == existing.used && existing.resets_at.is_none() && resets_at.is_some()) {
                (existing.used, existing.resets_at) = (used, resets_at);
            }
        } else {
            by_window.push(Limit { minutes, used, resets_at, label: None });
        }
    }
    by_window.sort_by_key(|limit| limit.minutes);
    Some(by_window)
}

/// The reply of Grok Build's billing request: one period, a week or a month, and how much of its allowance is used.
fn grok_limits(said: &Value) -> Option<Vec<Limit>> {
    let config = if said["config"].is_object() { &said["config"] } else { &said["result"]["config"] };
    let period = if config["currentPeriod"].is_object() { &config["currentPeriod"] } else { &config["current_period"] };
    let minutes = if period["type"].as_str().is_some_and(|kind| kind.contains("MONTH")) { 43_200 } else { 10_080 };
    // A percentage of zero is left out of the reply, so a period without one has nothing used yet.
    let used = match config["creditUsagePercent"].as_f64().or_else(|| config["credit_usage_percent"].as_f64()) {
        Some(used) => used,
        None if period.is_object() => 0.0,
        None => return None,
    };
    Some(vec![Limit { minutes, used, resets_at: period["end"].as_str().and_then(seconds_of), label: None }])
}

/// The seconds since 1970 of a time written as "2026-12-07T00:00:00Z", with or without parts of a second and with
/// `Z` or an offset.
fn seconds_of(time: &str) -> Option<i64> {
    let number = |from: usize, to: usize| time.get(from..to)?.parse::<i64>().ok();
    let (year, month, day, hour, minute, second) = (number(0, 4)?, number(5, 7)?, number(8, 10)?, number(11, 13)?, number(14, 16)?, number(17, 19)?);
    let zone = time.get(19..)?.trim_start_matches(|letter: char| letter == '.' || letter.is_ascii_digit());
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

/// Token and prompt-cache counts reported by a CLI during or at the end of a turn.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct TurnUsage {
    /// Total input tokens filling the context window on the latest model call (including cached tokens).
    pub context_tokens: u64,
    /// Input tokens served from the provider's prompt cache on the latest model call.
    pub cached_tokens: u64,
    /// Model context window capacity when reported by the CLI (e.g. Claude/Grok `modelUsage.*.contextWindow`).
    pub context_window: Option<u64>,
}

/// What a turn says while it runs.
pub enum Heard {
    /// A few words on what the agent is doing.
    Doing(String),
    /// One or more things the agent did, batched for its log.
    Did(Vec<Did>),
    /// How much of the account's usage limits is used.
    Limits(Vec<Limit>),
    /// Live context window and cache-hit token usage reported during or after a model call.
    Usage(TurnUsage),
    /// An answer of a turn that goes on after it (`Turn::apart`): told as it was given, and no part of the reply.
    Said(String),
    /// The CLI asks the person whether it may use a tool, and waits for the answer (`Turn::asks`).
    Asks(Asked),
    /// The CLI asks that no longer: the question of this id is over, unanswered.
    Unasked(String),
}

/// A CLI's question to the person whether it may use a tool. Its turn waits until it is answered; one left
/// unanswered is over when its turn is.
pub struct Asked {
    /// What the CLI calls the question.
    pub id: String,
    /// The tool as the CLI names it to a person: "Write", "Bash".
    pub tool: String,
    /// What it would do with it, in a line: the file, the command.
    pub detail: String,
    to: Answers,
}

/// Where a question's answer goes.
enum Answers {
    /// To Claude Code, which reads it as a line, with what the tool was given handed back as it is.
    Claude { input: Value, to: mpsc::WeakUnboundedSender<String> },
    /// To the hook that asked for its CLI (`ask.rs`).
    Hook(oneshot::Sender<bool>),
}

impl Asked {
    /// Claude Code's question, as it writes it to the host that answers for the person.
    fn read(event: &Value, to: mpsc::WeakUnboundedSender<String>) -> Option<Asked> {
        let request = &event["request"];
        if request["subtype"] != "can_use_tool" {
            return None;
        }
        let name = request["tool_name"].as_str()?;
        let input = request["input"].clone();
        let detail = match name {
            "Bash" | "PowerShell" => text_of(&input["command"]),
            _ => claude_given(name, &input),
        };
        Some(Asked {
            id: event["request_id"].as_str()?.to_owned(),
            tool: text_of(&request["display_name"]).unwrap_or_else(|| name.to_owned()),
            detail: clip(&detail.or_else(|| text_of(&request["description"])).unwrap_or_default(), 300),
            to: Answers::Claude { input, to },
        })
    }

    /// Codex's question, as it writes it to its `PermissionRequest` hook: a command, or a tool with what Codex
    /// would ask a person about it.
    pub(crate) fn by_codex(event: &Value, to: oneshot::Sender<bool>) -> Option<Asked> {
        let tool = event["tool_name"].as_str()?;
        let input = &event["tool_input"];
        let command = text_of(&input["command"]);
        let detail = command.clone().filter(|_| tool == "Bash").or_else(|| text_of(&input["description"])).or(command);
        // Codex gives its questions no name of their own.
        Some(Asked { id: crate::link::fresh_token(), tool: tool.to_owned(), detail: clip(&detail.unwrap_or_default(), 300), to: Answers::Hook(to) })
    }

    /// Tells the CLI the person's answer. False when its turn is over.
    pub fn answer(self, allow: bool) -> bool {
        match self.to {
            Answers::Claude { input, to } => {
                let said = if allow { json!({"behavior": "allow", "updatedInput": input}) } else { json!({"behavior": "deny", "message": "The person did not allow it."}) };
                let line = json!({"type": "control_response", "response": {"subtype": "success", "request_id": self.id, "response": said}});
                to.upgrade().is_some_and(|to| to.send(format!("{line}\n")).is_ok())
            }
            Answers::Hook(to) => to.send(allow).is_ok(),
        }
    }
}

/// Whether a turn's CLI asks the person before it uses a tool that needs a yes, instead of going without it: Claude
/// Code and Codex on Auto, where the engine shows the question (`Turn::asks`). On Read nothing that needs a yes is
/// done, a lead is allowed its tools by rule, and Full access asks nothing.
fn asks_person(turn: &Turn) -> bool {
    turn.asks && matches!(turn.provider, ProviderId::Claude | ProviderId::Codex) && turn.access == Access::Auto && !turn.bridge.is_some_and(|bridge| bridge.lead)
}

/// One thing an agent did in a turn: something it wrote on the way, a tool it used, what a command printed.
#[derive(Clone, Debug, PartialEq)]
pub struct Did {
    pub kind: StepKind,
    pub body: String,
    pub detail: Option<String>,
    /// The id its CLI gave a tool call that started a sub-agent of the CLI's own or a command in the background.
    pub call: Option<String>,
    /// The `call` that started the CLI's own sub-agent this was done by.
    pub within: Option<String>,
    /// On a tool: what kind of thing it did.
    pub act: Option<StepAct>,
    /// On a tool: the pictures it looked at, which the store keeps a copy of with the step.
    pub seen: Vec<Seen>,
}

/// A picture a tool looked at, as its CLI told it: the bytes its result held, or the file it read.
#[derive(Clone, Debug, PartialEq)]
pub enum Seen {
    Bytes { data: Vec<u8>, media_type: String },
    File(PathBuf),
}

/// At most this many pictures of one turn's steps are kept.
pub const STEP_PICTURES: usize = 8;
/// A picture larger than this is not kept with its step.
pub const STEP_PICTURE_BYTES: usize = 4 << 20;

/// Whether a path names a picture, by its extension.
fn picture_path(path: &str) -> bool {
    let extension = Path::new(path).extension().and_then(|extension| extension.to_str()).unwrap_or_default().to_ascii_lowercase();
    matches!(extension.as_str(), "png" | "jpg" | "jpeg" | "gif" | "webp")
}

/// The pictures in what a tool gave back, in each shape the CLIs write one: Claude Code's (`source.data`), MCP's
/// (`data` and `mimeType`), Grok Build's (that, inside a `content` block) and OpenCode's (a `data:` URL as `uri` or
/// `url`). One larger than `STEP_PICTURE_BYTES` is left out unread.
fn pictures_in(result: &Value) -> Vec<Seen> {
    let mut found = Vec::new();
    let blocks = match result {
        Value::Array(blocks) => blocks.iter().collect(),
        Value::Object(_) => vec![result],
        _ => Vec::new(),
    };
    for block in blocks {
        let block = if block["type"] == "content" { &block["content"] } else { block };
        let (data, media_type) = match block["type"].as_str() {
            Some("image") => (
                block["source"]["data"].as_str().or(block["data"].as_str()),
                block["source"]["media_type"].as_str().or(block["mimeType"].as_str()).or(block["media_type"].as_str()),
            ),
            Some("file") => match block["uri"].as_str().or(block["url"].as_str()).and_then(|uri| uri.strip_prefix("data:")) {
                Some(rest) => match rest.split_once(";base64,") {
                    Some((media_type, data)) => (Some(data), Some(media_type)),
                    None => (None, None),
                },
                None => (None, None),
            },
            _ => (None, None),
        };
        let (Some(data), Some(media_type)) = (data, media_type) else { continue };
        if !media_type.starts_with("image/") || data.len() > STEP_PICTURE_BYTES / 3 * 4 + 4 {
            continue;
        }
        if let Ok(data) = crate::store::decode_base64(data) {
            found.push(Seen::Bytes { data, media_type: media_type.to_owned() });
        }
    }
    found
}

/// Whether what a Claude Code or Grok Build tool gives back may hold a picture, so its step waits for it: a file read
/// of a picture, or a tool of an MCP server ("mcp__server__tool", "server__tool") other than Umbratic's own, whose
/// tools can take a long while.
fn may_show(name: &str, path: Option<&str>, read: bool) -> bool {
    let server = name.strip_prefix("mcp__").unwrap_or(name).split_once("__").map(|(server, _)| server);
    (read && path.is_some_and(picture_path)) || server.is_some_and(|server| !server.is_empty() && server != UMBRATIC_MCP_NAME)
}

/// The MCP server name Umbratic uses for managed Playwright browser access so it never collides with a user's own
/// manually-configured `playwright` connector.
pub const BROWSER_MCP_NAME: &str = "umbratic_browser";

/// Which of Google Chrome and Microsoft Edge there are, looked for where Playwright looks (`_createChromiumChannel` in
/// playwright-core's `coreBundle.js`): `os` is `std::env::consts::OS`, `env` reads a variable and `exists` says whether
/// a file is there.
fn browsers_on(os: &str, env: impl Fn(&str) -> Option<String>, exists: impl Fn(&str) -> bool) -> Vec<Browser> {
    let (chrome, edge) = match os {
        "macos" => ("/Applications/Google Chrome.app/Contents/MacOS/Google Chrome", "/Applications/Microsoft Edge.app/Contents/MacOS/Microsoft Edge"),
        "windows" => ("\\Google\\Chrome\\Application\\chrome.exe", "\\Microsoft\\Edge\\Application\\msedge.exe"),
        _ => ("/opt/google/chrome/chrome", "/opt/microsoft/msedge/msedge"),
    };
    let prefixes: Vec<String> = if os == "windows" {
        let drive = env("HOMEDRIVE");
        ["LOCALAPPDATA", "PROGRAMFILES", "PROGRAMFILES(X86)"]
            .into_iter()
            .filter_map(&env)
            .chain(drive.iter().flat_map(|drive| [format!("{drive}\\Program Files"), format!("{drive}\\Program Files (x86)")]))
            .collect()
    } else {
        vec![String::new()]
    };
    let found = |suffix: &str| prefixes.iter().any(|prefix| exists(&format!("{prefix}{suffix}")));
    [(Browser::Chrome, chrome), (Browser::Edge, edge)].into_iter().filter(|(_, suffix)| found(suffix)).map(|(browser, _)| browser).collect()
}

/// Google Chrome and Microsoft Edge, those this computer has.
pub fn installed_browsers() -> Vec<Browser> {
    browsers_on(std::env::consts::OS, |name| std::env::var(name).ok(), |path| Path::new(path).is_file())
}

/// The browser agents use: the one `chosen` when it is there, else Google Chrome, else Microsoft Edge, else Chromium.
/// `installed` is what `installed_browsers` says.
pub fn browser_in_effect(chosen: Option<Browser>, installed: &[Browser]) -> Browser {
    match chosen {
        Some(Browser::Chromium) => Browser::Chromium,
        Some(browser) if installed.contains(&browser) => browser,
        _ => [Browser::Chrome, Browser::Edge].into_iter().find(|browser| installed.contains(browser)).unwrap_or(Browser::Chromium),
    }
}

/// The one version of Microsoft's Playwright MCP server Umbratic runs, so the browser it needs stays the same.
const PLAYWRIGHT_MCP: &str = "@playwright/mcp@0.0.87";

/// Chromium's folder in Playwright's cache for `PLAYWRIGHT_MCP`: what its `install-browser --dry-run
/// chromium-headless-shell` names. It is Chrome's headless shell: the server always runs headless, and the shell is
/// half the size of the whole Chrome for Testing.
const CHROMIUM_FOLDER: &str = "chromium_headless_shell-1259";

/// About how many megabytes downloading Chromium takes on this computer.
pub const CHROMIUM_MEGABYTES: u32 = if cfg!(windows) {
    135
} else if cfg!(target_os = "macos") {
    if cfg!(target_arch = "aarch64") { 110 } else { 120 }
} else {
    140
};

/// Where Playwright keeps the browsers it downloads, as it decides (`registryDirectory` in playwright-core): the
/// `PLAYWRIGHT_BROWSERS_PATH` folder, else its cache under the person's caches folder.
fn playwright_browsers_on(os: &str, env: impl Fn(&str) -> Option<String>) -> PathBuf {
    let set = |name: &str| env(name).filter(|value| !value.is_empty());
    if let Some(path) = set("PLAYWRIGHT_BROWSERS_PATH").filter(|path| path != "0") {
        return PathBuf::from(path);
    }
    let home = || PathBuf::from(set(if os == "windows" { "USERPROFILE" } else { "HOME" }).unwrap_or_default());
    let caches = match os {
        "macos" => home().join("Library").join("Caches"),
        "windows" => set("LOCALAPPDATA").map(PathBuf::from).unwrap_or_else(|| home().join("AppData").join("Local")),
        _ => set("XDG_CACHE_HOME").map(PathBuf::from).unwrap_or_else(|| home().join(".cache")),
    };
    caches.join("ms-playwright")
}

/// Where Playwright keeps the browsers it downloads on this computer.
pub fn playwright_browsers() -> PathBuf {
    playwright_browsers_on(std::env::consts::OS, |name| std::env::var(name).ok())
}

/// Chromium's program in `browsers`, once its download finished. Playwright marks a finished one with an
/// `INSTALLATION_COMPLETE` file. A Mac may have either build, by the processor Node.js saw.
pub fn chromium_in(browsers: &Path) -> Option<PathBuf> {
    let folder = browsers.join(CHROMIUM_FOLDER);
    let builds: &[(&str, &str)] = if cfg!(windows) {
        &[("chrome-headless-shell-win64", "chrome-headless-shell.exe")]
    } else if cfg!(target_os = "macos") {
        &[("chrome-headless-shell-mac-arm64", "chrome-headless-shell"), ("chrome-headless-shell-mac-x64", "chrome-headless-shell")]
    } else {
        &[("chrome-headless-shell-linux64", "chrome-headless-shell"), ("chrome-headless-shell-linux-arm64", "chrome-headless-shell")]
    };
    if !folder.join("INSTALLATION_COMPLETE").is_file() {
        return None;
    }
    builds.iter().map(|(build, program)| folder.join(build).join(program)).find(|program| program.is_file())
}

/// A command and its arguments.
pub type McpCommand = (String, Vec<String>);

/// The command and arguments that start Microsoft's Playwright MCP server with `browser`, in headless isolated mode
/// so parallel workers do not collide on a shared browser profile or steal desktop focus. Chromium is the program
/// `chromium_in` found.
fn browser_command(browser: Browser, chromium: &Path, windows: bool) -> McpCommand {
    let chromium = chromium.display().to_string();
    let mut server = vec!["-y", PLAYWRIGHT_MCP, "--headless", "--isolated"];
    match browser {
        Browser::Chrome => {}
        Browser::Edge => server.extend(["--browser", "msedge"]),
        Browser::Chromium => server.extend(["--browser", "chromium", "--executable-path", &chromium]),
    }
    let server = server.into_iter().map(str::to_owned);
    if windows {
        ("cmd".to_owned(), ["/c", "npx"].map(str::to_owned).into_iter().chain(server).collect())
    } else {
        ("npx".to_owned(), server.collect())
    }
}

/// The command that starts the Playwright MCP server with `browser`, or None while it cannot start: Chromium not
/// downloaded into `browsers`. An agent is never handed browser tools that cannot start.
pub fn playwright_mcp_command(browser: Browser, browsers: &Path) -> Option<McpCommand> {
    match browser {
        Browser::Chromium => chromium_in(browsers).map(|chromium| browser_command(browser, &chromium, cfg!(windows))),
        Browser::Chrome | Browser::Edge => Some(browser_command(browser, Path::new(""), cfg!(windows))),
    }
}

/// How far a line Playwright's installer prints says its download has got: "|■■■■    |  40% of 102.6 MiB".
fn download_percent(line: &str) -> Option<u8> {
    let (before, _) = line.split_once("% of ")?;
    before.rsplit(|letter: char| !letter.is_ascii_digit()).next()?.parse().ok().filter(|percent| *percent <= 100)
}

/// Why a line Playwright's installer prints says it failed: "Error: Download failed: … URL: …".
fn download_failure(line: &str) -> Option<String> {
    let reason = line.trim().strip_prefix("Error: ")?;
    Some(reason.split(" URL: ").next().unwrap_or(reason).trim_end_matches('.').to_owned())
}

/// Downloads Chromium into `browsers` with the installer of the very server version Umbratic runs, telling
/// `progress` how far it has got, in percent. When it fails, the installer's own reason is why.
pub async fn download_chromium(paths: &Paths, browsers: &Path, mut progress: impl FnMut(u8)) -> Result<(), String> {
    let npx = paths.find("npx").ok_or_else(|| "Chromium could not be downloaded: Node.js is not installed on this computer.".to_owned())?;
    let mut command = paths.command(&npx);
    command.args(["-y", PLAYWRIGHT_MCP, "install-browser", "chromium-headless-shell"]).env("PLAYWRIGHT_BROWSERS_PATH", browsers);
    #[cfg(unix)]
    command.process_group(0);
    let mut child = command.spawn().map_err(|error| format!("Chromium could not be downloaded: {error}."))?;
    let running = Running::of(&child);
    let mut said = BufReader::new(child.stdout.take().expect("stdout is piped")).lines();
    let mut errors = BufReader::new(child.stderr.take().expect("stderr is piped")).lines();
    let mut most = 0;
    // How far it got is on stdout; why a try failed on stderr, and that it gave up on stdout.
    let read = async {
        let out = async {
            let mut why = None;
            while let Ok(Some(line)) = said.next_line().await {
                // After Chromium comes FFmpeg, a far smaller download whose own count starts again from nothing.
                if let Some(percent) = download_percent(&line).filter(|percent| *percent > most) {
                    most = percent;
                    progress(percent);
                }
                why = why.or_else(|| download_failure(&line));
            }
            why
        };
        let err = async {
            let mut why = None;
            while let Ok(Some(line)) = errors.next_line().await {
                why = why.or_else(|| download_failure(&line));
            }
            why
        };
        let (out, err) = tokio::join!(out, err);
        (child.wait().await, err.or(out))
    };
    let (status, why) = tokio::time::timeout(Duration::from_secs(1800), read).await.map_err(|_| "Chromium could not be downloaded: it took too long.".to_owned())?;
    running.ended();
    match status {
        Ok(status) if status.success() && chromium_in(browsers).is_some() => Ok(()),
        Ok(status) => Err(format!("Chromium could not be downloaded: {}.", why.unwrap_or_else(|| format!("the download ended with {status}")))),
        Err(error) => Err(format!("Chromium could not be downloaded: {error}.")),
    }
}

/// MCP server name registered for Umbratic's built-in tools (a DM's subagents, a channel lead's tasks).
pub const UMBRATIC_MCP_NAME: &str = crate::mcp::SERVER_NAME;

/// Ephemeral loopback bridge coordinates passed exclusively in child env vars during a DM's or a channel lead's run.
#[derive(Clone, Copy)]
pub struct BridgeEnv<'a> {
    pub port: u16,
    pub token: &'a str,
    /// A channel's lead, which gets the task tools; a DM's agent gets the subagent ones.
    pub lead: bool,
}

/// How long Codex waits on one of Umbratic's tools: `finish_task` waits for the reviewer.
const TOOL_TIMEOUT_SECS: u64 = 3600;

/// Resolves the executable path used for `umbratic-engine --mcp-bridge`, honoring `UMBRATIC_BRIDGE_BIN` in tests.
pub fn bridge_binary() -> Result<String, String> {
    if let Some(overridden) = std::env::var("UMBRATIC_BRIDGE_BIN").ok().filter(|value| !value.trim().is_empty()) {
        return Ok(overridden);
    }
    let exe = std::env::current_exe().map_err(|error| format!("Could not locate umbratic-engine binary: {error}."))?;
    exe.to_str()
        .map(str::to_owned)
        .ok_or_else(|| "umbratic-engine path is not valid UTF-8.".to_owned())
}

fn toml_escape(text: &str) -> String {
    text.replace('\\', "\\\\").replace('"', "\\\"")
}

/// How long Codex waits on its hook for the person's answer: a day.
const ASK_WAITS_SECS: u64 = 86_400;

/// What Codex is told so that it asks the person: the hook it runs where it would ask, which is this program
/// (`binary --ask`), and that the hook is one it may run. Codex runs a hook only once it is told to trust it, and
/// knows the one it was told of by a SHA-256 of what the hook is: `hook_hash` in its `hooks/src/engine/discovery.rs`,
/// which hashes these fields as JSON with its keys in order. The trust is kept nowhere: it is told with the run, as
/// the hook is. Should a later Codex know its hooks another way, it does not run this one, and goes without what it
/// would have asked for.
fn codex_hook(binary: &str, windows: bool) -> (String, String) {
    // Codex hands the line to the person's shell, or to `cmd.exe`.
    let command = if windows { format!("\"{binary}\" --ask") } else { format!("'{}' --ask", binary.replace('\'', "'\\''")) };
    let hook = format!("hooks.PermissionRequest=[{{matcher=\".*\",hooks=[{{type=\"command\",command=\"{}\",timeout={ASK_WAITS_SECS}}}]}}]", toml_escape(&command));
    let known = format!(
        "{{\"event_name\":\"permission_request\",\"hooks\":[{{\"async\":false,\"command\":{},\"timeout\":{ASK_WAITS_SECS},\"type\":\"command\"}}],\"matcher\":\".*\"}}",
        Value::String(command)
    );
    let hash: String = Sha256::digest(known.as_bytes()).iter().map(|byte| format!("{byte:02x}")).collect();
    // Codex names a hook by where it was told of it: what a run is told with `-c` is a file of no folder, which on
    // Windows it puts on `C:`.
    let places: &[&str] = if windows { &["C:\\<session-flags>\\config.toml", "C:\\<session-flags>/config.toml"] } else { &["/<session-flags>/config.toml"] };
    let trusted: Vec<String> = places.iter().map(|place| format!("\"{}:permission_request:0:0\"={{trusted_hash=\"sha256:{hash}\"}}", toml_escape(place))).collect();
    (hook, format!("hooks.state={{{}}}", trusted.join(",")))
}

/// Ensures a single Claude `--mcp-config` file exists inside Umbratic's data folder for the requested
/// combination of Umbratic-managed MCP servers (browser and/or Direct-mode subagent bridge).
pub fn ensure_claude_mcp_config(data_dir: &Path, browser: Option<&McpCommand>, umbratic: bool) -> Result<Option<PathBuf>, String> {
    let filename = match (browser.is_some(), umbratic) {
        (false, false) => return Ok(None),
        (true, false) => "playwright-mcp.json",
        (false, true) => "umbratic-mcp.json",
        (true, true) => "direct-mcp.json",
    };
    let path = data_dir.join(filename);
    let mut servers = serde_json::Map::new();
    if let Some((command, args)) = browser {
        servers.insert(
            BROWSER_MCP_NAME.to_owned(),
            json!({
                "command": command,
                "args": args,
            }),
        );
    }
    if umbratic {
        let binary = bridge_binary()?;
        servers.insert(
            UMBRATIC_MCP_NAME.to_owned(),
            json!({
                "command": binary,
                "args": ["--mcp-bridge"],
            }),
        );
    }
    let config = json!({ "mcpServers": Value::Object(servers) });
    let text = serde_json::to_string_pretty(&config).map_err(|error| error.to_string())?;
    let current = std::fs::read_to_string(&path).ok();
    if current.as_deref() != Some(text.as_str()) {
        std::fs::write(&path, text).map_err(|error| format!("Could not write MCP config {}: {error}.", path.display()))?;
    }
    Ok(Some(path))
}

/// One turn of one agent.
#[derive(Clone, Copy)]
pub struct Turn<'a> {
    pub provider: ProviderId,
    pub model: &'a str,
    /// The reasoning effort, or `DEFAULT` for the model's own.
    pub effort: &'a str,
    /// Runs in the model's fast mode: only for a model whose CLI lists one.
    pub fast: bool,
    pub access: Access,
    pub folder: &'a Path,
    /// Folders besides `folder` it may read and change: a channel's extra folders, handed to the CLI as they are.
    /// OpenCode has no way to be given them.
    pub extra_folders: &'a [String],
    /// The CLI session to continue, or none to start one.
    pub session: Option<&'a str>,
    pub prompt: &'a str,
    /// What the agent is told before all else, added to the CLI's own system prompt instead of going before the
    /// prompt: for a prompt that opens with one of the CLI's commands, which it takes only first. Claude Code and Grok
    /// Build take it.
    pub system: Option<&'a str>,
    pub images: &'a [MessageImage],
    /// The command that starts the Playwright MCP server, when this turn's CLI has browser access and its browser
    /// is ready.
    pub browser: Option<&'a McpCommand>,
    /// Path to Umbratic's generated Claude `--mcp-config` inside `UMBRATIC_HOME` (browser and/or subagent bridge).
    pub browser_mcp_config: Option<&'a Path>,
    /// Ephemeral bridge credentials for a DM's agent or a channel's lead; `None` for everyone else.
    pub bridge: Option<BridgeEnv<'a>>,
    /// Where the person writes to the turn while it runs, for a CLI that reads as it goes.
    pub live: Option<&'a Steering>,
    /// Whether the agent leads teammates it hands work to. A CLI with sub-agents of its own runs without them then:
    /// work it hands on goes to the team, where the person sees who does it.
    pub teammates: bool,
    /// Whether each answer of a turn that answers more than once is told by itself (`Heard::Said`) as it is given:
    /// a CLI that answers and works on, for a command it left in the background or for what the person wrote
    /// meanwhile, then reads as it does in its own app. Without it the answers are one reply, in their order.
    pub apart: bool,
    /// What an OpenCode turn's sandbox, and the folders OpenCode keeps for local models, are made from (`sandbox.rs`).
    /// None runs it without either.
    pub sandbox: Option<crate::sandbox::Bounds<'a>>,
    /// Whether what the CLI asks the person is told (`Heard::Asks`) and waited for. Without it, what would need a yes
    /// is not done. Claude Code and Codex on Auto ask.
    pub asks: bool,
}

/// What the person writes to a turn while it runs. Claude Code reads it at the next step of its turn, or as a turn
/// of its own when this one was already ending or waits for a command it left in the background, and says when it has.
/// The second field is told each time it says so.
#[derive(Default)]
pub struct Steering(Mutex<Steered>, Option<Box<dyn Fn() + Send + Sync>>);

/// A message of the person's written to a running turn: the id of the message it came from, and what the CLI read.
#[derive(Clone, Debug, PartialEq)]
pub struct Written {
    pub id: String,
    pub body: String,
    pub images: Vec<MessageImage>,
}

#[derive(Default)]
struct Steered {
    /// Where the running CLI reads from, until it has answered with nothing of its own still running.
    to: Option<mpsc::UnboundedSender<String>>,
    /// Whether the running CLI has answered, and said nothing since.
    answered: bool,
    /// Whether a command the running CLI left in the background is still at it.
    background: bool,
    /// What was written and the CLI has not said it read, oldest first.
    unread: VecDeque<Written>,
    /// What was written to a CLI that ended without reading it.
    lost: Vec<Written>,
    /// The ids of what the CLI read.
    read: Vec<String>,
    /// How many messages the running CLI said it read. The first is the prompt it was started with.
    heard: usize,
}

impl Steering {
    /// Whether a CLI reads what is written to it while its turn runs.
    pub fn takes(provider: ProviderId) -> bool {
        provider == ProviderId::Claude
    }

    /// Steering that calls `told` each time the running CLI says it read a message written to it.
    pub fn told(told: impl Fn() + Send + Sync + 'static) -> Self {
        Steering(Mutex::default(), Some(Box::new(told)))
    }

    fn state(&self) -> std::sync::MutexGuard<'_, Steered> {
        self.0.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    /// Writes `said` to the running turn, for the person's message `id` that the lead reads as `body`. False when no
    /// CLI is reading: the message is for the next turn.
    pub fn write(&self, id: &str, said: &str, body: &str, images: &[MessageImage]) -> bool {
        let mut state = self.state();
        let Some(to) = &state.to else { return false };
        let Ok(line) = claude_message(said, images) else { return false };
        if to.send(line).is_err() {
            return false;
        }
        state.unread.push_back(Written { id: id.to_owned(), body: body.to_owned(), images: images.to_vec() });
        true
    }

    /// The ids of what was written to the turn so far: what no CLI has read yet, and what one read, each oldest first.
    pub fn written(&self) -> (Vec<String>, Vec<String>) {
        let state = self.state();
        let unread = state.lost.iter().chain(&state.unread).map(|written| written.id.clone()).collect();
        (unread, state.read.clone())
    }

    /// A CLI starts reading. What one before it never read is not this one's to read.
    pub(crate) fn open(&self) -> mpsc::UnboundedReceiver<String> {
        let (to, from) = mpsc::unbounded_channel();
        let mut state = self.state();
        let unread: Vec<_> = state.unread.drain(..).collect();
        state.lost.extend(unread);
        (state.to, state.heard, state.answered, state.background) = (Some(to), 0, false, false);
        from
    }

    /// What the running CLI says of itself. True for a message it says it read, which is no part of its answer.
    /// Once it has answered with nothing of its own still running it is written to no more: what it was written
    /// too late for that answer it answers next, and then ends. One that waits for a command it left in the
    /// background reads on, and answers what it is written at once.
    pub(crate) fn hears(&self, event: &Value) -> bool {
        let mut state = self.state();
        match event["type"].as_str() {
            Some("user") if event["isReplay"] == true => {
                state.heard += 1;
                let read = (state.heard > 1).then(|| state.unread.pop_front()).flatten();
                if let Some(written) = read {
                    state.read.push(written.id);
                    drop(state);
                    if let Some(told) = &self.1 {
                        told();
                    }
                }
                return true;
            }
            Some("assistant") => state.answered = false,
            Some("result") => state.answered = true,
            Some("system") if event["subtype"] == "background_tasks_changed" => {
                state.background = event["tasks"].as_array().is_some_and(|tasks| !tasks.is_empty());
            }
            _ => return false,
        }
        if state.answered && !state.background {
            state.to = None;
        }
        false
    }

    /// Whether the running CLI still reads: it has not answered yet, or waits for a command it left in the background.
    fn reads_on(&self) -> bool {
        self.state().to.is_some()
    }

    /// The CLI is written to no more: it answers what it was already written, and ends.
    fn close(&self) {
        self.state().to = None;
    }

    /// The turn is over. What the person wrote that no CLI read, and the ids of what one did read.
    pub fn end(&self) -> (Vec<Written>, Vec<String>) {
        let mut state = self.state();
        state.to = None;
        let mut unread = std::mem::take(&mut state.lost);
        unread.extend(state.unread.drain(..));
        (unread, std::mem::take(&mut state.read))
    }
}

#[derive(Debug, Default, PartialEq)]
pub struct Reply {
    pub text: String,
    pub session: Option<String>,
    /// The tokens a second a model of this computer's wrote the turn at (`Lease::speed`).
    pub speed: Option<f64>,
}

/// Result of compacting a CLI session.
#[derive(Debug, Default, PartialEq)]
pub struct CompactReply {
    /// Session id to keep (same session for in-place compaction, or None when replaced by a handoff summary).
    pub session: Option<String>,
    /// Post-compaction context usage when reported by the CLI.
    pub usage: Option<TurnUsage>,
    /// Optional handoff summary to prepend to the next fresh session when a CLI lacks headless in-place `/compact`.
    pub handoff: Option<String>,
}

/// The command line of a turn, and what (if anything) goes in on stdin.
fn arguments(turn: &Turn) -> Result<(Vec<String>, Option<String>), String> {
    let mut arguments: Vec<String> = Vec::new();
    let mut add = |words: &[&str]| arguments.extend(words.iter().map(|word| (*word).to_owned()));
    let model = (turn.model != DEFAULT && !turn.model.is_empty()).then_some(turn.model);
    let effort = (turn.effort != DEFAULT && plain(turn.effort)).then_some(turn.effort);
    let reasoning = effort.map(|effort| format!("model_reasoning_effort=\"{effort}\""));
    let prompt_text = if turn.prompt.trim().is_empty() && !turn.images.is_empty() { "See attached image(s)." } else { turn.prompt };
    match turn.provider {
        ProviderId::Claude => {
            // A lead reads and runs only what needs no yes, edits nothing, and uses Umbratic's tools to hand out work:
            // plan mode is not documented to let a tool like those through, and `dontAsk` with an allow rule is.
            let lead = turn.bridge.is_some_and(|bridge| bridge.lead);
            let asks = asks_person(turn);
            add(&["-p", "--output-format", "stream-json", "--verbose", "--permission-prompts"]);
            // Asked over its own stream, on which the answer is written back.
            add(if asks { &["host", "--permission-prompt-tool", "stdio"] } else { &["none"] });
            add(&["--permission-mode"]);
            add(&[match turn.access {
                _ if lead => "dontAsk",
                Access::Read => "plan",
                Access::Auto => "auto",
                Access::Full => "bypassPermissions",
            }]);
            // A turn that is written to as it runs reads messages one a line, and says each one it has read.
            let streamed = turn.live.is_some() || !turn.images.is_empty() || asks;
            if streamed {
                add(&["--input-format", "stream-json"]);
            }
            if turn.live.is_some() {
                add(&["--replay-user-messages"]);
            }
            if let Some(model) = model {
                add(&["--model", model]);
            }
            if let Some(effort) = effort {
                add(&["--effort", effort]);
            }
            if turn.fast {
                add(&["--settings", r#"{"fastMode":true}"#]);
            }
            for dir in turn.extra_folders {
                add(&["--add-dir", dir]);
            }
            // Its tools that start a sub-agent, as it has named them from one version to the next, and a lead's that edit.
            let mut denied = Vec::new();
            if turn.teammates {
                denied.extend(["Task", "Agent", "Workflow"]);
            }
            if lead {
                denied.extend(["Edit", "Write", "NotebookEdit"]);
            }
            if !denied.is_empty() {
                add(&["--disallowedTools", &denied.join(",")]);
            }
            if lead {
                add(&["--allowedTools", &format!("mcp__{UMBRATIC_MCP_NAME}")]);
            }
            if turn.browser.is_some() || turn.bridge.is_some() {
                if let Some(config) = turn.browser_mcp_config.and_then(|path| path.to_str()) {
                    add(&["--mcp-config", config]);
                }
            }
            if let Some(system) = turn.system {
                add(&["--append-system-prompt", system]);
            }
            if let Some(session) = turn.session {
                add(&["--resume", session]);
            }
            let stdin = if streamed { claude_message(turn.prompt, turn.images)? } else { turn.prompt.to_owned() };
            Ok((arguments, Some(stdin)))
        }
        ProviderId::Codex => {
            // Where it would ask a person it asks its hook, which asks the person (`ask.rs`); told `never`, it goes
            // without whatever would need a yes.
            let asks = asks_person(turn);
            add(&["exec", "--json", "--skip-git-repo-check", "--color", "never", "-c"]);
            add(if asks { &["approval_policy=\"on-request\""] } else { &["approval_policy=\"never\""] });
            match turn.access {
                Access::Read => {
                    add(&["--sandbox", "read-only"]);
                    if turn.session.is_some() {
                        add(&["-c", "sandbox_mode=\"read-only\""]);
                    }
                }
                Access::Auto => {
                    add(&["--sandbox", "workspace-write"]);
                    if turn.session.is_some() {
                        add(&["-c", "sandbox_mode=\"workspace-write\""]);
                    }
                }
                Access::Full => {
                    add(&["--dangerously-bypass-approvals-and-sandbox"]);
                    if turn.session.is_some() {
                        add(&["-c", "sandbox_mode=\"danger-full-access\""]);
                    }
                }
            }
            if let Some(model) = model {
                add(&["--model", model]);
            }
            if let Some(reasoning) = &reasoning {
                add(&["-c", reasoning]);
            }
            if turn.fast {
                add(&["-c", "service_tier=\"fast\""]);
            }
            // Its read-only sandbox reads everywhere already, and a folder added would be writable.
            if turn.access != Access::Read {
                for dir in turn.extra_folders {
                    add(&["--add-dir", dir]);
                }
            }
            if let Some((command, args)) = turn.browser {
                let args_toml = args.iter().map(|arg| format!("\"{}\"", toml_escape(arg))).collect::<Vec<_>>().join(",");
                let cmd_override = format!("mcp_servers.{BROWSER_MCP_NAME}.command=\"{}\"", toml_escape(command));
                let args_override = format!("mcp_servers.{BROWSER_MCP_NAME}.args=[{args_toml}]");
                add(&["-c", &cmd_override, "-c", &args_override]);
            }
            if turn.bridge.is_some() {
                let binary = toml_escape(&bridge_binary()?);
                let cmd_override = format!("mcp_servers.{UMBRATIC_MCP_NAME}.command=\"{binary}\"");
                let args_override = format!("mcp_servers.{UMBRATIC_MCP_NAME}.args=[\"--mcp-bridge\"]");
                let env_override = format!(
                    "mcp_servers.{UMBRATIC_MCP_NAME}.env_vars=[\"{}\",\"{}\",\"{}\"]",
                    crate::mcp::ENV_PORT,
                    crate::mcp::ENV_TOKEN,
                    crate::mcp::ENV_TOOLS
                );
                let timeout_override = format!("mcp_servers.{UMBRATIC_MCP_NAME}.tool_timeout_sec={TOOL_TIMEOUT_SECS}");
                // Without a full-access sandbox, `never` refuses a tool that would need a yes, as Umbratic's would.
                let approve_override = format!("mcp_servers.{UMBRATIC_MCP_NAME}.default_tools_approval_mode=\"approve\"");
                add(&["-c", &cmd_override, "-c", &args_override, "-c", &env_override, "-c", &timeout_override, "-c", &approve_override]);
            }
            if asks {
                let (hook, trusted) = codex_hook(&bridge_binary()?, cfg!(windows));
                add(&["-c", &hook, "-c", &trusted]);
            }
            // What applies to the whole run goes before `resume`; `-` reads the prompt from stdin.
            if let Some(session) = turn.session {
                add(&["resume", session]);
            }
            for image in turn.images {
                add(&["-i", &image.path]);
            }
            add(&["-"]);
            Ok((arguments, Some(prompt_text.to_owned())))
        }
        ProviderId::Antigravity => {
            let prompt = if turn.images.is_empty() {
                turn.prompt.to_owned()
            } else {
                let list = turn.images.iter().map(|image| format!("- {}", image.path)).collect::<Vec<_>>().join("\n");
                if turn.prompt.trim().is_empty() {
                    format!("Attached image(s):\n{list}")
                } else {
                    format!("{}\n\nAttached image(s):\n{list}", turn.prompt)
                }
            };
            add(&["-p", &prompt, "--output-format", "stream-json"]);
            let bridge = turn.bridge.is_some();
            match turn.access {
                Access::Read => add(&["--mode", "plan", "--sandbox", "--settings", &antigravity_read_settings(bridge)]),
                Access::Auto => add(&["--mode", "auto", "--sandbox", "--settings", &antigravity_settings(turn.folder, bridge)]),
                Access::Full => add(&["--mode", "auto", "--dangerously-skip-permissions"]),
            }
            // The channel's extra folders, and the folders of the pictures it is shown, each once.
            let mut dirs = Vec::new();
            let images = turn.images.iter().filter_map(|image| Path::new(&image.path).parent().and_then(|parent| parent.to_str()));
            for dir in turn.extra_folders.iter().map(String::as_str).chain(images) {
                if !dirs.contains(&dir) {
                    dirs.push(dir);
                    add(&["--add-dir", dir]);
                }
            }
            if let Some(model) = model {
                add(&["--model", model]);
            }
            if let Some(effort) = effort {
                add(&["--effort", effort]);
            }
            if let Some(session) = turn.session {
                add(&["--conversation", session]);
            }
            Ok((arguments, None))
        }
        ProviderId::Grok => {
            if turn.images.is_empty() {
                // One word with the prompt in it, so a prompt that starts with a dash is not read as an option.
                add(&[&format!("--single={}", turn.prompt), "--output-format", "streaming-json"]);
            } else {
                // Avoid exceeding OS command-line argument limits (ARG_MAX) when multi-megabyte screenshots are attached.
                let mut blocks = Vec::with_capacity(turn.images.len() + 1);
                let mut encoded_bytes = 0usize;
                let mut too_large = false;
                for image in turn.images {
                    let data = encode_image(image)?;
                    encoded_bytes += data.len();
                    if encoded_bytes > 180_000 {
                        too_large = true;
                        break;
                    }
                    blocks.push(json!({"type": "image", "data": data, "mimeType": image.media_type}));
                }
                if too_large {
                    let list = turn.images.iter().map(|image| format!("- {}", image.path)).collect::<Vec<_>>().join("\n");
                    let prompt = if turn.prompt.trim().is_empty() {
                        format!("Attached image(s):\n{list}")
                    } else {
                        format!("{}\n\nAttached image(s):\n{list}", turn.prompt)
                    };
                    add(&[&format!("--single={prompt}"), "--output-format", "streaming-json"]);
                } else {
                    if !turn.prompt.trim().is_empty() {
                        blocks.push(json!({"type": "text", "text": turn.prompt}));
                    }
                    add(&["--prompt-json", &Value::Array(blocks).to_string(), "--output-format", "streaming-json"]);
                }
            }
            // Headless, it refuses whatever would need a yes, so it is told to approve what its sandbox lets through.
            // Both --permission-mode and --sandbox are named on every turn so a resumed session does not keep prior settings.
            match turn.access {
                Access::Read => add(&["--permission-mode", "plan", "--sandbox", "read-only"]),
                Access::Auto => add(&["--permission-mode", "auto", "--always-approve", "--sandbox", "workspace"]),
                Access::Full => add(&["--permission-mode", "bypassPermissions", "--always-approve", "--sandbox", "off"]),
            }
            // Plan mode holds back only edits; Umbratic's tools are allowed by name so nothing waits on a yes.
            if turn.bridge.is_some() {
                add(&["--allow", &format!("MCPTool({UMBRATIC_MCP_NAME}__*)")]);
            }
            if let Some(model) = model {
                add(&["--model", model]);
            }
            if let Some(effort) = effort {
                add(&["--effort", effort]);
            }
            for dir in turn.extra_folders {
                add(&["--add-dir", dir]);
            }
            if let Some(system) = turn.system {
                add(&["--rules", system]);
            }
            if let Some(session) = turn.session {
                add(&["--resume", session]);
            }
            Ok((arguments, None))
        }
        ProviderId::OpenCode => Ok((opencode_arguments(turn, OPENCODE_V1.load(Ordering::Relaxed)), Some(prompt_text.to_owned()))),
    }
}

/// A message as Claude Code reads one from its streamed input: a line of JSON, its pictures before its words.
fn claude_message(text: &str, images: &[MessageImage]) -> Result<String, String> {
    let mut content = Vec::with_capacity(images.len() + 1);
    for image in images {
        let data = encode_image(image)?;
        content.push(json!({
            "type": "image",
            "source": {"type": "base64", "media_type": image.media_type, "data": data},
        }));
    }
    if !text.trim().is_empty() {
        content.push(json!({"type": "text", "text": text}));
    }
    Ok(format!("{}\n", json!({"type": "user", "message": {"role": "user", "content": content}})))
}

/// What Antigravity is told for a turn that may change the folder. Its Auto mode is not there for every account,
/// and without it a headless turn is refused each command it would have to ask about: so a command goes ahead
/// unasked inside its sandbox. The sandbox hides what is outside the folder, where a worktree's repository keeps
/// its history, so that is allowed by name.
fn antigravity_settings(folder: &Path, bridge: bool) -> String {
    let mut settings = json!({"toolPermission": "proceed-in-sandbox"});
    let mut allow = vec![antigravity_tools_rule()];
    if let Some(history) = history_outside(folder) {
        allow.push(format!("write_file({})", history.display().to_string().replace('\\', "/")));
    }
    if bridge {
        allow.push(antigravity_bridge_rule());
    }
    settings["permissions"] = json!({"allow": allow});
    settings.to_string()
}

/// Antigravity keeps what each tool of an MCP server takes in a file of its own, under its folder in the person's
/// home, and reads it before it first calls the tool. That folder is outside the one the turn works in, so headless
/// the reading is refused, and Antigravity ends a turn at the first thing refused: it is allowed by name.
fn antigravity_tools_rule() -> String {
    format!("read_file({})", home().join(".gemini/antigravity-cli/mcp").display().to_string().replace('\\', "/"))
}

/// Headless, Antigravity says no to a tool it would ask about, as it would about Umbratic's: they are allowed by name.
fn antigravity_bridge_rule() -> String {
    format!("mcp({UMBRATIC_MCP_NAME}/*)")
}

fn antigravity_read_settings(bridge: bool) -> String {
    let mut allow = vec![antigravity_tools_rule()];
    if bridge {
        allow.push(antigravity_bridge_rule());
    }
    json!({"permissions": {"allow": allow}}).to_string()
}

/// The folder a repository keeps its history in, when that is not inside `folder`: a worktree's is in the
/// repository it is of, and a folder inside a repository has it above itself.
fn history_outside(folder: &Path) -> Option<PathBuf> {
    crate::sandbox::repository(folder).filter(|history| !history.starts_with(folder))
}

fn encode_image(image: &MessageImage) -> Result<String, String> {
    let bytes = std::fs::read(&image.path).map_err(|error| format!("Could not read attached image {}: {error}.", image.path))?;
    Ok(crate::store::encode_base64(&bytes))
}

/// What a turn has said so far.
#[derive(Default)]
struct Progress {
    session: Option<String>,
    text: Option<String>,
    /// Each answer of the turn that is not told yet, in order: more than one for a CLI that answers and works on.
    answers: Vec<String>,
    error: Option<String>,
    /// The agent used a tool since it last wrote, so what it writes next starts its answer over.
    paused: bool,
    /// What the CLI just said of the account's limits.
    limits: Option<Vec<Limit>>,
    /// Latest per-call token and cache usage to emit to the caller.
    usage: Option<TurnUsage>,
    /// Last seen context window size and latest known token count within this turn.
    last_usage: Option<TurnUsage>,
    /// What the agent did that is not told yet.
    did: Vec<Did>,
    /// The commands whose output is still to come, by the id their CLI gave the call.
    commands: HashSet<String>,
    /// The tool calls already in `did`, for a CLI that says a call more than once.
    logged: HashSet<String>,
    /// The steps of tool calls whose result may hold a picture (`may_show`), by the id their CLI gave the call: each
    /// goes in `did` once its result has come.
    looking: Vec<(String, Did)>,
    /// How many pictures this turn's steps have kept, up to `STEP_PICTURES`.
    pictures: usize,
    /// The step a CLI is still telling, with its number: it goes in `did` as it was last told, when another starts.
    telling: Option<(Value, Vec<Did>)>,
    /// Text a CLI is streaming in pieces for one step (`step_index`), written into `did` once that step ends.
    writing: Option<(Value, String)>,
    /// Grok Build pre-tool commentary plus any tool steps after it, held until post-tool text confirms it is not the reply.
    grok_pending: Option<(String, Vec<Did>)>,
    /// The folder the turn works in. A path inside it is told from there.
    folder: PathBuf,
    /// Requested model alias or id for this turn, used to match the main seat inside multi-model `modelUsage` maps.
    model: String,
    /// The agent's to-do list as its session last told it, for what a change to it added, started or completed.
    tasks: Tasks,
    /// The tool calls whose work goes on apart from the call, until their CLI says it ended: a sub-agent of the CLI's
    /// own, or a command left in the background (`true`).
    apart: HashMap<String, bool>,
    /// What runs in the background now, as the CLI says: each one's id, kind (`local_bash`, `local_agent`) and
    /// description.
    background: Vec<Background>,
    /// The agent's own last word was what it wrote, or its answer: until it does something more, it only waits for
    /// what runs in the background.
    idle: bool,
}

/// An agent's to-do list as its CLI's session has told it so far.
#[derive(Clone, Default)]
struct Tasks {
    /// Each list told whole (Claude Code's `TodoWrite`, Codex's plan, OpenCode's `todowrite`), by the sub-agent call it
    /// is of ("" for the agent's own): each task's title and where it is.
    lists: Vec<(String, Vec<(String, Doing)>)>,
    /// The titles of tasks added one by one (Claude Code's `TaskCreate`), by the number its CLI gave each.
    titled: Vec<(String, String)>,
    /// The tasks being added, by the id of the call adding them, until the CLI says the number it gave each.
    adding: Vec<(String, String)>,
}

/// Where a task of a to-do list is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Doing {
    Pending,
    Started,
    Done,
}

impl Doing {
    fn of(status: &str) -> Doing {
        match status {
            "in_progress" | "in-progress" | "inProgress" | "active" => Doing::Started,
            "completed" | "done" | "complete" | "cancelled" => Doing::Done,
            _ => Doing::Pending,
        }
    }
}

/// The to-do lists of the sessions run lately, by session, so a turn that continues one knows its list.
static TASK_LISTS: Mutex<VecDeque<(String, Tasks)>> = Mutex::new(VecDeque::new());
/// How many sessions' to-do lists are kept.
const TASK_SESSIONS: usize = 64;
/// How many tasks added one by one keep their title, the newest.
const TASKS_KEPT: usize = 200;

fn remembered_tasks(session: Option<&str>) -> Tasks {
    let Some(session) = session else { return Tasks::default() };
    let kept = TASK_LISTS.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
    kept.iter().find(|(id, _)| id == session).map(|(_, tasks)| tasks.clone()).unwrap_or_default()
}

fn remember_tasks(session: Option<&str>, tasks: Tasks) {
    let Some(session) = session else { return };
    if tasks.lists.is_empty() && tasks.titled.is_empty() {
        return;
    }
    let mut kept = TASK_LISTS.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
    kept.retain(|(id, _)| id != session);
    kept.push_back((session.to_owned(), tasks));
    while kept.len() > TASK_SESSIONS {
        kept.pop_front();
    }
}

/// A task's title as a list or a call gives it: its first line, a few words long at most.
fn task_title(item: &Value) -> Option<String> {
    ["content", "subject", "text", "title", "step", "description"].iter().find_map(|key| text_of(&item[*key])).map(|title| clip(&title, 80))
}

/// The most of a command's output that is kept: its end, where the result is.
const OUTPUT: usize = 4000;
/// The most that is kept of what a tool was given.
const DETAIL: usize = 2000;
/// The most of an intermediate text step kept in the activity log (prevents megabyte commentary dumps from bloating SQLite).
const TEXT_STEP_CAP: usize = 8000;

impl Progress {
    fn wrote(&mut self, text: &str) {
        let trimmed = text.trim();
        if trimmed.is_empty() {
            return;
        }
        let body = match trimmed.char_indices().nth(TEXT_STEP_CAP) {
            Some((end, _)) => format!("{}…", &trimmed[..end]),
            None => trimmed.to_owned(),
        };
        self.did.push(Did { kind: StepKind::Text, body, detail: None, call: None, within: None, act: None, seen: Vec::new() });
    }

    /// A tool the agent used: `doing` is the few words shown as it works, `given` the whole of what the tool got, with
    /// a path in the turn's folder told from the folder, and `act` what kind of thing it did.
    fn used(&mut self, doing: &str, given: Option<String>, act: StepAct) {
        let inside = |line: &str| match Path::new(line).strip_prefix(&self.folder) {
            Ok(inside) if !inside.as_os_str().is_empty() => inside.display().to_string(),
            _ => line.to_owned(),
        };
        let given = given.map(|given| given.lines().map(inside).collect::<Vec<_>>().join("\n"));
        self.tool(doing, given.as_deref().unwrap_or_default(), act);
    }

    /// A command the agent ran, as it was run.
    fn ran(&mut self, doing: &str, command: &str) {
        self.tool(doing, command, StepAct::Run);
    }

    /// A tool goes in the log with what it was given, unless the words for it already end with that.
    fn tool(&mut self, doing: &str, given: &str, act: StepAct) {
        let detail = (!given.is_empty() && !doing.ends_with(given)).then(|| match given.char_indices().nth(DETAIL) {
            Some((end, _)) => format!("{}…", &given[..end]),
            None => given.to_owned(),
        });
        self.did.push(Did { kind: StepKind::Tool, body: doing.to_owned(), detail, call: None, within: None, act: Some(act), seen: Vec::new() });
    }

    fn printed(&mut self, output: &str) {
        let output = output.trim_end();
        if output.trim().is_empty() {
            return;
        }
        let body = match output.char_indices().rev().nth(OUTPUT) {
            Some((before, letter)) => format!("…{}", &output[before + letter.len_utf8()..]),
            None => output.to_owned(),
        };
        self.did.push(Did { kind: StepKind::Output, body, detail: None, call: None, within: None, act: None, seen: Vec::new() });
    }

    /// A task the agent added to its to-do list, started or completed, as a line of its own: "Added task Fix the login".
    fn task(&mut self, act: StepAct, title: &str) {
        let verb = match act {
            StepAct::TaskAdded => "Added task",
            StepAct::TaskStarted => "Started task",
            _ => "Completed task",
        };
        self.did.push(Did { kind: StepKind::Tool, body: format!("{verb} {title}"), detail: None, call: None, within: None, act: Some(act), seen: Vec::new() });
    }

    /// A to-do list told whole, for the agent or for the sub-agent call `of` ("" for the agent's own): against the list
    /// as it was last told, the tasks it adds, then those it completes, then those it starts. A list that changes
    /// nothing goes in no line.
    fn listed(&mut self, of: &str, list: Vec<(String, Doing)>) {
        let at = self.tasks.lists.iter().position(|(key, _)| key == of);
        let before = at.map(|at| std::mem::take(&mut self.tasks.lists[at].1)).unwrap_or_default();
        let (mut added, mut completed, mut started) = (Vec::new(), Vec::new(), Vec::new());
        for (title, doing) in &list {
            let then = before.iter().find(|(was, _)| was == title).map(|(_, doing)| *doing);
            if then.is_none() {
                added.push(title.clone());
            }
            if then.unwrap_or(Doing::Pending) != *doing {
                match doing {
                    Doing::Done => completed.push(title.clone()),
                    Doing::Started => started.push(title.clone()),
                    Doing::Pending => {}
                }
            }
        }
        for (act, titles) in [(StepAct::TaskAdded, added), (StepAct::TaskCompleted, completed), (StepAct::TaskStarted, started)] {
            for title in titles {
                self.task(act, &title);
            }
        }
        match at {
            Some(at) => self.tasks.lists[at].1 = list,
            None => self.tasks.lists.push((of.to_owned(), list)),
        }
    }

    /// One of Claude Code's to-do tools, called as `call` by the agent or by its sub-agent call `of`: the list told
    /// whole (`TodoWrite`), a task added (`TaskCreate`), or one started or completed (`TaskUpdate`). Anything else a
    /// change to a task does goes in no line.
    fn claude_task(&mut self, name: &str, input: &Value, call: &str, of: &str) {
        match name {
            "TodoWrite" => {
                let list = input["todos"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter_map(|item| Some((task_title(item)?, Doing::of(item["status"].as_str().unwrap_or_default()))))
                    .collect();
                self.listed(of, list);
            }
            "TaskCreate" => {
                if let Some(title) = task_title(input) {
                    self.task(StepAct::TaskAdded, &title);
                    if !call.is_empty() {
                        self.tasks.adding.push((call.to_owned(), title));
                    }
                }
            }
            _ => {
                let id = text_of(&input["taskId"]).or_else(|| input["taskId"].as_i64().map(|number| number.to_string())).unwrap_or_default();
                if let Some(title) = text_of(&input["subject"]).filter(|_| !id.is_empty()) {
                    self.tasks.titled.retain(|(number, _)| *number != id);
                    self.tasks.titled.push((id.clone(), clip(&title, 80)));
                }
                let act = match input["status"].as_str() {
                    Some("in_progress") => StepAct::TaskStarted,
                    Some("completed") => StepAct::TaskCompleted,
                    _ => return,
                };
                let title = self.tasks.titled.iter().find(|(number, _)| *number == id).map(|(_, title)| title.clone());
                self.task(act, &title.unwrap_or_else(|| format!("#{id}")));
            }
        }
    }

    /// What Claude Code said back to the call that added a task: the number it gave the task, by which later changes
    /// to it name it.
    fn task_numbered(&mut self, call: &str, said: &str) {
        let Some(at) = self.tasks.adding.iter().position(|(id, _)| id == call) else { return };
        let (_, title) = self.tasks.adding.remove(at);
        let number: String = said.split("Task #").nth(1).unwrap_or_default().chars().take_while(char::is_ascii_digit).collect();
        if !number.is_empty() {
            self.tasks.titled.retain(|(kept, _)| *kept != number);
            self.tasks.titled.push((number, title));
            let over = self.tasks.titled.len().saturating_sub(TASKS_KEPT);
            self.tasks.titled.drain(..over);
        }
    }

    /// The pictures the step `at` in `did` looked at, as many as the turn has room for.
    fn saw(&mut self, at: usize, pictures: Vec<Seen>) {
        let room = STEP_PICTURES.saturating_sub(self.pictures);
        let Some(step) = self.did.get_mut(at) else { return };
        let before = step.seen.len();
        step.seen.extend(pictures.into_iter().take(room));
        self.pictures += step.seen.len() - before;
    }

    /// The last tool step goes in `looking` until the result of the call `id` comes.
    fn look(&mut self, id: &str) {
        if let Some(step) = self.did.pop() {
            self.looking.push((id.to_owned(), step));
        }
    }

    /// The result of the call `id` came: its step goes in `did` with the pictures it holds. False for a call whose
    /// step is not waiting.
    fn looked(&mut self, id: &str, result: &Value) -> bool {
        let Some(at) = self.looking.iter().position(|(call, _)| call == id) else { return false };
        let (_, step) = self.looking.remove(at);
        self.did.push(step);
        self.saw(self.did.len() - 1, pictures_in(result));
        true
    }

    /// What went in the log from `from` on was done by the CLI's own sub-agent that the call `within` started.
    fn within(&mut self, from: usize, within: Option<String>) {
        if within.is_some() {
            for did in &mut self.did[from..] {
                did.within.clone_from(&within);
            }
        }
    }

    /// The step that was being told is over: it goes in the log as it was last told.
    fn told(&mut self) {
        self.told_tool();
        self.told_writing();
    }

    fn told_tool(&mut self) {
        if let Some((_, did)) = self.telling.take() {
            self.did.extend(did);
        }
    }

    fn told_writing(&mut self) {
        if let Some((_, text)) = self.writing.take() {
            self.wrote(&text);
        }
    }

    fn flush_grok_pending(&mut self, keep_text: bool) {
        if let Some((text, steps)) = self.grok_pending.take() {
            if keep_text {
                self.wrote(&text);
            }
            self.did.extend(steps);
        }
    }

    /// The answers to tell by themselves now (`Turn::apart`). The newest is kept for the reply, unless the CLI
    /// `reads_on` after it: then it is told too, and the reply is whatever it answers next, or nothing.
    fn apart(&mut self, reads_on: bool) -> Vec<String> {
        let upto = self.answers.len().saturating_sub(usize::from(!reads_on));
        self.answers.drain(..upto).collect()
    }

    /// The steps to tell now. What the agent wrote last is kept back: it may be its answer, which is told as the reply.
    fn ready(&mut self) -> Vec<Did> {
        let kept = self.did.iter().rev().take_while(|did| did.kind == StepKind::Text).count();
        self.did.drain(..self.did.len() - kept).collect()
    }

    /// What is left to tell when the turn has ended: what the agent wrote last, unless its answer says it. A turn
    /// that failed has no answer, so all of it is told.
    fn rest(&mut self) -> Vec<Did> {
        self.told();
        self.flush_grok_pending(self.error.is_some());
        let looking: Vec<Did> = self.looking.drain(..).map(|(_, step)| step).collect();
        self.did.extend(looking);
        let answer = self.text.as_deref().filter(|_| self.error.is_none()).unwrap_or_default();
        std::mem::take(&mut self.did).into_iter().filter(|did| !did.said_in(answer)).collect()
    }

    /// What the agent waits for, in a few words, while all it does is wait for what runs in the background.
    fn waiting(&self) -> Option<String> {
        (self.idle && !self.background.is_empty()).then(|| waiting_for(&self.background))
    }

    /// The CLI says the work of the call `call` has ended (`completed`, `failed`, `stopped`). A sub-agent's report
    /// goes in the log unless it was told as its last words already; what a command printed, when the CLI gives it.
    /// Then a step that says it ended, all under the call. A call that started neither ended with its call.
    fn ended(&mut self, call: String, status: &str, summary: Option<&str>, printed: Option<String>) {
        let Some(command) = self.apart.remove(&call) else { return };
        let from = self.did.len();
        if command {
            if let Some(printed) = printed {
                self.printed(&printed);
            }
        } else if let Some(summary) = summary {
            self.wrote(summary);
        }
        let ended = match (command, status) {
            (true, "completed") => "Command finished",
            (true, "failed") => "Command failed",
            (true, _) => "Command stopped",
            (false, "completed") => "Sub-agent finished",
            (false, "failed") => "Sub-agent failed",
            (false, _) => "Sub-agent stopped",
        };
        self.tool(ended, "", StepAct::AgentDone);
        self.within(from, Some(call));
    }
}

/// Something a CLI runs in the background: its id, its kind (`local_bash` for a command, `local_agent` for a sub-agent),
/// and what it was called.
type Background = (String, String, String);

/// What a turn waits for, from what runs in the background (`Progress::background`): one command by what it was
/// called, else how many commands, sub-agents or other things.
fn waiting_for(background: &[Background]) -> String {
    let commands = background.iter().filter(|(_, kind, _)| kind == "local_bash").count();
    let agents = background.iter().filter(|(_, kind, _)| kind == "local_agent").count();
    let counted = |count: usize, one: &str| if count == 1 { format!("a {one}") } else { format!("{count} {one}s") };
    match (commands, agents, background.len() - commands - agents) {
        (1, 0, 0) => match background[0].2.trim() {
            "" => "Waiting for a background command".to_owned(),
            called => format!("Waiting for: {}", clip(called, 80)),
        },
        (_, 0, 0) => format!("Waiting for {}", counted(commands, "background command")),
        (0, _, 0) => format!("Waiting for {}", counted(agents, "sub-agent")),
        (_, _, 0) => format!("Waiting for {} and {}", counted(commands, "background command"), counted(agents, "sub-agent")),
        _ => format!("Waiting for {}", counted(background.len(), "background task")),
    }
}

/// The end of a file a CLI wrote a command's output to, as much as a step keeps of it (`OUTPUT`). None when there is
/// no such file.
fn read_end(path: &Path) -> Option<String> {
    use std::io::{Read, Seek, SeekFrom};
    let mut file = std::fs::File::open(path).ok()?;
    let length = file.metadata().ok()?.len();
    file.seek(SeekFrom::Start(length.saturating_sub(4 * OUTPUT as u64))).ok()?;
    let mut bytes = Vec::new();
    file.read_to_end(&mut bytes).ok()?;
    Some(String::from_utf8_lossy(&bytes).into_owned())
}

impl Did {
    /// Whether this is something the agent wrote that its `answer` says too. A long one is kept cut short, with an
    /// ellipsis for the rest: it is the answer's when the answer has what was kept. An ellipsis the agent wrote
    /// itself is part of what it wrote.
    fn said_in(&self, answer: &str) -> bool {
        if self.within.is_some() {
            return false;
        }
        let cut = self.body.chars().count() > TEXT_STEP_CAP;
        self.kind == StepKind::Text && answer.contains(if cut { self.body.strip_suffix('…').unwrap_or(&self.body) } else { &self.body })
    }
}

/// What a tool this program does not know was given: the one thing it got, or all of it as its CLI wrote it.
fn given(input: &Value) -> Option<String> {
    let fields = input.as_object().filter(|fields| !fields.is_empty())?;
    match fields.values().collect::<Vec<_>>().as_slice() {
        [Value::String(only)] => Some(only.clone()),
        _ => Some(input.to_string()),
    }
}

fn clip(text: &str, length: usize) -> String {
    let line = text.lines().next().unwrap_or_default().trim();
    if line.chars().count() <= length {
        line.to_owned()
    } else {
        format!("{}…", line.chars().take(length).collect::<String>())
    }
}

fn file_name(path: &Value) -> String {
    let path = path.as_str().unwrap_or_default();
    path.rsplit(['/', '\\']).next().unwrap_or(path).to_owned()
}

fn text_of(value: &Value) -> Option<String> {
    value.as_str().map(str::to_owned).filter(|text| !text.is_empty())
}

fn u64_of(value: &Value, keys: &[&str]) -> u64 {
    keys.iter().find_map(|key| value[*key].as_u64()).unwrap_or(0)
}

/// Reads the primary model's `contextWindow` from a `modelUsage` object (Claude Code & Grok Build).
/// When a CLI also invoked a smaller helper/sub-agent model (e.g. Haiku alongside Opus), matches `model_hint`
/// first and otherwise picks the entry that consumed the most input tokens (not whichever key sorts first alphabetically).
fn model_usage_window(value: &Value, model_hint: &str) -> Option<u64> {
    let entries: Vec<(&str, u64, u64)> = value
        .as_object()?
        .iter()
        .filter_map(|(name, entry)| {
            let window = entry["contextWindow"].as_u64().filter(|&n| n > 0)?;
            let tokens = u64_of(entry, &["inputTokens", "input_tokens"])
                + u64_of(entry, &["cacheReadInputTokens", "cache_read_input_tokens"])
                + u64_of(entry, &["cacheCreationInputTokens", "cache_creation_input_tokens"]);
            Some((name.as_str(), window, tokens))
        })
        .collect();
    if entries.is_empty() {
        return None;
    }
    let hint = model_hint.trim().to_ascii_lowercase();
    if !hint.is_empty() && hint != DEFAULT {
        if let Some((_, window, _)) = entries
            .iter()
            .filter(|(name, _, _)| name.to_ascii_lowercase().contains(&hint))
            .max_by_key(|(_, window, tokens)| (*tokens, *window))
        {
            return Some(*window);
        }
    }
    entries.iter().max_by_key(|(_, window, tokens)| (*tokens, *window)).map(|(_, window, _)| *window)
}

impl Progress {
    fn record_usage(&mut self, context_tokens: u64, cached_tokens: u64, context_window: Option<u64>) {
        let window = context_window.filter(|&n| n > 0).or(self.last_usage.and_then(|u| u.context_window));
        let next = TurnUsage { context_tokens, cached_tokens: cached_tokens.min(context_tokens), context_window: window };
        self.last_usage = Some(next);
        self.usage = Some(next);
    }

    fn record_window(&mut self, window: u64) {
        if window == 0 {
            return;
        }
        if let Some(mut prev) = self.last_usage {
            if prev.context_window != Some(window) {
                prev.context_window = Some(window);
                self.last_usage = Some(prev);
                self.usage = Some(prev);
            }
        } else {
            let next = TurnUsage { context_tokens: 0, cached_tokens: 0, context_window: Some(window) };
            self.last_usage = Some(next);
            self.usage = Some(next);
        }
    }
}

/// Extracts context size (`input + cache_read + cache_creation`) and cache-read tokens from an Anthropic/Grok usage block.
fn additive_usage(usage: &Value) -> Option<(u64, u64)> {
    let input = u64_of(usage, &["input_tokens", "inputTokens"]);
    let cache_read = u64_of(usage, &["cache_read_input_tokens", "cacheReadInputTokens", "cache_read_tokens"]);
    let cache_create = u64_of(usage, &["cache_creation_input_tokens", "cacheCreationInputTokens"]);
    let total = input + cache_read + cache_create;
    (total > 0).then_some((total, cache_read))
}

/// Reads one line of a CLI's event stream. Returns a few words on what the agent is doing, when the line says, and
/// adds what it did to `progress`.
fn read(provider: ProviderId, event: &Value, progress: &mut Progress) -> Option<String> {
    match provider {
        ProviderId::Claude => match event["type"].as_str()? {
            "system" => {
                progress.session = text_of(&event["session_id"]).or(progress.session.take());
                if event["subtype"].as_str() == Some("compact_boundary") {
                    let meta = &event["compact_metadata"];
                    let post = meta["post_tokens"]
                        .as_u64()
                        .or_else(|| meta["postTokens"].as_u64())
                        .or_else(|| event["postTokens"].as_u64());
                    if let Some(tokens) = post {
                        progress.record_usage(tokens, 0, None);
                    }
                }
                match event["subtype"].as_str() {
                    // A sub-agent of its own or a command it left in the background has ended. A foreground command is
                    // told this way too, and is over with its call.
                    Some("task_notification") => {
                        if let Some(call) = text_of(&event["tool_use_id"]) {
                            let summary = event["summary"].as_str().filter(|_| event["summary_is_report"].as_bool() != Some(true));
                            // A command's output is in the file it names.
                            let printed = event["output_file"].as_str().filter(|path| !path.is_empty()).and_then(|path| read_end(Path::new(path)));
                            progress.ended(call, event["status"].as_str().unwrap_or_default(), summary, printed);
                        }
                    }
                    // What runs in the background now, the whole of it. Once the agent only waits, it waits for that.
                    Some("background_tasks_changed") => {
                        let tasks = event["tasks"].as_array().map(Vec::as_slice).unwrap_or_default();
                        progress.background = tasks
                            .iter()
                            .map(|task| {
                                let field = |key: &str| task[key].as_str().unwrap_or_default().to_owned();
                                (field("task_id"), field("task_type"), field("description"))
                            })
                            .collect();
                        if progress.idle {
                            return Some(progress.waiting().unwrap_or_else(|| "Working".to_owned()));
                        }
                    }
                    // A turn of its own starts: for what ended in the background, or what the person wrote meanwhile.
                    Some("init") => progress.idle = false,
                    // The agent thinks: it is at work again.
                    Some("thinking_tokens") => {
                        progress.idle = false;
                        return Some("Thinking".to_owned());
                    }
                    _ => {}
                }
                None
            }
            "assistant" => {
                // What a sub-agent of the CLI's own does goes in the log under the tool call that started it; its
                // usage is not this agent's.
                let within = text_of(&event["parent_tool_use_id"]);
                if within.is_none() {
                    if let Some((total, cached)) = additive_usage(&event["message"]["usage"]) {
                        progress.record_usage(total, cached, None);
                    }
                }
                let from = progress.did.len();
                let mut doing = None;
                for block in event["message"]["content"].as_array()? {
                    match block["type"].as_str() {
                        Some("tool_use") => {
                            let (name, input) = (block["name"].as_str().unwrap_or_default(), &block["input"]);
                            let tool = claude_tool(name, input);
                            if matches!(name, "Bash" | "PowerShell") {
                                progress.ran(&tool, input["command"].as_str().unwrap_or_default());
                                // A command left in the background answers at once that it was started; what it
                                // printed comes when it ends, under its call.
                                if input["run_in_background"].as_bool() == Some(true) {
                                    if let (Some(started), Some(id)) = (progress.did.last_mut(), text_of(&block["id"])) {
                                        started.call = Some(id.clone());
                                        progress.apart.insert(id, true);
                                    }
                                } else {
                                    progress.commands.extend(block["id"].as_str().map(str::to_owned));
                                }
                            } else if matches!(name, "TodoWrite" | "TaskCreate" | "TaskUpdate") {
                                progress.claude_task(name, input, block["id"].as_str().unwrap_or_default(), within.as_deref().unwrap_or_default());
                            } else {
                                progress.used(&tool, claude_given(name, input), named_act(name).unwrap_or(StepAct::Other));
                                if matches!(name, "Task" | "Agent") {
                                    if let (Some(started), Some(id)) = (progress.did.last_mut(), text_of(&block["id"])) {
                                        started.call = Some(id.clone());
                                        progress.apart.insert(id, false);
                                    }
                                } else if let Some(id) = block["id"].as_str().filter(|_| may_show(name, input["file_path"].as_str(), name == "Read")) {
                                    progress.look(id);
                                }
                            }
                            doing = Some(tool);
                        }
                        Some("thinking") => doing = Some("Thinking".to_owned()),
                        Some("text") => {
                            progress.wrote(block["text"].as_str().unwrap_or_default());
                            doing = Some("Writing".to_owned());
                        }
                        _ => {}
                    }
                }
                progress.within(from, within.clone());
                // Once the agent only waits, what a sub-agent of its own does is that sub-agent's. Its own words are
                // whole when they come: after them, it waits for what it left in the background, if anything.
                if within.is_some() {
                    return doing.filter(|_| progress.waiting().is_none());
                }
                if let Some(doing) = &doing {
                    progress.idle = doing == "Writing";
                }
                progress.waiting().or(doing)
            }
            // What its tools gave back. A command's output is kept, the number a task added was given, and the
            // pictures a tool looked at; the text of a file read or a search is not.
            "user" => {
                let from = progress.did.len();
                for block in event["message"]["content"].as_array()? {
                    let Some(id) = block["tool_use_id"].as_str().filter(|_| block["type"] == "tool_result") else { continue };
                    let said = &block["content"];
                    let parts = || said.as_array().map(|parts| parts.iter().filter_map(|part| part["text"].as_str()).collect::<Vec<_>>().join("\n"));
                    if progress.looked(id, said) {
                        continue;
                    }
                    if progress.commands.remove(id) {
                        progress.printed(parts().as_deref().or(said.as_str()).unwrap_or_default());
                    } else if !progress.tasks.adding.is_empty() {
                        progress.task_numbered(id, parts().as_deref().or(said.as_str()).unwrap_or_default());
                    }
                }
                progress.within(from, text_of(&event["parent_tool_use_id"]));
                None
            }
            "rate_limit_event" => {
                progress.limits = claude_limits(&event["rate_limit_info"]);
                None
            }
            "result" => {
                progress.session = text_of(&event["session_id"]).or(progress.session.take());
                let window = model_usage_window(&event["modelUsage"], &progress.model);
                if let Some(window) = window {
                    progress.record_window(window);
                }
                // Only fall back to `result.usage` when no per-call `assistant` usage arrived (since `result.usage`
                // sums across tool calls within a turn).
                if progress.last_usage.is_none_or(|u| u.context_tokens == 0) {
                    if let Some((total, cached)) = additive_usage(&event["usage"]) {
                        progress.record_usage(total, cached, window);
                    }
                }
                if event["is_error"].as_bool() == Some(true) {
                    progress.error = text_of(&event["result"]).or(text_of(&event["subtype"]));
                } else {
                    // A turn written to after its answer answers again: the answers are one reply, in their order.
                    let said = event["result"].as_str().unwrap_or_default();
                    progress.did.retain(|did| !did.said_in(said));
                    if !said.trim().is_empty() {
                        progress.answers.push(said.trim().to_owned());
                    }
                    progress.text = Some(match progress.text.take().filter(|before| !before.trim().is_empty()) {
                        Some(before) => format!("{before}

{said}"),
                        None => said.to_owned(),
                    });
                }
                // It has answered: it goes on only for what it left in the background.
                progress.idle = true;
                progress.waiting()
            }
            _ => None,
        },
        ProviderId::Codex => match event["type"].as_str()? {
            "thread.started" => {
                progress.session = text_of(&event["thread_id"]);
                None
            }
            // An item is said as it starts and again as it ends: it goes in the log once, when it has ended.
            kind @ ("item.started" | "item.updated" | "item.completed") => {
                let (item, done) = (&event["item"], kind == "item.completed");
                let (doing, given, act) = match item["type"].as_str()? {
                    "agent_message" => {
                        progress.text = text_of(&item["text"]).or(progress.text.take());
                        if done {
                            progress.wrote(item["text"].as_str().unwrap_or_default());
                        }
                        return Some("Writing".to_owned());
                    }
                    "reasoning" => return Some("Thinking".to_owned()),
                    // Its plan, told whole each time it changes, says only which tasks are done: the one it is on
                    // is the first that is not, as it works through them in order.
                    "todo_list" => {
                        let mut on = false;
                        let list = item["items"]
                            .as_array()
                            .into_iter()
                            .flatten()
                            .filter_map(|task| {
                                let title = task_title(task)?;
                                let doing = match task["completed"].as_bool() {
                                    Some(true) => Doing::Done,
                                    _ if !on => {
                                        on = true;
                                        Doing::Started
                                    }
                                    _ => Doing::Pending,
                                };
                                Some((title, doing))
                            })
                            .collect();
                        progress.listed("", list);
                        return Some("Planning".to_owned());
                    }
                    "command_execution" => {
                        let command = item["command"].as_str().unwrap_or_default();
                        let doing = format!("Running {}", clip(command, 60));
                        if done {
                            progress.ran(&doing, command);
                            progress.printed(item["aggregated_output"].as_str().unwrap_or_default());
                        }
                        return Some(doing);
                    }
                    "file_change" => {
                        let paths: Vec<&str> = item["changes"].as_array().into_iter().flatten().filter_map(|change| change["path"].as_str()).collect();
                        ("Editing files".to_owned(), (!paths.is_empty()).then(|| paths.join("\n")), StepAct::Edit)
                    }
                    "web_search" => ("Searching the web".to_owned(), text_of(&item["query"]), StepAct::Web),
                    "mcp_tool_call" => (format!("Using {}", item["tool"].as_str().unwrap_or("a tool")), None, StepAct::Other),
                    _ => return None,
                };
                if done {
                    progress.used(&doing, given, act);
                    // An MCP tool's result can hold pictures, as a browser's screenshot does.
                    progress.saw(progress.did.len() - 1, pictures_in(&item["result"]["content"]));
                }
                Some(doing)
            }
            "turn.completed" => {
                let usage = &event["usage"];
                // In Codex JSONL, `input_tokens` already includes `cached_input_tokens`.
                let input = u64_of(usage, &["input_tokens"]);
                let cached = u64_of(usage, &["cached_input_tokens"]);
                let window = usage["model_context_window"].as_u64().or_else(|| event["model_context_window"].as_u64());
                if input > 0 {
                    progress.record_usage(input, cached, window);
                }
                None
            }
            "turn.failed" => {
                progress.error = text_of(&event["error"]["message"]).or(Some("The turn failed.".to_owned()));
                None
            }
            "error" => {
                progress.error = text_of(&event["message"]).or(Some("The turn failed.".to_owned()));
                None
            }
            _ => None,
        },
        ProviderId::Antigravity => match event["event"].as_str()? {
            "init" => {
                progress.session = text_of(&event["conversation_id"]).or(progress.session.take());
                None
            }
            "step_update" => {
                let step = &event["step_update"];
                progress.session = text_of(&step["conversation_id"]).or(progress.session.take());
                let usage = step.get("usage").filter(|v| v.is_object()).unwrap_or(&event["usage"]);
                if let Some((total, cached)) = additive_usage(usage) {
                    progress.record_usage(total, cached, usage["context_window"].as_u64());
                }
                match step["step_type"].as_str()? {
                    "tool" => {
                        progress.told_writing();
                        let info = &step["tool_info"];
                        let command = info["parameters"]["CommandLine"].as_str();
                        let doing = match command {
                            Some(command) => format!("Running {}", clip(command, 60)),
                            None => format!("Using {}", step["tool_name"].as_str().unwrap_or("a tool")),
                        };
                        // A step is told again as it goes on: it goes in the log once, as it was last told, when it
                        // reaches DONE/ERROR or when another step starts.
                        let index = &step["step_index"];
                        if index.is_null() || progress.telling.as_ref().is_some_and(|(told, _)| told != index) {
                            progress.told_tool();
                        }
                        let before = progress.did.len();
                        let error = info["error"]["message"].as_str().unwrap_or_default();
                        match command {
                            Some(command) => {
                                progress.ran(&doing, command);
                                let output = info["output"].as_str().filter(|out| !out.trim().is_empty()).unwrap_or(error);
                                progress.printed(output);
                            }
                            None => {
                                let act = act_of(step["tool_name"].as_str().unwrap_or_default());
                                progress.used(&doing, given(&info["parameters"]), act);
                                // Its stream holds no picture: one it read is the file, as it is once read.
                                if act == StepAct::Read && step["state"].as_str() == Some("DONE") {
                                    let read = info["parameters"].as_object().into_iter().flat_map(|given| given.values()).filter_map(Value::as_str);
                                    let pictures = read.filter(|path| picture_path(path)).map(|path| Seen::File(progress.folder.join(path))).collect();
                                    progress.saw(progress.did.len() - 1, pictures);
                                }
                                progress.printed(error);
                            }
                        }
                        progress.telling = Some((index.clone(), progress.did.split_off(before)));
                        if matches!(step["state"].as_str(), Some("DONE" | "ERROR")) {
                            progress.told_tool();
                        }
                        Some(doing)
                    }
                    "agent_response" => {
                        progress.told_tool();
                        let index = &step["step_index"];
                        if index.is_null() || progress.writing.as_ref().is_some_and(|(written, _)| written != index) {
                            progress.told_writing();
                        }
                        if let Some(delta) = step["text_delta"].as_str() {
                            match &mut progress.writing {
                                Some((_, text)) => text.push_str(delta),
                                None => progress.writing = Some((index.clone(), delta.to_owned())),
                            }
                        }
                        if step["state"].as_str() == Some("DONE") {
                            progress.told_writing();
                        }
                        Some("Writing".to_owned())
                    }
                    _ => None,
                }
            }
            "result" => {
                progress.told();
                let result = &event["result"];
                progress.session = text_of(&result["conversation_id"]).or(progress.session.take());
                let usage = result.get("usage").filter(|v| v.is_object()).unwrap_or(&event["usage"]);
                let window = usage["context_window"].as_u64().or_else(|| result["context_window"].as_u64());
                if let Some(window) = window {
                    progress.record_window(window);
                }
                if progress.last_usage.is_none_or(|u| u.context_tokens == 0) {
                    if let Some((total, cached)) = additive_usage(usage) {
                        progress.record_usage(total, cached, window);
                    }
                }
                // Headless, a tool it would have to ask about is refused it: with nothing said after, that is why.
                let refused: Vec<&str> =
                    result["denied_actions"].as_array().into_iter().flatten().filter_map(|action| action["display_name"].as_str()).collect();
                let said = result["response"].as_str().unwrap_or_default();
                if result["status"].as_str() != Some("SUCCESS") {
                    progress.error = text_of(&result["error"]).or(text_of(&result["status"])).or(Some("The turn failed.".to_owned()));
                } else if said.trim().is_empty() && !refused.is_empty() {
                    progress.error = Some(format!("its CLI did not allow it to use {}.", refused.join(", ")));
                } else {
                    progress.text = Some(said.to_owned());
                }
                None
            }
            _ => None,
        },
        // Grok Build writes its answer in pieces and never as a whole: the answer is what it wrote after its last tool.
        ProviderId::Grok => match event["type"].as_str()? {
            "text" => {
                let piece = event["data"].as_str()?;
                if progress.paused {
                    if piece.trim().is_empty() {
                        return None;
                    }
                    progress.flush_grok_pending(true);
                    (progress.text, progress.paused) = (None, false);
                }
                progress.text.get_or_insert_default().push_str(piece);
                progress.idle = false;
                Some("Writing".to_owned())
            }
            "thought" => {
                progress.idle = false;
                Some("Thinking".to_owned())
            }
            "tool_call" => {
                progress.idle = false;
                let doing = grok_tool(event);
                let id = event["toolCallId"].as_str();
                if id.is_none_or(|id| progress.logged.insert(id.to_owned())) {
                    // Hold pre-tool text beside the tool calls after it until post-tool text proves it is not the reply.
                    if let (false, Some(text)) = (progress.paused, progress.text.clone()) {
                        progress.flush_grok_pending(true);
                        progress.grok_pending = Some((text, Vec::new()));
                    }
                    let before = progress.did.len();
                    let input = &event["rawInput"];
                    if event["kind"] == "execute" {
                        progress.ran(&doing, input["command"].as_str().unwrap_or_default());
                        progress.commands.extend(id.map(str::to_owned));
                        // A command it does not wait for at all runs in the background: it ends with an update of its own.
                        if let (Some(id), Some(0)) = (id, input["block_until_ms"].as_u64()) {
                            if let Some(started) = progress.did.last_mut() {
                                started.call = Some(id.to_owned());
                            }
                            progress.apart.insert(id.to_owned(), true);
                            let called = text_of(&input["description"]).or_else(|| text_of(&input["command"])).unwrap_or_default();
                            progress.background.push((id.to_owned(), "local_bash".to_owned(), called));
                        }
                    } else if let Some(list) = todos(input) {
                        progress.listed("", list);
                    } else {
                        let given = ["path", "file_path", "target_file", "query", "pattern", "url"].iter().find_map(|key| text_of(&input[*key]));
                        let read = event["kind"] == "read";
                        let shows = may_show(event["toolName"].as_str().unwrap_or_default(), given.as_deref(), read);
                        progress.used(&doing, given, grok_act(event));
                        if let Some(id) = id.filter(|_| shows) {
                            progress.look(id);
                        }
                    }
                    if let Some((_, pending)) = &mut progress.grok_pending {
                        pending.extend(progress.did.drain(before..));
                    }
                }
                progress.paused = true;
                Some(doing)
            }
            // A command's output comes whole with each update: the one that ends the call is kept.
            // A tool that may have looked at a picture goes in the log once it has ended, with the pictures it holds.
            "tool_call_update" => {
                let output = &event["rawOutput"];
                // A command in the background has ended: what it printed and how it ended go under its call.
                if let Some(call) = text_of(&event["toolCallId"]).filter(|call| output["type"] == "Bash" && progress.apart.contains_key(call)) {
                    let before = progress.did.len();
                    let status = match output["exit_code"].as_i64() {
                        _ if output["timed_out"] == true || !output["signal"].is_null() => "stopped",
                        Some(0) => "completed",
                        _ => "failed",
                    };
                    progress.background.retain(|(id, _, _)| *id != call);
                    progress.ended(call, status, None, text_of(&output["output_for_prompt"]));
                    if let Some((_, pending)) = &mut progress.grok_pending {
                        pending.extend(progress.did.drain(before..));
                    }
                    return progress.idle.then(|| progress.waiting().unwrap_or_else(|| "Working".to_owned()));
                }
                let id = event["toolCallId"].as_str().filter(|_| matches!(event["status"].as_str(), Some("completed" | "failed")))?;
                // One that did not start leaves nothing in the background.
                if event["status"] == "failed" && progress.apart.remove(id).is_some() {
                    progress.background.retain(|(call, _, _)| call != id);
                }
                let before = progress.did.len();
                if progress.commands.remove(id) {
                    progress.printed(event["rawOutput"]["output_for_prompt"].as_str().unwrap_or_default());
                } else {
                    progress.looked(id, &event["content"]);
                }
                if let Some((_, pending)) = &mut progress.grok_pending {
                    pending.extend(progress.did.drain(before..));
                }
                None
            }
            // A model call is over: what it wrote is whole, and if that was all, it waits for what runs in the background.
            "usage" => {
                let usage = event.get("usage").filter(|v| v.is_object()).unwrap_or(event);
                if let Some((total, cached)) = additive_usage(usage) {
                    progress.record_usage(total, cached, None);
                }
                progress.idle = !progress.paused;
                progress.waiting()
            }
            "end" => {
                progress.session = text_of(&event["sessionId"]).or(progress.session.take());
                let window = model_usage_window(&event["modelUsage"], &progress.model);
                if let Some(window) = window {
                    progress.record_window(window);
                }
                if progress.last_usage.is_none_or(|u| u.context_tokens == 0) {
                    if let Some((total, cached)) = additive_usage(&event["usage"]) {
                        progress.record_usage(total, cached, window);
                    }
                }
                None
            }
            "error" => {
                progress.error = text_of(&event["message"]).or(Some("The turn failed.".to_owned()));
                None
            }
            _ => None,
        },
        // OpenCode tells each part once it is whole: a piece of text, a tool call that has ended, a model step's
        // tokens. Its answer is what it wrote after its last tool.
        ProviderId::OpenCode => {
            progress.session = text_of(&event["sessionID"]).or(progress.session.take());
            let part = &event["part"];
            match event["type"].as_str()? {
                "step_start" | "reasoning" => {
                    progress.idle = false;
                    Some("Thinking".to_owned())
                }
                // It has answered, and waits for what it left in the background before it goes on.
                "background_wait" => {
                    let jobs = event["jobs"].as_array().map(Vec::as_slice).unwrap_or_default();
                    progress.background = jobs
                        .iter()
                        .map(|job| {
                            let field = |key: &str| job[key].as_str().unwrap_or_default().to_owned();
                            let kind = if job["kind"] == "shell" { "local_bash".to_owned() } else { field("kind") };
                            (field("id"), kind, field("title"))
                        })
                        .collect();
                    progress.idle = true;
                    progress.waiting()
                }
                "text" => {
                    let text = part["text"].as_str().filter(|text| !text.trim().is_empty())?;
                    if progress.paused {
                        (progress.text, progress.paused) = (None, false);
                    }
                    progress.wrote(text);
                    progress.text = Some(match progress.text.take() {
                        Some(before) => format!("{before}\n\n{text}"),
                        None => text.to_owned(),
                    });
                    Some("Writing".to_owned())
                }
                "tool_use" => {
                    let (name, state) = (part["tool"].as_str().unwrap_or_default(), &part["state"]);
                    let input = &state["input"];
                    let doing = opencode_tool(name, input);
                    // OpenCode 1 names the call `callID`; OpenCode 2 gives it as the part's `id`.
                    let call = text_of(&part["callID"]).or_else(|| text_of(&part["id"]));
                    if call.is_none_or(|call| progress.logged.insert(call)) {
                        let failed = text_of(&state["error"]).unwrap_or_default();
                        if matches!(name, "shell" | "bash") {
                            progress.ran(&doing, input["command"].as_str().unwrap_or_default());
                            progress.printed(state["output"].as_str().filter(|output| !output.trim().is_empty()).unwrap_or(&failed));
                        } else if let Some(list) = todos(input).filter(|_| name.starts_with("todo")) {
                            progress.listed("", list);
                        } else {
                            progress.used(&doing, opencode_given(name, input), named_act(name).unwrap_or(StepAct::Other));
                            // A picture read is in OpenCode 2's metadata; a tool's attachments carry them too.
                            let mut pictures = pictures_in(&state["metadata"]["content"]);
                            pictures.extend(pictures_in(&state["attachments"]));
                            progress.saw(progress.did.len() - 1, pictures);
                            progress.printed(&failed);
                        }
                    }
                    progress.paused = true;
                    Some(doing)
                }
                // Its input count leaves out what the provider's cache served, which fills the context all the same.
                "step_finish" => {
                    let tokens = &part["tokens"];
                    let cached = tokens["cache"]["read"].as_u64().unwrap_or(0);
                    let total = tokens["input"].as_u64().unwrap_or(0) + cached + tokens["cache"]["write"].as_u64().unwrap_or(0);
                    if total > 0 {
                        progress.record_usage(total, cached, None);
                    }
                    None
                }
                "error" => {
                    progress.error = Some(opencode_error(&event["error"]));
                    None
                }
                _ => None,
            }
        }
    }
}

/// A to-do list a tool was given whole, as its `todos`: each task's title and where it is. None for a tool given none.
fn todos(input: &Value) -> Option<Vec<(String, Doing)>> {
    let list = input["todos"].as_array()?;
    Some(list.iter().filter_map(|item| Some((task_title(item)?, Doing::of(item["status"].as_str().unwrap_or_default())))).collect())
}

/// What kind of thing a tool does, by the name Claude Code or OpenCode gives it. None for any other.
fn named_act(name: &str) -> Option<StepAct> {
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
fn act_of(name: &str) -> StepAct {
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

/// What kind of thing one of Grok Build's tool calls does, by the kind it says it is.
fn grok_act(call: &Value) -> StepAct {
    match call["kind"].as_str().unwrap_or_default() {
        "execute" => StepAct::Run,
        "read" => StepAct::Read,
        "edit" | "delete" | "move" => StepAct::Edit,
        "search" => StepAct::Search,
        "fetch" => StepAct::Web,
        _ => StepAct::Other,
    }
}

/// Grok Build's tools differ from model to model, so a call is read by its kind and by what it was given.
fn grok_tool(call: &Value) -> String {
    let input = &call["rawInput"];
    let file = || ["path", "file_path", "target_file"].iter().map(|key| file_name(&input[*key])).find(|name| !name.is_empty());
    match call["kind"].as_str().unwrap_or_default() {
        "execute" => text_of(&input["description"]).unwrap_or_else(|| format!("Running {}", clip(input["command"].as_str().unwrap_or("a command"), 60))),
        "read" => format!("Reading {}", file().unwrap_or_else(|| "files".to_owned())),
        "edit" | "delete" | "move" => format!("Editing {}", file().unwrap_or_else(|| "files".to_owned())),
        "search" => "Searching the folder".to_owned(),
        "fetch" => "Searching the web".to_owned(),
        "think" => "Thinking".to_owned(),
        _ => format!("Using {}", text_of(&call["toolName"]).or(text_of(&call["title"])).unwrap_or_else(|| "a tool".to_owned())),
    }
}

/// The whole of what one of Claude Code's tools was given: the path, the search, the task.
fn claude_given(name: &str, input: &Value) -> Option<String> {
    let key = match name {
        "Read" | "Edit" | "Write" | "MultiEdit" => "file_path",
        "NotebookEdit" => "notebook_path",
        "Grep" | "Glob" => "pattern",
        "WebSearch" => "query",
        "WebFetch" => "url",
        "Task" | "Agent" => "prompt",
        _ => return given(input),
    };
    text_of(&input[key])
}

fn claude_tool(name: &str, input: &Value) -> String {
    match name {
        "Bash" | "PowerShell" => {
            text_of(&input["description"]).unwrap_or_else(|| format!("Running {}", clip(input["command"].as_str().unwrap_or_default(), 60)))
        }
        "Read" => format!("Reading {}", file_name(&input["file_path"])),
        "Edit" | "Write" | "MultiEdit" => format!("Editing {}", file_name(&input["file_path"])),
        "NotebookEdit" => format!("Editing {}", file_name(&input["notebook_path"])),
        "Grep" | "Glob" => "Searching the folder".to_owned(),
        "WebSearch" | "WebFetch" => "Searching the web".to_owned(),
        "Task" | "Agent" => text_of(&input["description"]).unwrap_or_else(|| "Working with a sub-agent".to_owned()),
        _ => format!("Using {name}"),
    }
}

/// The CLIs running now, each in its own process group, so a stopped turn takes what it started with it.
static RUNNING: Mutex<Vec<u32>> = Mutex::new(Vec::new());

struct Running(Option<u32>);

impl Running {
    fn of(child: &tokio::process::Child) -> Running {
        let id = child.id();
        if let Some(id) = id {
            RUNNING.lock().unwrap_or_else(|poisoned| poisoned.into_inner()).push(id);
        }
        Running(id)
    }

    /// The CLI ended by itself: nothing is left to stop.
    fn ended(mut self) {
        self.forget();
    }

    fn forget(&mut self) -> Option<u32> {
        let id = self.0.take()?;
        RUNNING.lock().unwrap_or_else(|poisoned| poisoned.into_inner()).retain(|running| *running != id);
        Some(id)
    }
}

impl Drop for Running {
    fn drop(&mut self) {
        if let Some(id) = self.forget() {
            stop_group(id);
        }
    }
}

#[cfg(target_os = "linux")]
fn process_parents() -> Vec<(u32, u32)> {
    let Ok(entries) = std::fs::read_dir("/proc") else { return Vec::new() };
    let mut pairs = Vec::with_capacity(128);
    let mut path = String::with_capacity(32);
    for entry in entries.flatten() {
        let name = entry.file_name();
        let Some(pid) = name.to_str().and_then(|s| s.parse::<u32>().ok()) else { continue };
        path.clear();
        path.push_str("/proc/");
        path.push_str(name.to_str().unwrap_or_default());
        path.push_str("/stat");
        let Ok(stat) = std::fs::read_to_string(&path) else { continue };
        let Some(end_comm) = stat.rfind(')') else { continue };
        let mut fields = stat[end_comm + 1..].split_whitespace();
        let _state = fields.next();
        if let Some(ppid) = fields.next().and_then(|field| field.parse::<u32>().ok()) {
            pairs.push((pid, ppid));
        }
    }
    pairs
}

#[cfg(all(unix, not(target_os = "linux")))]
fn process_parents() -> Vec<(u32, u32)> {
    let bin = if Path::new("/bin/ps").exists() { "/bin/ps" } else { "ps" };
    let Ok(output) = std::process::Command::new(bin).args(["-eo", "pid=,ppid="]).output() else { return Vec::new() };
    String::from_utf8_lossy(&output.stdout)
        .lines()
        .filter_map(|line| {
            let mut parts = line.split_whitespace();
            Some((parts.next()?.parse().ok()?, parts.next()?.parse().ok()?))
        })
        .collect()
}

fn stop_groups(roots: &[u32]) {
    if roots.is_empty() {
        return;
    }
    #[cfg(unix)]
    {
        // Some CLIs (such as Codex unified_exec) spawn shell children in new sessions, so killpg alone
        // misses them. Walk the process tree once for all roots, then signal both descendants and each process group.
        let pairs = process_parents();
        let mut seen: HashSet<u32> = roots.iter().copied().collect();
        let mut queue: Vec<u32> = roots.to_vec();
        let mut descendants = Vec::new();
        while let Some(parent) = queue.pop() {
            for &(child, ppid) in &pairs {
                if ppid == parent && seen.insert(child) {
                    descendants.push(child);
                    queue.push(child);
                }
            }
        }
        // SAFETY: `kill` / `killpg` only send SIGKILL to the CLI process groups and their descendants.
        unsafe {
            for child in descendants {
                libc::kill(child as libc::pid_t, libc::SIGKILL);
            }
            for &id in roots {
                libc::killpg(id as libc::pid_t, libc::SIGKILL);
                libc::kill(id as libc::pid_t, libc::SIGKILL);
            }
        }
    }
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        let mut command = std::process::Command::new("taskkill");
        command.args(["/F", "/T"]);
        for &id in roots {
            command.arg("/PID").arg(id.to_string());
        }
        let _ = command.creation_flags(CREATE_NO_WINDOW).stdout(Stdio::null()).stderr(Stdio::null()).status();
    }
    #[cfg(not(any(unix, windows)))]
    let _ = roots;
}

fn stop_group(id: u32) {
    stop_groups(&[id]);
}

/// Stops every CLI still running, and the local models' programs (`Process`). Called as the engine exits.
pub fn stop_all() {
    let ids = std::mem::take(&mut *RUNNING.lock().unwrap_or_else(|poisoned| poisoned.into_inner()));
    stop_groups(&ids);
}

/// A program `local.rs` runs for the local models: `curl`, `tar`, or a model's server. It starts with none of the
/// person's environment but `env`, in a process group of its own, and is stopped with everything it started when it
/// is dropped, or as the engine exits (`stop_all`).
pub struct Process {
    pub child: tokio::process::Child,
    running: Running,
}

/// Starts one of the local models' programs (`Process`).
pub fn start_process(program: &Path, arguments: &[OsString], env: &[(String, OsString)], folder: Option<&Path>, output: Stdio, errors: Stdio) -> std::io::Result<Process> {
    let mut command = Command::new(program);
    command.args(arguments).env_clear().envs(env.iter().map(|(key, value)| (key, value))).stdin(Stdio::null()).stdout(output).stderr(errors).kill_on_drop(true);
    if let Some(folder) = folder {
        command.current_dir(folder);
    }
    #[cfg(unix)]
    command.process_group(0);
    #[cfg(windows)]
    command.creation_flags(0x0800_0000);
    let child = command.spawn()?;
    let running = Running::of(&child);
    Ok(Process { child, running })
}

impl Process {
    pub fn id(&self) -> Option<u32> {
        self.running.0
    }

    /// It ended by itself, and what it started with it: nothing is left to stop.
    pub fn ended(mut self) {
        self.running.forget();
    }

    /// Asks it to stop, as a terminal's Ctrl+C would, gives it `grace` to do so, then stops whatever is left of it.
    pub async fn stop(mut self, grace: Duration) {
        #[cfg(unix)]
        if let Some(id) = self.running.0 {
            // SAFETY: signals only the process group this program was started in.
            unsafe {
                libc::killpg(id as libc::pid_t, libc::SIGTERM);
            }
        }
        #[cfg(not(unix))]
        let _ = grace;
        #[cfg(unix)]
        let _ = tokio::time::timeout(grace, self.child.wait()).await;
        // Dropped, it stops the rest of its group and its descendants.
    }
}

/// The command line of a process of this computer, to tell whether one a previous run of the engine left behind is
/// a server of its own. None when it is not running or cannot be asked.
pub fn command_line(id: u32) -> Option<String> {
    #[cfg(unix)]
    {
        let bin = if Path::new("/bin/ps").exists() { "/bin/ps" } else { "ps" };
        let output = std::process::Command::new(bin).args(["-o", "command=", "-p", &id.to_string()]).stdin(Stdio::null()).stderr(Stdio::null()).output().ok()?;
        let line = String::from_utf8_lossy(&output.stdout).trim().to_owned();
        (output.status.success() && !line.is_empty()).then_some(line)
    }
    #[cfg(not(unix))]
    {
        let _ = id;
        None
    }
}

/// Stops a process another run of the engine started, with its group and everything it started.
pub fn stop_left(id: u32) {
    stop_group(id);
}

/// How often Grok Build sends a call again that was answered "too many requests": as often as any other failed call.
const GROK_RATE_LIMIT_ATTEMPTS: u64 = 15;
/// The variable Grok Build reads settings from, laid over its own files.
const GROK_CONFIG: &str = "GROK_CONFIG";

/// What Grok Build is told to lay over its settings. By itself it ends a turn at the second "too many requests" in
/// a row, and an account is allowed few calls a second: agents started together get that answer at once, and lose
/// their turns to it. Told how often to try, it waits and goes on. `own` is what the person's environment already
/// lays over, which stays as they set it.
fn grok_config(own: Option<&str>) -> String {
    let mut config = own.and_then(|own| serde_json::from_str::<Value>(own).ok()).filter(Value::is_object).unwrap_or_else(|| json!({}));
    if !config["models"].is_object() {
        config["models"] = json!({});
    }
    if config["models"].get("rate_limit_retry_threshold").is_none() {
        config["models"]["rate_limit_retry_threshold"] = json!(GROK_RATE_LIMIT_ATTEMPTS);
    }
    config.to_string()
}

/// A CLI's command for a turn, with what the CLI is told beside its arguments.
/// Whether the sandbox starts a program, with `arguments` as a turn's sandbox gives them. A Mac without it, or one that
/// does not know a rule of its profile, gets a plain error naming the sandbox, and the turn does not run at all.
async fn sandbox_starts(program: &Path, arguments: Vec<std::ffi::OsString>) -> Result<(), String> {
    let lead = "OpenCode's sandbox could not start on this Mac, so the turn did not run";
    match Command::new(program).args(arguments).stdin(Stdio::null()).stdout(Stdio::null()).output().await {
        Ok(output) if output.status.success() => Ok(()),
        Ok(output) => {
            let said = String::from_utf8_lossy(&output.stderr);
            let said = said.lines().next().unwrap_or("").trim().trim_start_matches("sandbox-exec:").trim();
            Err(if said.is_empty() { format!("{lead}.") } else { format!("{lead}: {said}.") })
        }
        Err(error) => Err(format!("{lead}: {} could not be run ({error}).", program.display())),
    }
}

fn turn_command(paths: &Paths, program: &Path, provider: ProviderId) -> Command {
    let mut command = paths.command(program);
    if provider == ProviderId::Grok {
        command.env(GROK_CONFIG, grok_config(std::env::var(GROK_CONFIG).ok().as_deref()));
    }
    command
}

/// Maximum bytes retained from a CLI's stderr stream (only the tail is ever surfaced in error diagnostics).
const STDERR_TAIL_BYTES: usize = 16 * 1024;
/// Maximum ready steps coalesced into one `Heard::Did` batch while additional buffered stdout bytes await reading.
const MAX_STEP_BATCH: usize = 64;
/// Read buffer size for CLI stdout JSONL streams (reduces `read()` syscalls on verbose streams).
const STDOUT_BUF_BYTES: usize = 128 * 1024;

async fn read_stderr_tail<R: tokio::io::AsyncRead + Unpin>(mut reader: R) -> String {
    let mut ring = Vec::with_capacity(4096);
    let mut chunk = [0u8; 4096];
    loop {
        match reader.read(&mut chunk).await {
            Ok(0) | Err(_) => break,
            Ok(n) => {
                if n >= STDERR_TAIL_BYTES {
                    ring.clear();
                    ring.extend_from_slice(&chunk[n - STDERR_TAIL_BYTES..n]);
                } else {
                    if ring.len() + n > STDERR_TAIL_BYTES {
                        let drop_n = ring.len() + n - STDERR_TAIL_BYTES;
                        ring.drain(..drop_n);
                    }
                    ring.extend_from_slice(&chunk[..n]);
                }
            }
        }
    }
    String::from_utf8_lossy(&ring).into_owned()
}

#[inline]
fn trim_ascii_bytes(mut bytes: &[u8]) -> &[u8] {
    while let Some((&b, rest)) = bytes.split_first() {
        if b.is_ascii_whitespace() {
            bytes = rest;
        } else {
            break;
        }
    }
    while let Some((&b, rest)) = bytes.split_last() {
        if b.is_ascii_whitespace() {
            bytes = rest;
        } else {
            break;
        }
    }
    bytes
}

#[inline]
fn contains_bytes(haystack: &[u8], needle: &[u8]) -> bool {
    if needle.is_empty() || needle.len() > haystack.len() {
        return false;
    }
    let first = needle[0];
    let limit = haystack.len() - needle.len();
    let mut i = 0;
    while i <= limit {
        if haystack[i] == first && &haystack[i..i + needle.len()] == needle {
            return true;
        }
        i += 1;
    }
    false
}

/// Fast-skips Claude Code `user` lines (often 20–500 KiB file-read `tool_result` JSON) directly on raw bytes before
/// UTF-8 validation or `serde_json::Value` DOM construction when no Bash/PowerShell command output, no number of
/// a task just added, and no picture a tool may have looked at (`Progress::looking`) is pending.
/// Handles both `"type":"user"` at the start of the object and at the end (e.g. alphabetically sorted JSON).
#[inline]
fn is_skippable_claude_user_bytes(trimmed: &[u8], commands_empty: bool, check_replay: bool) -> bool {
    if !commands_empty || trimmed.len() < 16 || trimmed[0] != b'{' || *trimmed.last().unwrap_or(&0) != b'}' {
        return false;
    }
    let head = &trimmed[1..trimmed.len().min(96)];
    let head_trimmed = trim_ascii_bytes(head);
    let is_user_head = head_trimmed.starts_with(br#""type":"user""#) || head_trimmed.starts_with(br#""type": "user""#);
    let is_user_tail = if is_user_head {
        false
    } else {
        let tail_start = trimmed.len().saturating_sub(32);
        let tail = &trimmed[tail_start..];
        (tail.ends_with(br#","type":"user"}"#) || tail.ends_with(br#", "type": "user"}"#))
            && !head_trimmed.starts_with(br#""type":"assistant""#)
            && !head_trimmed.starts_with(br#""type":"result""#)
            && !head_trimmed.starts_with(br#""type":"system""#)
    };
    if !is_user_head && !is_user_tail {
        return false;
    }
    if check_replay && contains_bytes(trimmed, br#""isReplay":true"#) {
        return false;
    }
    true
}

/// What an agent is doing, said only as the kind of work: thinking, writing, working with its tools, or waiting for
/// what it left in the background. Which tool and on what is in its log.
fn gist(doing: String) -> String {
    match doing.as_str() {
        "Thinking" | "Writing" => doing,
        _ if doing.starts_with("Waiting for") => doing,
        _ => "Working".to_owned(),
    }
}

/// Runs one turn to its end. `heard` gets what the agent is doing as it goes, batched things it did, and what its CLI
/// says of its limits.
pub async fn run(paths: &Paths, turn: Turn<'_>, mut heard: impl FnMut(Heard)) -> Result<Reply, String> {
    let started = std::time::Instant::now();
    let facts = facts(turn.provider);
    let program = paths.find(facts.cli).ok_or_else(|| format!("{} is not installed on this computer.", facts.name))?;
    if !turn.folder.is_dir() {
        return Err(format!("The folder {} is not there.", turn.folder.display()));
    }
    // A model of this computer's is served for the turn, and kept running until it ends (`local.rs`).
    let lease = match crate::local::named(turn.model).filter(|_| turn.provider == ProviderId::OpenCode) {
        Some(id) => {
            let local = crate::local::shared().ok_or("Local models are not set up.")?;
            Some(local.lease(id, |note: &str| heard(Heard::Doing(note.to_owned()))).await?)
        }
        None => None,
    };
    let (arguments, stdin_payload) = arguments(&turn)?;
    // An OpenCode turn on a Mac that is not on Full access runs in a sandbox made for it, which lasts as long as the turn.
    let sandbox = match turn.sandbox.filter(|_| crate::sandbox::applies(turn.provider, turn.access)) {
        Some(bounds) => {
            let confined = crate::sandbox::Turn {
                program: &program,
                access: turn.access,
                folder: turn.folder,
                extra_folders: turn.extra_folders,
                model_port: lease.as_ref().map(|lease| lease.port),
                bridge_port: turn.bridge.map(|bridge| bridge.port),
            };
            let sandbox = crate::sandbox::Sandbox::new(bounds, &confined, &home())?;
            sandbox_starts(Path::new(crate::sandbox::PROGRAM), sandbox.arguments(Path::new("/usr/bin/true"))).await?;
            Some(sandbox)
        }
        None => None,
    };
    let mut command = match &sandbox {
        Some(sandbox) => {
            let mut command = paths.command(Path::new(crate::sandbox::PROGRAM));
            command.args(sandbox.arguments(&program)).env("OPENCODE_DISABLE_AUTOUPDATE", "1").env("TMPDIR", sandbox.tmp());
            command
        }
        None => turn_command(paths, &program, turn.provider),
    };
    command.args(arguments).current_dir(turn.folder);
    if let Some(bounds) = turn.sandbox.filter(|_| crate::sandbox::private(turn.provider, turn.model)) {
        command.envs(crate::sandbox::private_folders(bounds.data, &home())?);
    }
    // A sandboxed turn on a local model is handed no keys or tokens from the engine's environment: it signs in nowhere.
    if sandbox.is_some() && lease.is_some() {
        for name in crate::sandbox::secret_variables() {
            command.env_remove(name);
        }
    }
    if turn.provider == ProviderId::OpenCode {
        let own = std::env::var(OPENCODE_CONFIG_CONTENT).ok();
        if let Some(config) = opencode_config(&turn, OPENCODE_V1.load(Ordering::Relaxed), own.as_deref(), lease.as_ref())? {
            command.env(OPENCODE_CONFIG_CONTENT, config);
        }
        // On a local model OpenCode asks nothing of anyone: not even the list of models it would otherwise fetch.
        if lease.is_some() {
            command.env("OPENCODE_DISABLE_MODELS_FETCH", "1");
        }
    }
    if let Some(bridge) = turn.bridge {
        command
            .env(crate::mcp::ENV_PORT, bridge.port.to_string())
            .env(crate::mcp::ENV_TOKEN, bridge.token)
            .env(crate::mcp::ENV_TOOLS, if bridge.lead { "lead" } else { "dm" });
    } else {
        command
            .env_remove(crate::mcp::ENV_PORT)
            .env_remove(crate::mcp::ENV_TOKEN)
            .env_remove(crate::mcp::ENV_TOOLS);
    }
    // A CLI that asks the person through a hook is told the turn's door, where the hook asks (`ask.rs`).
    let asks = asks_person(&turn);
    let (hooked_to, mut hooked) = mpsc::unbounded_channel::<Heard>();
    let door = if asks && turn.provider == ProviderId::Codex { Some(crate::ask::Door::open(hooked_to).await?) } else { None };
    match &door {
        Some(door) => command.env(crate::ask::ENV, door.told()),
        None => command.env_remove(crate::ask::ENV),
    };
    if stdin_payload.is_some() {
        command.stdin(Stdio::piped());
    }
    #[cfg(unix)]
    command.process_group(0);
    let mut child = command.spawn().map_err(|error| format!("{} could not be started: {error}.", facts.name))?;
    let running = Running::of(&child);

    // Feed stdin concurrently so large payloads (e.g. pasted screenshots) can never deadlock against child stdout/stderr.
    // A turn that is written to as it runs keeps reading until it is written to no more.
    let live = turn.live.filter(|_| Steering::takes(turn.provider));
    let mut written = live.map(Steering::open);
    // Claude Code asks the person on its output, and reads the answers too, until it has answered itself.
    let asks = asks && turn.provider == ProviderId::Claude;
    let (answers_to, mut answers) = mpsc::unbounded_channel::<String>();
    let mut answers_to = asks.then_some(answers_to);
    let stdin_task = match (child.stdin.take(), stdin_payload) {
        (Some(mut stdin), Some(payload)) => Some(tokio::spawn(async move {
            let mut reading = stdin.write_all(payload.as_bytes()).await.is_ok();
            let mut answered = true;
            while reading {
                let line = tokio::select! {
                    line = async { written.as_mut().expect("checked").recv().await }, if written.is_some() => line,
                    line = answers.recv(), if answered => {
                        // No more answers: one that is written to still reads what the person writes.
                        if line.is_none() && written.is_some() {
                            answered = false;
                            continue;
                        }
                        line
                    }
                    else => None,
                };
                let Some(line) = line else { break };
                reading = stdin.write_all(line.as_bytes()).await.is_ok() && stdin.flush().await.is_ok();
            }
            let _ = stdin.shutdown().await;
        })),
        _ => None,
    };
    let complaints = tokio::spawn(read_stderr_tail(child.stderr.take().expect("stderr is piped")));

    let mut progress =
        Progress { folder: turn.folder.to_owned(), model: turn.model.to_owned(), tasks: remembered_tasks(turn.session), ..Progress::default() };
    let mut reader = BufReader::with_capacity(STDOUT_BUF_BYTES, child.stdout.take().expect("stdout is piped"));
    let mut line_buf: Vec<u8> = Vec::with_capacity(4096);
    let mut pending_did: Vec<Did> = Vec::new();
    let mut last_doing: Option<String> = None;
    // Whether an answer of this turn was told by itself already (`Turn::apart`).
    let mut said_apart = false;

    // Whether the line being read is read whole: one a hook's question came in the middle of is read on.
    let mut whole = true;
    loop {
        if whole {
            line_buf.clear();
        }
        let line = tokio::select! {
            line = reader.read_until(b'\n', &mut line_buf) => line,
            Some(asked) = hooked.recv(), if door.is_some() => {
                heard(asked);
                whole = false;
                continue;
            }
        };
        whole = true;
        if matches!(line, Ok(0) | Err(_)) {
            break;
        }
        let trimmed = trim_ascii_bytes(&line_buf);
        if trimmed.first() != Some(&b'{') {
            continue;
        }
        if turn.provider == ProviderId::Claude && is_skippable_claude_user_bytes(
            trimmed,
            progress.commands.is_empty() && progress.tasks.adding.is_empty() && progress.looking.is_empty(),
            live.is_some(),
        ) {
            continue;
        }
        let Ok(event) = serde_json::from_slice::<Value>(trimmed) else { continue };
        if live.is_some_and(|live| live.hears(&event)) {
            continue;
        }
        if asks {
            match event["type"].as_str() {
                Some("control_request") => {
                    let Some(to) = &answers_to else { continue };
                    match Asked::read(&event, to.downgrade()) {
                        Some(asked) => heard(Heard::Asks(asked)),
                        // A question of another kind is one Umbratic has no answer to, and says so: the CLI does not wait.
                        None => {
                            let refused = json!({"type": "control_response", "response": {"subtype": "error", "request_id": event["request_id"], "error": "Umbratic does not answer this."}});
                            let _ = to.send(format!("{refused}\n"));
                        }
                    }
                    continue;
                }
                Some("control_cancel_request") => {
                    if let Some(id) = event["request_id"].as_str() {
                        heard(Heard::Unasked(id.to_owned()));
                    }
                    continue;
                }
                // One that is not written to as it runs has answered: it reads no more, and ends.
                Some("result") if live.is_none() => answers_to = None,
                _ => {}
            }
        }
        if let Some(doing) = read(turn.provider, &event, &mut progress).map(gist) {
            if last_doing.as_deref() != Some(doing.as_str()) {
                last_doing = Some(doing.clone());
                heard(Heard::Doing(doing));
            }
        }
        let ready = progress.ready();
        if !ready.is_empty() {
            pending_did.extend(ready);
        }
        // An answer the turn goes on after is told now, after the steps that led to it. The newest one is kept for
        // the reply unless the CLI reads on, for a command it left in the background: then nothing may follow it
        // for a long while, and the person reads it meanwhile.
        if turn.apart {
            let said = progress.apart(live.is_some_and(Steering::reads_on));
            if !said.is_empty() {
                if !pending_did.is_empty() {
                    heard(Heard::Did(std::mem::take(&mut pending_did)));
                }
                for answer in said {
                    heard(Heard::Said(answer));
                }
                said_apart = true;
            }
        }
        // Flush immediately when no additional bytes are already buffered (0ms live latency) or when batch hits cap.
        if !pending_did.is_empty() && (reader.buffer().is_empty() || pending_did.len() >= MAX_STEP_BATCH) {
            heard(Heard::Did(std::mem::take(&mut pending_did)));
        }
        if let Some(limits) = progress.limits.take() {
            heard(Heard::Limits(limits));
        }
        if let Some(usage) = progress.usage.take() {
            heard(Heard::Usage(usage));
        }
    }
    let rest = progress.rest();
    remember_tasks(progress.session.as_deref().or(turn.session), std::mem::take(&mut progress.tasks));
    if !rest.is_empty() {
        pending_did.extend(rest);
    }
    if !pending_did.is_empty() {
        heard(Heard::Did(pending_did));
    }
    if let Some(live) = live {
        live.close();
    }
    drop(answers_to);
    drop(door);
    if let Some(task) = stdin_task {
        let _ = task.await;
    }
    let status = child.wait().await.map_err(|error| format!("{} stopped unexpectedly: {error}.", facts.name))?;
    running.ended();
    // What the model's server said of its speed is read before the server is let go.
    let speed = lease.as_ref().and_then(crate::local::Lease::speed);
    drop(lease);
    let complaints = strip_ansi(&complaints.await.unwrap_or_default());
    crate::log_debug!(
        "providers",
        "turn finished: provider={} exit={:?} elapsed_ms={}",
        turn.provider.as_str(),
        status.code(),
        started.elapsed().as_millis()
    );

    if let Some(error) = progress.error {
        return Err(format!("{} could not finish its turn: {}", facts.name, clip_end(&error)));
    }
    // OpenCode can write part of an answer and still end in failure: its exit code says which.
    if turn.provider == ProviderId::OpenCode && !status.success() {
        return Err(format!("{} could not finish its turn: {}", facts.name, clip_end(&complaints)));
    }
    // With its answers told apart, the reply is the one not told yet; with all of them told, it is nothing more.
    if turn.apart && (said_apart || !progress.answers.is_empty()) {
        return Ok(Reply { text: progress.answers.join("\n\n"), session: progress.session, speed });
    }
    match progress.text {
        Some(text) if !text.trim().is_empty() => Ok(Reply { text: text.trim().to_owned(), session: progress.session, speed }),
        _ if status.success() => Err(format!("{} ended its turn without an answer.", facts.name)),
        _ => Err(format!("{} could not run: {}", facts.name, clip_end(&complaints))),
    }
}

const COMPACT_TIMEOUT: Duration = Duration::from_secs(120);

/// Compacts a saved CLI session using the CLI's own compaction mechanism (Claude `/compact`, Codex app-server
/// `thread/compact/start`, Grok `/compact`), or summarizes into a clean handoff for Antigravity which does not
/// accept slash commands in `stream-json`.
pub async fn compact(
    paths: &Paths,
    provider: ProviderId,
    model: &str,
    effort: &str,
    access: Access,
    folder: &Path,
    session: &str,
    sandbox: Option<crate::sandbox::Bounds<'_>>,
) -> Result<CompactReply, String> {
    let facts = facts(provider);
    let program = paths.find(facts.cli).ok_or_else(|| format!("{} is not installed on this computer.", facts.name))?;
    if !folder.is_dir() {
        return Err(format!("The folder {} is not there.", folder.display()));
    }
    match provider {
        ProviderId::Claude | ProviderId::Grok => {
            let turn = Turn { provider, model, effort, fast: false, access, folder, extra_folders: &[], session: Some(session), prompt: "/compact", images: &[], browser: None, browser_mcp_config: None, bridge: None, live: None, teammates: false, system: None, apart: false, asks: false, sandbox: None };
            let (arguments, stdin_payload) = arguments(&turn)?;
            let mut command = turn_command(paths, &program, provider);
            command
                .args(arguments)
                .current_dir(folder)
                .env_remove(crate::mcp::ENV_PORT)
                .env_remove(crate::mcp::ENV_TOKEN)
                .env_remove(crate::mcp::ENV_TOOLS);
            if stdin_payload.is_some() {
                command.stdin(Stdio::piped());
            }
            #[cfg(unix)]
            command.process_group(0);
            let mut child = command.spawn().map_err(|error| format!("{} could not start compaction: {error}.", facts.name))?;
            let running = Running::of(&child);
            let stdin_task = match (child.stdin.take(), stdin_payload) {
                (Some(mut stdin), Some(payload)) => Some(tokio::spawn(async move {
                    let _ = stdin.write_all(payload.as_bytes()).await;
                    let _ = stdin.shutdown().await;
                })),
                _ => None,
            };
            let complaints = tokio::spawn(read_stderr_tail(child.stderr.take().expect("stderr is piped")));
            let mut progress = Progress { folder: folder.to_owned(), model: model.to_owned(), ..Progress::default() };
            let mut reader = BufReader::with_capacity(STDOUT_BUF_BYTES, child.stdout.take().expect("stdout is piped"));
            let mut line = String::with_capacity(2048);
            let drain = async {
                loop {
                    line.clear();
                    match reader.read_line(&mut line).await {
                        Ok(0) | Err(_) => break,
                        Ok(_) => {}
                    }
                    let trimmed = line.trim();
                    if !trimmed.starts_with('{') {
                        continue;
                    }
                    let Ok(event) = serde_json::from_str::<Value>(trimmed) else { continue };
                    read(provider, &event, &mut progress);
                }
            };
            tokio::time::timeout(COMPACT_TIMEOUT, drain).await.map_err(|_| format!("{} took too long to compact.", facts.name))?;
            if let Some(task) = stdin_task {
                let _ = task.await;
            }
            let status = child.wait().await.map_err(|error| format!("{} stopped while compacting: {error}.", facts.name))?;
            running.ended();
            let complaints = complaints.await.unwrap_or_default();
            if let Some(error) = progress.error {
                return Err(format!("{} could not compact: {}", facts.name, clip_end(&error)));
            }
            if !status.success() {
                return Err(format!("{} could not compact: {}", facts.name, clip_end(&complaints)));
            }
            Ok(CompactReply {
                session: progress.session.or_else(|| Some(session.to_owned())),
                usage: progress.last_usage,
                handoff: None,
            })
        }
        ProviderId::Codex => {
            let client = json!({"name": "umbratic", "title": "Umbratic", "version": env!("CARGO_PKG_VERSION")});
            let mut command = paths.command(&program);
            command.args(["app-server"]).current_dir(folder).stdin(Stdio::piped()).stderr(Stdio::null());
            #[cfg(unix)]
            command.process_group(0);
            let mut child = command.spawn().map_err(|error| format!("Codex could not start compaction: {error}."))?;
            let running = Running::of(&child);
            let (Some(mut stdin), Some(stdout)) = (child.stdin.take(), child.stdout.take()) else {
                return Err("Codex could not open compaction channel.".to_owned());
            };
            let mut lines = BufReader::new(stdout).lines();
            let requests = [
                json!({"method": "initialize", "id": 0, "params": {"clientInfo": client}}),
                json!({"method": "initialized", "params": {}}),
                json!({"method": "thread/resume", "id": 1, "params": {"threadId": session}}),
                json!({"method": "thread/compact/start", "id": 2, "params": {"threadId": session}}),
            ];
            let talk = async {
                for request in &requests {
                    stdin.write_all(format!("{request}\n").as_bytes()).await.map_err(|e| e.to_string())?;
                    if let Some(id) = request.get("id").filter(|v| !v.is_null()) {
                        loop {
                            let line = lines.next_line().await.map_err(|e| e.to_string())?.ok_or_else(|| "Codex closed before compacting.".to_owned())?;
                            let Ok(reply) = serde_json::from_str::<Value>(&line) else { continue };
                            if reply.get("id") == Some(id) {
                                if let Some(err) = reply.get("error").filter(|v| !v.is_null()) {
                                    let msg = err["message"].as_str().unwrap_or("compaction failed");
                                    return Err(format!("Codex could not compact: {msg}"));
                                }
                                break;
                            }
                        }
                    }
                }
                // Wait for compaction turn completion notification.
                while let Some(line) = lines.next_line().await.map_err(|e| e.to_string())? {
                    let Ok(msg) = serde_json::from_str::<Value>(&line) else { continue };
                    let method = msg["method"].as_str().unwrap_or_default();
                    if method == "turn/completed" || (method == "item/completed" && msg["params"]["item"]["type"].as_str() == Some("contextCompaction")) {
                        break;
                    }
                    if method == "error" || method == "turn/failed" {
                        let text = msg["params"]["error"]["message"].as_str().or(msg["params"]["message"].as_str()).unwrap_or("compaction failed");
                        return Err(format!("Codex could not compact: {text}"));
                    }
                }
                Ok::<(), String>(())
            };
            let result = tokio::time::timeout(COMPACT_TIMEOUT, talk)
                .await
                .map_err(|_| "Codex took too long to compact.".to_owned())?;
            drop(stdin);
            drop(running);
            result?;
            Ok(CompactReply { session: Some(session.to_owned()), usage: None, handoff: None })
        }
        // Neither Antigravity nor OpenCode takes `/compact` in a headless turn.
        ProviderId::Antigravity | ProviderId::OpenCode => {
            // Antigravity does not accept `/compact` inside stream-json: summarize the current session read-only and
            // start a clean session carrying that summary forward on the next turn.
            let prompt = "Summarize this conversation compactly so a fresh session can continue seamlessly: list the goal, key decisions, files changed, and any open work. Be concise and factual. Do not edit files or run commands.";
            let turn = Turn { provider, model, effort, fast: false, access: Access::Read, folder, extra_folders: &[], session: Some(session), prompt, images: &[], browser: None, browser_mcp_config: None, bridge: None, live: None, teammates: false, system: None, apart: false, asks: false, sandbox };
            let reply = run(paths, turn, |_| {}).await?;
            let approx = (reply.text.chars().count() as u64 / 4).max(1);
            Ok(CompactReply {
                session: None,
                usage: Some(TurnUsage { context_tokens: approx, cached_tokens: 0, context_window: None }),
                handoff: Some(reply.text),
            })
        }
    }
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

/// The end of what a CLI complained about: the last lines say what went wrong.
fn clip_end(text: &str) -> String {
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

/// Whether the OpenCode installed is OpenCode 1 (`opencode-ai`), which takes some things differently from OpenCode 2
/// (`@opencode/cli`), the one its installer now puts in place. As it last said its version; OpenCode 2 until then.
static OPENCODE_V1: AtomicBool = AtomicBool::new(false);

/// The variable OpenCode reads a configuration from, laid over the person's own files for one run.
const OPENCODE_CONFIG_CONTENT: &str = "OPENCODE_CONFIG_CONTENT";

/// Whether `opencode --version` says OpenCode 1: OpenCode 2 prints "opencode v2.5.1", OpenCode 1 the bare "1.19.6".
fn opencode_v1_said(text: &str) -> bool {
    let clean = strip_ansi(text);
    let line = clean.lines().map(str::trim).find(|line| !line.is_empty()).unwrap_or_default();
    version_in(line).and_then(|version| version.split('.').next()?.parse::<u64>().ok()).is_some_and(|major| major < 2)
}

/// Asks OpenCode which one it is, and keeps the answer for its turns.
async fn opencode_version(paths: &Paths, program: &Path) -> bool {
    if let Some((_, text)) = paths.output(program, &["--version"], QUICK).await {
        OPENCODE_V1.store(opencode_v1_said(&text), Ordering::Relaxed);
    }
    OPENCODE_V1.load(Ordering::Relaxed)
}

/// The models OpenCode lists, when it lists any, and whether a provider of the person's is connected in it: without
/// one it still runs its maker's free hosted models. Without `--standalone`, OpenCode 2 starts a background service
/// for a command and leaves it running; OpenCode 1 has no such service and no such flag. `opencode models` gives the
/// ids alone: OpenCode 2 tells the efforts each takes (its variants) and its context to a program asking its server,
/// OpenCode 1 under each id with `--verbose`.
async fn opencode_models(paths: &Paths, program: &Path) -> Option<(Vec<Model>, bool)> {
    if opencode_version(paths, program).await {
        let (succeeded, text) = paths.output(program, &["models", "--verbose"], QUICK).await?;
        let models: Vec<Model> = opencode_listed(&text).iter().map(|(id, said)| opencode_model(id, said.as_ref())).collect();
        let own = opencode_own(&models, &[]);
        return (succeeded && !models.is_empty()).then_some((models, own));
    }
    let (listed, connected, told) = tokio::join!(
        paths.output(program, &["models", "--standalone"], QUICK),
        paths.output(program, &["auth", "list", "--format", "json", "--standalone"], QUICK),
        paths.output(program, &["api", "GET", "/api/model", "--standalone"], QUICK),
    );
    let (succeeded, text) = listed?;
    let told = told.and_then(|(_, text)| serde_json::from_str::<Value>(text.trim()).ok());
    let told: &[Value] = told.as_ref().and_then(|said| said.as_array().or(said["data"].as_array()).or(said["items"].as_array())).map_or(&[], Vec::as_slice);
    let said = |id: &str| told.iter().find(|model| model["providerID"].as_str().zip(model["id"].as_str()).is_some_and(|(provider, model)| id.strip_prefix(provider).and_then(|rest| rest.strip_prefix('/')) == Some(model)));
    let models: Vec<Model> = opencode_listed(&text).iter().map(|(id, _)| opencode_model(id, said(id))).collect();
    let connected = connected.map(|(_, text)| opencode_connections(&text)).unwrap_or_default();
    let own = opencode_own(&models, &connected);
    (succeeded && !models.is_empty()).then_some((models, own))
}

/// The `provider/model` lines of `opencode models`, each with the JSON OpenCode 1's `--verbose` prints under it.
fn opencode_listed(text: &str) -> Vec<(String, Option<Value>)> {
    let clean = strip_ansi(text);
    let mut listed: Vec<(String, Option<Value>)> = Vec::new();
    let mut said: Option<String> = None;
    for line in clean.lines() {
        if let Some(block) = &mut said {
            block.push_str(line);
            block.push('\n');
            if line.trim_end() == "}" {
                let value = serde_json::from_str::<Value>(block).ok();
                if let Some(last) = listed.last_mut() {
                    last.1 = value;
                }
                said = None;
            }
            continue;
        }
        let word = line.trim();
        if word.starts_with('{') {
            said = Some(format!("{line}\n"));
            if word.ends_with('}') {
                if let Some(last) = listed.last_mut() {
                    last.1 = serde_json::from_str::<Value>(word).ok();
                }
                said = None;
            }
        } else if word.contains('/') && !word.starts_with('/') && !word.contains(char::is_whitespace) {
            listed.push((word.to_owned(), None));
        }
    }
    listed
}

/// A model as OpenCode lists it: named by its `provider/model` line, which is what `--model` takes. OpenCode 2 tells
/// its variants as a list, OpenCode 1 as an object by name.
fn opencode_model(id: &str, said: Option<&Value>) -> Model {
    const ORDER: [&str; 7] = ["none", "minimal", "low", "medium", "high", "xhigh", "max"];
    let said = said.unwrap_or(&Value::Null);
    let mut efforts: Vec<String> = match &said["variants"] {
        Value::Array(variants) => variants.iter().filter_map(|variant| variant["id"].as_str().or(variant.as_str())).map(str::to_owned).collect(),
        Value::Object(variants) => variants.keys().cloned().collect(),
        _ => Vec::new(),
    };
    efforts.retain(|effort| plain(effort));
    efforts.sort_by_key(|effort| ORDER.iter().position(|known| known == effort).unwrap_or(ORDER.len()));
    efforts.dedup();
    Model {
        id: id.to_owned(),
        label: id.to_owned(),
        efforts,
        context_window: said["limit"]["context"].as_u64().filter(|&window| window > 0),
        fast: false,
        default: false,
        local: false,
    }
}

/// The providers `opencode auth list --format json` says are connected and need nothing more of the person.
fn opencode_connections(text: &str) -> Vec<String> {
    let clean = strip_ansi(text);
    let json = clean.find('[').map_or("", |at| &clean[at..]);
    let Ok(Value::Array(listed)) = serde_json::from_str::<Value>(json.trim()) else { return Vec::new() };
    let works = |said: &Value| said["status"]["status"] != "needs_auth" && said["status"] != "needs_auth";
    listed
        .iter()
        .filter(|entry| works(entry) && entry["connections"].as_array().is_some_and(|connections| connections.iter().any(works)))
        .filter_map(|entry| text_of(&entry["id"]))
        .collect()
}

/// The models OpenCode's maker hosts for free whether or not anything is connected: no sign the person connected a
/// provider.
fn opencode_free(id: &str) -> bool {
    id.starts_with("opencode/") || id.starts_with("opencode-go/")
}

/// Whether the person has connected a provider of their own in OpenCode: a model of a provider other than its free
/// ones, or one of a provider `auth list` says is connected. A connection that runs no model listed, such as a
/// connector's sign-in, is not one.
fn opencode_own(models: &[Model], connected: &[String]) -> bool {
    let of = |model: &Model, provider: &str| model.id.strip_prefix(provider).is_some_and(|rest| rest.starts_with('/'));
    models.iter().any(|model| !opencode_free(&model.id) || connected.iter().any(|provider| of(model, provider)))
}

/// The command line of an OpenCode turn. Its prompt goes in on stdin, which is then closed: OpenCode 1 reads stdin to
/// its end whatever else it is given, and quotes a prompt given as an argument.
fn opencode_arguments(turn: &Turn, v1: bool) -> Vec<String> {
    let mut arguments: Vec<String> = vec!["run".into()];
    // OpenCode 2 would otherwise run the turn on a background service it shares, which sees none of what this
    // process is told; OpenCode 1 runs its server inside `run`, and refuses a flag it does not know.
    if !v1 {
        arguments.push("--standalone".into());
    }
    arguments.extend(["--format".into(), "json".into()]);
    let model = (turn.model != DEFAULT && !turn.model.is_empty()).then_some(turn.model);
    let effort = (turn.effort != DEFAULT && plain(turn.effort)).then_some(turn.effort);
    match (model, effort) {
        (Some(model), Some(effort)) if !v1 => arguments.extend(["-m".into(), format!("{model}#{effort}")]),
        (Some(model), _) => arguments.extend(["-m".into(), model.to_owned()]),
        _ => {}
    }
    if let (Some(effort), true) = (effort, v1) {
        arguments.extend(["--variant".into(), effort.to_owned()]);
    }
    if let Some(session) = turn.session {
        arguments.extend(["-s".into(), session.to_owned()]);
    }
    // OpenCode has no sandbox: Auto and Full both let it edit and run what it likes, approving what it would
    // otherwise ask about. Read is what its configuration denies (`opencode_config`); headless, the rest it would
    // ask about it is refused.
    if turn.access != Access::Read {
        arguments.push("--auto".into());
    }
    for image in turn.images {
        arguments.extend(["-f".into(), image.path.clone()]);
    }
    arguments
}

/// What an OpenCode turn is told in its configuration, laid over `own`, the person's own `OPENCODE_CONFIG_CONTENT`: a
/// read-only turn may not edit or run commands, a lead with teammates starts no sub-agents of OpenCode's own, and
/// Umbratic's tools and the browser are servers it runs, with Umbratic's allowed by name. Only on Full access may it
/// reach outside its folder: OpenCode would otherwise approve that by itself under `--auto`. A turn on a local model
/// is told the model's server (`local.rs`). OpenCode 2 and OpenCode 1 write each in their own shape. None when there
/// is nothing to tell.
fn opencode_config(turn: &Turn, v1: bool, own: Option<&str>, local: Option<&crate::local::Lease>) -> Result<Option<String>, String> {
    let mut rules: Vec<(&str, &str)> = Vec::new();
    if turn.access == Access::Read {
        rules.extend([("edit", "deny"), (if v1 { "bash" } else { "shell" }, "deny")]);
    }
    if turn.access != Access::Full {
        rules.push(("external_directory", "deny"));
    }
    if turn.teammates {
        rules.push((if v1 { "task" } else { "subagent" }, "deny"));
    }
    let mut servers: Vec<(&str, Vec<String>, serde_json::Map<String, Value>)> = Vec::new();
    if let Some((command, args)) = turn.browser {
        servers.push((BROWSER_MCP_NAME, std::iter::once(command).chain(args).cloned().collect(), serde_json::Map::new()));
    }
    let tools = format!("{UMBRATIC_MCP_NAME}_*");
    if let Some(bridge) = turn.bridge {
        let mut environment = serde_json::Map::new();
        environment.insert(crate::mcp::ENV_PORT.to_owned(), json!(bridge.port.to_string()));
        environment.insert(crate::mcp::ENV_TOKEN.to_owned(), json!(bridge.token));
        environment.insert(crate::mcp::ENV_TOOLS.to_owned(), json!(if bridge.lead { "lead" } else { "dm" }));
        servers.push((UMBRATIC_MCP_NAME, vec![bridge_binary()?, "--mcp-bridge".to_owned()], environment));
        rules.push((&tools, "allow"));
    }
    if rules.is_empty() && servers.is_empty() && local.is_none() {
        return Ok(None);
    }
    let mut config = own.and_then(|own| serde_json::from_str::<Value>(own).ok()).filter(Value::is_object).unwrap_or_else(|| json!({}));
    if let Some(local) = local {
        let providers = if v1 { "provider" } else { "providers" };
        if !config[providers].is_object() {
            config[providers] = json!({});
        }
        config[providers][crate::local::PROVIDER] = local.provider(v1);
    }
    if v1 {
        if !config["permission"].is_object() {
            config["permission"] = match config["permission"].take() {
                Value::String(every) => json!({"*": every}),
                _ => json!({}),
            };
        }
        for (action, effect) in rules {
            config["permission"][action] = json!(effect);
        }
    } else {
        // Its rules are read in order and the last that matches holds, so these come after the person's own.
        if !config["permissions"].is_array() {
            config["permissions"] = json!([]);
        }
        if let Some(listed) = config["permissions"].as_array_mut() {
            listed.extend(rules.iter().map(|(action, effect)| json!({"action": action, "resource": "*", "effect": effect})));
        }
    }
    if !config["mcp"].is_object() {
        config["mcp"] = json!({});
    }
    for (name, command, environment) in servers {
        // OpenCode 2 hides a server's tools behind one tool of its own unless told not to, and then a step would say
        // only that. OpenCode 1 waits a minute on a tool by default, and `finish_task` waits for the reviewer.
        let server = if v1 {
            json!({"type": "local", "command": command, "environment": environment, "enabled": true, "timeout": TOOL_TIMEOUT_SECS * 1000})
        } else {
            json!({"type": "local", "command": command, "environment": environment, "codemode": false})
        };
        if v1 {
            config["mcp"][name] = server;
        } else {
            if !config["mcp"]["servers"].is_object() {
                config["mcp"]["servers"] = json!({});
            }
            config["mcp"]["servers"][name] = server;
        }
    }
    Ok(Some(config.to_string()))
}

/// What OpenCode said went wrong, in words `usage_limit` reads a limit from. OpenCode 2 gives the error's type and,
/// for a limit, how long to wait; OpenCode 1 gives the provider's own error, with its HTTP status and headers.
fn opencode_error(error: &Value) -> String {
    let data = &error["data"];
    let mut said = text_of(&error["message"])
        .or_else(|| text_of(&data["message"]))
        .or_else(|| text_of(&error["name"]))
        .or_else(|| text_of(error))
        .unwrap_or_else(|| "The turn failed.".to_owned());
    let kind = text_of(&error["type"]).filter(|kind| kind != "unknown");
    let status = error["status"].as_u64().or_else(|| data["statusCode"].as_u64());
    match (kind, status) {
        (Some(kind), _) => said.push_str(&format!(" ({kind})")),
        (None, Some(status)) => said.push_str(&format!(" (HTTP {status})")),
        _ => {}
    }
    let headers = &data["responseHeaders"];
    let header = |name: &str| headers[name].as_str().and_then(|value| value.trim().parse::<f64>().ok());
    let wait = error["retryAfterMs"]
        .as_f64()
        .or_else(|| header("retry-after-ms"))
        .or_else(|| header("retry-after").map(|seconds| seconds * 1000.0))
        .filter(|wait| *wait > 0.0);
    if let Some(wait) = wait {
        said.push_str(&format!(". Try again in {} seconds.", (wait / 1000.0).ceil() as u64));
    }
    said
}

/// A few words on one of OpenCode's tools. OpenCode 2 names some of them differently from OpenCode 1: `shell` was
/// `bash`, `subagent` was `task`, and a file is a `path` where it was a `filePath`.
fn opencode_tool(name: &str, input: &Value) -> String {
    let file = || ["path", "filePath", "file_path"].iter().map(|key| file_name(&input[*key])).find(|name| !name.is_empty()).unwrap_or_else(|| "files".to_owned());
    match name {
        "shell" | "bash" => text_of(&input["description"]).unwrap_or_else(|| format!("Running {}", clip(input["command"].as_str().unwrap_or("a command"), 60))),
        "read" => format!("Reading {}", file()),
        "edit" | "write" | "patch" | "multiedit" | "apply_patch" => format!("Editing {}", file()),
        "glob" | "grep" | "list" => "Searching the folder".to_owned(),
        "webfetch" | "websearch" => "Searching the web".to_owned(),
        "subagent" | "task" => text_of(&input["description"]).unwrap_or_else(|| "Working with a sub-agent".to_owned()),
        "todo" | "todowrite" | "todoread" => "Planning".to_owned(),
        _ => format!("Using {name}"),
    }
}

/// The whole of what one of OpenCode's tools was given: the path, the search, the task.
fn opencode_given(name: &str, input: &Value) -> Option<String> {
    let keys: &[&str] = match name {
        "read" | "edit" | "write" | "multiedit" => &["path", "filePath", "file_path"],
        "glob" | "grep" => &["pattern"],
        "webfetch" => &["url"],
        "websearch" => &["query"],
        "subagent" | "task" => &["prompt"],
        _ => return given(input),
    };
    keys.iter().find_map(|key| text_of(&input[*key]))
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use serde_json::json;

    fn feed(provider: ProviderId, lines: &[Value]) -> (Progress, Vec<String>) {
        let mut progress = Progress::default();
        let notes = lines.iter().filter_map(|line| read(provider, line, &mut progress)).collect();
        (progress, notes)
    }

    /// The steps a stream leaves in the agent's log, as `run` tells them for a turn in `/work`: kind, body, detail.
    fn steps(provider: ProviderId, lines: &[Value]) -> Vec<(StepKind, String, Option<String>)> {
        let mut progress = Progress { folder: PathBuf::from("/work"), ..Progress::default() };
        let mut told = Vec::new();
        for line in lines {
            read(provider, line, &mut progress);
            told.extend(progress.ready());
        }
        told.extend(progress.rest());
        told.into_iter().map(|did| (did.kind, did.body, did.detail)).collect()
    }

    /// The steps a stream tells as `run` does, in a turn in `/work`, each with the pictures it keeps.
    fn looked(provider: ProviderId, lines: &[Value]) -> Vec<(StepKind, String, Vec<Seen>)> {
        let mut progress = Progress { folder: PathBuf::from("/work"), ..Progress::default() };
        let mut told = Vec::new();
        for line in lines {
            read(provider, line, &mut progress);
            told.extend(progress.ready());
        }
        told.extend(progress.rest());
        told.into_iter().map(|did| (did.kind, did.body, did.seen)).collect()
    }

    /// The 64×48 PNG, red on the left and blue on the right, the captured turns below were asked to look at.
    const PNG: &str = "iVBORw0KGgoAAAANSUhEUgAAAEAAAAAwCAIAAAAuKetIAAAARElEQVR4nO3PsQkAAAzDsPz/dHpFliLwbFCaTBvvu94DAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAPAIcsQ30poJQpA8AAAAASUVORK5CYII=";

    fn png() -> Seen {
        Seen::Bytes { data: crate::store::decode_base64(PNG).unwrap(), media_type: "image/png".to_owned() }
    }

    /// Claude Code 2.1.339 (`-p --output-format stream-json --verbose`, Haiku) reading a picture with Read, and taking
    /// a screenshot with the Playwright MCP server Umbratic gives agents, trimmed.
    #[test]
    fn claude_steps_keep_the_pictures_they_looked_at() {
        let told = looked(
            ProviderId::Claude,
            &[
                json!({"type": "assistant", "parent_tool_use_id": null, "message": {"content": [
                    {"type": "tool_use", "id": "toolu_01M57", "name": "Read", "input": {"file_path": "/work/red-blue.png"}}]}}),
                json!({"type": "user", "parent_tool_use_id": null, "message": {"role": "user", "content": [
                    {"tool_use_id": "toolu_01M57", "type": "tool_result", "content": [
                        {"type": "image", "source": {"type": "base64", "data": PNG, "media_type": "image/png"}}]}]},
                    "tool_use_result": {"type": "image", "file": {"base64": PNG, "type": "image/png", "originalSize": 125}}}),
                json!({"type": "assistant", "parent_tool_use_id": null, "message": {"content": [
                    {"type": "tool_use", "id": "toolu_01VVd", "name": "mcp__umbratic_browser__browser_take_screenshot", "input": {"scale": "css"}}]}}),
                json!({"type": "user", "parent_tool_use_id": null, "message": {"role": "user", "content": [
                    {"tool_use_id": "toolu_01VVd", "type": "tool_result", "content": [
                        {"type": "text", "text": "### Result\n- [Screenshot of viewport](.playwright-mcp/page-2026-12-16T19-12-16-217Z.png)"},
                        {"type": "image", "source": {"type": "base64", "media_type": "image/png", "data": PNG}}]}]}}),
                json!({"type": "assistant", "parent_tool_use_id": null, "message": {"content": [
                    {"type": "tool_use", "id": "toolu_3", "name": "Read", "input": {"file_path": "/work/a.rs"}}]}}),
                json!({"type": "result", "subtype": "success", "is_error": false, "result": "Red on the left, blue on the right."}),
            ],
        );
        assert_eq!(
            told,
            [
                (StepKind::Tool, "Reading red-blue.png".to_owned(), vec![png()]),
                (StepKind::Tool, "Using mcp__umbratic_browser__browser_take_screenshot".to_owned(), vec![png()]),
                (StepKind::Tool, "Reading a.rs".to_owned(), vec![]),
            ]
        );
    }

    /// A step that waits for its result is told when the result comes, and one whose result never came when the turn
    /// ends. Only a read of a picture and another server's MCP tool wait: Umbratic's own may take a long while.
    #[test]
    fn only_a_step_that_may_show_a_picture_waits_for_its_result() {
        let call = |id: &str, name: &str, input: Value| {
            json!({"type": "assistant", "parent_tool_use_id": null, "message": {"content": [{"type": "tool_use", "id": id, "name": name, "input": input}]}})
        };
        let mut progress = Progress { folder: PathBuf::from("/work"), ..Progress::default() };
        read(ProviderId::Claude, &call("t1", "Read", json!({"file_path": "/work/a.rs"})), &mut progress);
        read(ProviderId::Claude, &call("t2", "mcp__umbratic__umbratic_send", json!({})), &mut progress);
        assert_eq!(progress.ready().len(), 2);
        read(ProviderId::Claude, &call("t3", "Read", json!({"file_path": "/work/shot.JPG"})), &mut progress);
        read(ProviderId::Claude, &call("t4", "mcp__playwright__browser_snapshot", json!({})), &mut progress);
        assert!(progress.ready().is_empty());
        assert_eq!(progress.rest().len(), 2);
    }

    /// Codex 0.178.0 (`exec --json`) taking a screenshot with the Playwright MCP server, trimmed. Its `view_image`
    /// is a `tool_call` item that names neither the file nor holds the picture, so there is nothing to show of it.
    #[test]
    fn codex_mcp_pictures_are_kept() {
        let told = looked(
            ProviderId::Codex,
            &[
                json!({"type": "item.started", "item": {"id": "item_2", "type": "tool_call", "tool": "view_image"}}),
                json!({"type": "item.completed", "item": {"id": "item_2", "type": "tool_call", "tool": "view_image"}}),
                json!({"type": "item.completed", "item": {"id": "item_4", "type": "mcp_tool_call", "server": "umbratic_browser",
                    "tool": "browser_take_screenshot", "arguments": {"scale": "css"}, "result": {"content": [
                        {"type": "text", "text": "### Result\n- [Screenshot of viewport](.playwright-mcp/page.png)"},
                        {"type": "image", "data": PNG, "mimeType": "image/png"}], "structured_content": null}, "error": null, "status": "completed"}}),
            ],
        );
        assert_eq!(told, [(StepKind::Tool, "Using browser_take_screenshot".to_owned(), vec![png()])]);
    }

    /// Grok Build 1.0.112 (`--output-format streaming-json`) reading a picture with `read_file`, trimmed.
    #[test]
    fn grok_reads_of_pictures_keep_them() {
        let told = looked(
            ProviderId::Grok,
            &[
                json!({"type": "tool_call", "toolCallId": "call-cb08-0", "title": "read_file", "kind": "read", "status": "pending", "toolName": "read_file",
                    "rawInput": {"target_file": "/work/red-blue.png"}, "content": [], "locations": []}),
                json!({"type": "tool_call_update", "toolCallId": "call-cb08-0", "status": null, "content": [], "rawOutput": null,
                    "locations": [{"path": "/work/red-blue.png"}]}),
                json!({"type": "tool_call_update", "toolCallId": "call-cb08-0", "status": "completed",
                    "content": [{"type": "content", "content": {"type": "image", "data": PNG, "mimeType": "image/png"}}],
                    "rawOutput": {"type": "ReadFile", "ImageContent": {"data": PNG, "mime_type": "image/png"}}, "locations": []}),
                json!({"type": "text", "data": "Red on the left, blue on the right."}),
                json!({"type": "end", "stopReason": "end_turn", "sessionId": "s1"}),
            ],
        );
        assert_eq!(told, [(StepKind::Tool, "Reading red-blue.png".to_owned(), vec![png()])]);
    }

    /// OpenCode 2.5.1 (`run --format json`) reading a picture with `read`, trimmed: the picture is in the tool's
    /// metadata as a `data:` URL.
    #[test]
    fn opencode_reads_of_pictures_keep_them() {
        let told = looked(
            ProviderId::OpenCode,
            &[json!({"type": "tool_use", "sessionID": "ses_1", "part": {"type": "tool", "id": "1f46aaad", "tool": "read", "state": {
                "status": "completed", "input": {"path": "/work/red-blue.png"}, "output": "Image read successfully", "title": "read",
                "metadata": {"metadata": {"truncated": false}, "content": [
                    {"type": "text", "text": "Image read successfully"},
                    {"type": "file", "uri": format!("data:image/png;base64,{PNG}"), "mime": "image/png", "name": "/work/red-blue.png"}]}}}})],
        );
        assert_eq!(told, [(StepKind::Tool, "Reading red-blue.png".to_owned(), vec![png()])]);
    }

    /// Antigravity 1.5.32 (`-p --output-format stream-json`) reading a picture with `read_file`, trimmed: its stream
    /// names the file and holds no picture, so the step keeps the file it read.
    #[test]
    fn antigravity_reads_of_pictures_keep_the_file() {
        let step = |state: &str| {
            json!({"event": "step_update", "step_update": {"conversation_id": "d0d3", "step_index": 2, "state": state, "step_type": "tool",
                "tool_name": "read_file", "tool_info": {"name": "read_file", "parameters": {"Path": "/elsewhere/red-blue.png"}}}})
        };
        let told = looked(ProviderId::Antigravity, &[step("ACTIVE"), step("DONE")]);
        assert_eq!(told.len(), 1);
        assert_eq!(told[0].2, [Seen::File(PathBuf::from("/elsewhere/red-blue.png"))]);
    }

    /// A turn keeps at most `STEP_PICTURES` pictures, and none too large to keep.
    #[test]
    fn a_turn_keeps_a_few_pictures_of_modest_size() {
        let big = "A".repeat(STEP_PICTURE_BYTES / 3 * 4 + 8);
        let shot = |id: usize, data: &str| {
            json!({"type": "item.completed", "item": {"id": format!("item_{id}"), "type": "mcp_tool_call", "server": "s", "tool": "shot",
                "arguments": {}, "result": {"content": [{"type": "image", "data": data, "mimeType": "image/png"}]}, "status": "completed"}})
        };
        let mut lines = vec![shot(0, &big)];
        lines.extend((1..=STEP_PICTURES + 2).map(|id| shot(id, PNG)));
        let told = looked(ProviderId::Codex, &lines);
        assert!(told[0].2.is_empty());
        assert_eq!(told.iter().map(|(_, _, seen)| seen.len()).sum::<usize>(), STEP_PICTURES);
        assert!(told.last().unwrap().2.is_empty());
        // Something that only says it is a picture is none.
        assert!(pictures_in(&json!([{"type": "image", "data": PNG, "mimeType": "text/plain"}, {"type": "file", "url": "https://x/y.png"}])).is_empty());
    }

    #[test]
    fn live_notes_say_only_the_kind_of_work() {
        assert_eq!(gist("Thinking".to_owned()), "Thinking");
        assert_eq!(gist("Writing".to_owned()), "Writing");
        assert_eq!(gist("Running rg -n TODO".to_owned()), "Working");
        assert_eq!(gist("Using read_file".to_owned()), "Working");
    }

    /// An answer is the reply and no step of the log, however long it is: a long one is kept cut short as a step.
    #[test]
    fn a_long_answer_is_no_step() {
        let long = format!("@You Here is the report.\n\n{}", "A line of the report. ".repeat(600));
        assert!(long.chars().count() > TEXT_STEP_CAP);
        let wrote = |text: &str| json!({"type": "assistant", "parent_tool_use_id": null, "message": {"content": [{"type": "text", "text": text}]}});
        let told = steps(
            ProviderId::Claude,
            &[
                wrote("@You Looking into it."),
                json!({"type": "assistant", "parent_tool_use_id": null, "message": {"content": [{"type": "tool_use", "id": "toolu_1", "name": "Read", "input": {"file_path": "/work/a.rs"}}]}}),
                wrote(&long),
                json!({"type": "result", "subtype": "success", "is_error": false, "result": long.trim(), "session_id": "s-1"}),
            ],
        );
        let kinds: Vec<(StepKind, &str)> = told.iter().map(|(kind, body, _)| (*kind, body.as_str())).collect();
        assert_eq!(kinds, [(StepKind::Text, "@You Looking into it."), (StepKind::Tool, "Reading a.rs")]);
        // An ellipsis the agent wrote itself is its own: the step stays, though the answer starts the same way.
        let told = steps(
            ProviderId::Claude,
            &[
                wrote("Checking the parser…"),
                json!({"type": "assistant", "parent_tool_use_id": null, "message": {"content": [{"type": "tool_use", "id": "toolu_1", "name": "Read", "input": {"file_path": "/work/a.rs"}}]}}),
                wrote("Checking the parser found nothing."),
                json!({"type": "result", "subtype": "success", "is_error": false, "result": "Checking the parser found nothing.", "session_id": "s-1"}),
            ],
        );
        assert_eq!(told[0], (StepKind::Text, "Checking the parser…".to_owned(), None));
    }

    /// What Claude Code's own sub-agent does is kept under the Task call that started it: its tools, what its commands
    /// printed and what it wrote, even what reads like the answer. Its usage is not the agent's.
    #[test]
    fn claude_sub_agent_steps_are_kept_under_their_call() {
        let lines = [
            json!({"type": "assistant", "parent_tool_use_id": null, "message": {"usage": {"input_tokens": 100}, "content": [
                {"type": "tool_use", "id": "toolu_task", "name": "Task", "input": {"description": "Find the tests", "prompt": "Find the tests.", "subagent_type": "Explore"}}]}}),
            json!({"type": "assistant", "parent_tool_use_id": "toolu_task", "message": {"usage": {"input_tokens": 90000}, "content": [
                {"type": "tool_use", "id": "toolu_sub_1", "name": "Grep", "input": {"pattern": "describe\\("}}]}}),
            json!({"type": "assistant", "parent_tool_use_id": "toolu_task", "message": {"content": [
                {"type": "tool_use", "id": "toolu_sub_2", "name": "Bash", "input": {"command": "ls tests"}}]}}),
            json!({"type": "user", "parent_tool_use_id": "toolu_task", "message": {"content": [
                {"tool_use_id": "toolu_sub_2", "type": "tool_result", "content": "app.test.ts\n"}]}}),
            json!({"type": "assistant", "parent_tool_use_id": "toolu_task", "message": {"content": [{"type": "text", "text": "The tests are in tests/."}]}}),
            json!({"type": "user", "parent_tool_use_id": null, "message": {"content": [
                {"tool_use_id": "toolu_task", "type": "tool_result", "content": [{"type": "text", "text": "The tests are in tests/."}]}]}}),
            json!({"type": "assistant", "parent_tool_use_id": null, "message": {"content": [{"type": "text", "text": "The tests are in tests/."}]}}),
            json!({"type": "result", "subtype": "success", "is_error": false, "result": "The tests are in tests/.", "session_id": "s-1"}),
        ];
        let mut progress = Progress { folder: PathBuf::from("/work"), ..Progress::default() };
        let mut told = Vec::new();
        for line in &lines {
            read(ProviderId::Claude, line, &mut progress);
            told.extend(progress.ready());
        }
        told.extend(progress.rest());
        let got: Vec<(StepKind, &str, Option<&str>, Option<&str>)> =
            told.iter().map(|did| (did.kind, did.body.as_str(), did.call.as_deref(), did.within.as_deref())).collect();
        assert_eq!(
            got,
            [
                (StepKind::Tool, "Find the tests", Some("toolu_task"), None),
                (StepKind::Tool, "Searching the folder", None, Some("toolu_task")),
                (StepKind::Tool, "Running ls tests", None, Some("toolu_task")),
                (StepKind::Output, "app.test.ts", None, Some("toolu_task")),
                // The sub-agent's report is its own step; the agent's answer that says the same is the reply.
                (StepKind::Text, "The tests are in tests/.", None, Some("toolu_task")),
            ]
        );
        assert_eq!(told[1].detail.as_deref(), Some("describe\\("));
        // The sub-agent's context is not the agent's.
        assert_eq!(progress.last_usage.map(|usage| usage.context_tokens), Some(100));
    }

    /// Claude Code 2.1.339 as it wrote two short turns, trimmed: a sub-agent started in the background, whose report
    /// it writes itself, and one the agent waits for, whose report comes only with the notice that it has ended. The
    /// call is named by its description, and each sub-agent ends with a step that says so.
    #[test]
    fn claude_sub_agent_is_named_and_ends() {
        let background = [
            json!({"type": "assistant", "parent_tool_use_id": null, "message": {"content": [
                {"type": "tool_use", "id": "toolu_019B", "name": "Agent", "input": {"subagent_type": "general-purpose", "description": "Count lines in notes",
                    "model": "sonnet", "effort": "medium", "prompt": "Use the Bash tool to run `wc -l notes.txt`. Report back only the number of lines."}}]}}),
            json!({"type": "system", "subtype": "task_started", "task_id": "a14f", "tool_use_id": "toolu_019B", "description": "Count lines in notes",
                "subagent_type": "general-purpose", "is_backgrounded": true, "prompt": "Use the Bash tool to run `wc -l notes.txt`."}),
            json!({"type": "user", "parent_tool_use_id": null, "message": {"content": [
                {"tool_use_id": "toolu_019B", "type": "tool_result", "content": [{"type": "text", "text": "Async agent launched successfully."}]}]}}),
            json!({"type": "assistant", "parent_tool_use_id": null, "message": {"content": [{"type": "text", "text": "I've started the sub-agent."}]}}),
            json!({"type": "assistant", "parent_tool_use_id": "toolu_019B", "message": {"content": [
                {"type": "tool_use", "id": "toolu_01Tf", "name": "Bash", "input": {"command": "wc -l notes.txt", "description": "Count lines in notes.txt"}}]}}),
            json!({"type": "system", "subtype": "task_progress", "task_id": "a14f", "tool_use_id": "toolu_019B", "description": "Running Count lines in notes.txt"}),
            json!({"type": "user", "parent_tool_use_id": "toolu_019B", "message": {"content": [
                {"tool_use_id": "toolu_01Tf", "type": "tool_result", "content": "       2 notes.txt"}]}}),
            json!({"type": "assistant", "parent_tool_use_id": "toolu_019B", "message": {"content": [{"type": "text", "text": "2"}]}}),
            json!({"type": "system", "subtype": "task_updated", "task_id": "a14f", "patch": {"status": "completed"}}),
            json!({"type": "system", "subtype": "task_notification", "task_id": "a14f", "tool_use_id": "toolu_019B", "status": "completed",
                "summary": "2", "summary_is_report": true}),
            json!({"type": "result", "subtype": "success", "is_error": false, "result": "I've started the sub-agent.", "session_id": "s-1"}),
            json!({"type": "assistant", "parent_tool_use_id": null, "message": {"content": [{"type": "text", "text": "2"}]}}),
            json!({"type": "result", "subtype": "success", "is_error": false, "result": "2", "session_id": "s-1"}),
        ];
        let waited = [
            json!({"type": "assistant", "parent_tool_use_id": null, "message": {"content": [
                {"type": "tool_use", "id": "toolu_0176", "name": "Agent", "input": {"description": "Read the notes file", "prompt": "Read notes.txt and report its first word.",
                    "subagent_type": "general-purpose", "run_in_background": false}}]}}),
            json!({"type": "system", "subtype": "task_started", "task_id": "aaca", "tool_use_id": "toolu_0176", "is_backgrounded": false}),
            json!({"type": "user", "parent_tool_use_id": "toolu_0176", "message": {"content": [{"type": "text", "text": "Read notes.txt and report its first word."}]}}),
            json!({"type": "assistant", "parent_tool_use_id": "toolu_0176", "message": {"content": [
                {"type": "tool_use", "id": "toolu_riBa", "name": "Read", "input": {"file_path": "/work/notes.txt"}}]}}),
            json!({"type": "user", "parent_tool_use_id": "toolu_0176", "message": {"content": [
                {"tool_use_id": "toolu_riBa", "type": "tool_result", "content": "1\talpha\n2\tbeta\n"}]}}),
            json!({"type": "system", "subtype": "task_notification", "task_id": "aaca", "tool_use_id": "toolu_0176", "status": "completed", "summary": "alpha"}),
            json!({"type": "user", "parent_tool_use_id": null, "message": {"content": [
                {"tool_use_id": "toolu_0176", "type": "tool_result", "content": [{"type": "text", "text": "[Subagent hand-back] alpha"}]}]}}),
            json!({"type": "assistant", "parent_tool_use_id": null, "message": {"content": [{"type": "text", "text": "alpha"}]}}),
            json!({"type": "result", "subtype": "success", "is_error": false, "result": "alpha", "session_id": "s-2"}),
        ];
        let told = |lines: &[Value]| {
            let mut progress = Progress { folder: PathBuf::from("/work"), ..Progress::default() };
            let mut told = Vec::new();
            for line in lines {
                read(ProviderId::Claude, line, &mut progress);
                told.extend(progress.ready());
            }
            told.extend(progress.rest());
            told.into_iter().map(|did| (did.kind, did.body, did.act, did.call, did.within)).collect::<Vec<_>>()
        };
        let (call, on) = (|id: &str| Some(id.to_owned()), |id: &str| Some(id.to_owned()));
        assert_eq!(
            told(&background),
            [
                (StepKind::Tool, "Count lines in notes".to_owned(), Some(StepAct::Agent), call("toolu_019B"), None),
                (StepKind::Text, "I've started the sub-agent.".to_owned(), None, None, None),
                (StepKind::Tool, "Count lines in notes.txt".to_owned(), Some(StepAct::Run), None, on("toolu_019B")),
                (StepKind::Output, "       2 notes.txt".to_owned(), None, None, on("toolu_019B")),
                (StepKind::Text, "2".to_owned(), None, None, on("toolu_019B")),
                (StepKind::Tool, "Sub-agent finished".to_owned(), Some(StepAct::AgentDone), None, on("toolu_019B")),
            ]
        );
        assert_eq!(
            told(&waited),
            [
                (StepKind::Tool, "Read the notes file".to_owned(), Some(StepAct::Agent), call("toolu_0176"), None),
                (StepKind::Tool, "Reading notes.txt".to_owned(), Some(StepAct::Read), None, on("toolu_0176")),
                // What it handed back is told only with the notice: it is kept as its last words.
                (StepKind::Text, "alpha".to_owned(), None, None, on("toolu_0176")),
                (StepKind::Tool, "Sub-agent finished".to_owned(), Some(StepAct::AgentDone), None, on("toolu_0176")),
            ]
        );
    }

    /// What a stream says the agent is doing, as `run` tells it: in a few words, once each time it changes.
    fn told_notes(progress: &mut Progress, lines: &[Value]) -> Vec<String> {
        told_notes_of(ProviderId::Claude, progress, lines)
    }

    fn told_notes_of(provider: ProviderId, progress: &mut Progress, lines: &[Value]) -> Vec<String> {
        let mut notes: Vec<String> = Vec::new();
        for line in lines {
            if let Some(note) = read(provider, line, progress).map(gist) {
                if notes.last() != Some(&note) {
                    notes.push(note);
                }
            }
        }
        notes
    }

    /// The steps a stream tells, as `run` tells them: kind, body, detail, act, call, within.
    #[allow(clippy::type_complexity)]
    fn told_steps(progress: &mut Progress, lines: &[Value]) -> Vec<(StepKind, String, Option<String>, Option<StepAct>, Option<String>, Option<String>)> {
        told_steps_of(ProviderId::Claude, progress, lines)
    }

    #[allow(clippy::type_complexity)]
    fn told_steps_of(provider: ProviderId, progress: &mut Progress, lines: &[Value]) -> Vec<(StepKind, String, Option<String>, Option<StepAct>, Option<String>, Option<String>)> {
        let mut told = Vec::new();
        for line in lines {
            read(provider, line, progress);
            told.extend(progress.ready());
        }
        told.extend(progress.rest());
        told.into_iter().map(|did| (did.kind, did.body, did.detail, did.act, did.call, did.within)).collect()
    }

    /// Claude Code 2.1.339 as it wrote a short turn, trimmed: it starts a command in the background, says it waits,
    /// answers, and stays at work; when the command ends, it reads the output and answers again. While it only
    /// waits it says what for, and the command's output and end go under the call that started it.
    #[test]
    fn claude_background_command_is_waited_for() {
        let dir = tempfile::tempdir().unwrap();
        let output = dir.path().join("b1.output");
        std::fs::write(&output, "done\n\n[exited with code 0]\n").unwrap();
        let output = output.display().to_string();
        let lines = [
            json!({"type": "system", "subtype": "init", "session_id": "s-1"}),
            json!({"type": "assistant", "parent_tool_use_id": null, "message": {"content": [{"type": "tool_use", "id": "toolu_016g", "name": "Bash",
                "input": {"command": "sleep 20; echo done", "description": "Sleep then say done", "run_in_background": true}}]}}),
            json!({"type": "system", "subtype": "background_tasks_changed", "tasks": [
                {"task_id": "b1", "task_type": "local_bash", "description": "Sleep then say done", "start_time": 1797449697542_u64}]}),
            json!({"type": "system", "subtype": "task_started", "task_id": "b1", "tool_use_id": "toolu_016g", "description": "Sleep then say done",
                "is_backgrounded": true, "task_type": "local_bash"}),
            json!({"type": "user", "parent_tool_use_id": null, "message": {"content": [{"tool_use_id": "toolu_016g", "type": "tool_result",
                "content": format!("Command running in background with ID: b1. Output is being written to: {output}. You will be notified when it completes."),
                "is_error": false}]}, "tool_use_result": {"backgroundTaskId": "b1", "backgroundOutputPath": output}}),
            json!({"type": "system", "subtype": "thinking_tokens", "estimated_tokens": 50}),
            json!({"type": "assistant", "parent_tool_use_id": null, "message": {"content": [{"type": "thinking", "thinking": ""}]}}),
            json!({"type": "assistant", "parent_tool_use_id": null, "message": {"content": [{"type": "text",
                "text": "The background command is running. I'm waiting for its completion notification before reporting the output."}]}}),
            json!({"type": "result", "subtype": "success", "is_error": false, "session_id": "s-1",
                "result": "The background command is running. I'm waiting for its completion notification before reporting the output."}),
            json!({"type": "system", "subtype": "task_updated", "task_id": "b1", "patch": {"status": "completed"}}),
            json!({"type": "system", "subtype": "task_notification", "task_id": "b1", "tool_use_id": "toolu_016g", "status": "completed",
                "output_file": output, "summary": "Background command \"Sleep then say done\" completed (exit code 0)", "duration_ms": 20059}),
            json!({"type": "system", "subtype": "background_tasks_changed", "tasks": []}),
            json!({"type": "system", "subtype": "init", "session_id": "s-1"}),
            json!({"type": "system", "subtype": "thinking_tokens", "estimated_tokens": 50}),
            json!({"type": "assistant", "parent_tool_use_id": null, "message": {"content": [{"type": "tool_use", "id": "toolu_01Dx", "name": "Read",
                "input": {"file_path": output}}]}}),
            json!({"type": "user", "parent_tool_use_id": null, "message": {"content": [{"tool_use_id": "toolu_01Dx", "type": "tool_result",
                "content": "1\tdone\n2\t\n3\t[exited with code 0]\n4\t"}]}}),
            json!({"type": "assistant", "parent_tool_use_id": null, "message": {"content": [{"type": "text",
                "text": "The background command finished with exit code 0 and printed \"done\"."}]}}),
            json!({"type": "result", "subtype": "success", "is_error": false, "session_id": "s-1",
                "result": "The background command finished with exit code 0 and printed \"done\"."}),
        ];
        assert_eq!(
            told_notes(&mut Progress::default(), &lines),
            ["Working", "Thinking", "Waiting for: Sleep then say done", "Working", "Thinking", "Working", "Writing"]
        );
        let call = Some("toolu_016g".to_owned());
        let steps = told_steps(&mut Progress { folder: PathBuf::from("/work"), ..Progress::default() }, &lines);
        assert_eq!(
            steps[..3],
            [
                // What it answered at once is no output of the command's: that comes when it ends.
                (StepKind::Tool, "Sleep then say done".to_owned(), Some("sleep 20; echo done".to_owned()), Some(StepAct::Run), call.clone(), None),
                (StepKind::Output, "done\n\n[exited with code 0]".to_owned(), None, None, None, call.clone()),
                (StepKind::Tool, "Command finished".to_owned(), None, Some(StepAct::AgentDone), None, call),
            ]
        );
        assert_eq!(steps[3].1, "Reading b1.output");
        assert_eq!(steps.len(), 4);
    }

    /// Claude Code 2.1.339, trimmed: two commands in the background, one that fails and one it stops, beside a command
    /// it waits for, which is told as started and ended too. Each command in the background ends under its call, as
    /// its status says; the one it waited for ends with its call.
    #[test]
    fn claude_background_command_fails_or_is_stopped() {
        let lines = [
            json!({"type": "assistant", "parent_tool_use_id": null, "message": {"content": [{"type": "tool_use", "id": "toolu_asqP", "name": "Bash",
                "input": {"command": "sleep 3; echo oops; exit 3", "description": "Fail after a moment", "run_in_background": true}}]}}),
            json!({"type": "assistant", "parent_tool_use_id": null, "message": {"content": [{"type": "tool_use", "id": "toolu_F5hq", "name": "Bash",
                "input": {"command": "sleep 120", "description": "Long sleep", "run_in_background": true}}]}}),
            json!({"type": "system", "subtype": "task_started", "task_id": "b8", "tool_use_id": "toolu_asqP", "is_backgrounded": true, "task_type": "local_bash"}),
            json!({"type": "system", "subtype": "task_started", "task_id": "bh", "tool_use_id": "toolu_F5hq", "is_backgrounded": true, "task_type": "local_bash"}),
            json!({"type": "assistant", "parent_tool_use_id": null, "message": {"content": [{"type": "tool_use", "id": "toolu_HdV4", "name": "Bash",
                "input": {"command": "sleep 6", "description": "Wait about six seconds"}}]}}),
            json!({"type": "system", "subtype": "task_notification", "task_id": "b8", "tool_use_id": "toolu_asqP", "status": "failed",
                "output_file": "/nowhere/b8.output", "summary": "Background command \"Fail after a moment\" failed with exit code 3"}),
            json!({"type": "system", "subtype": "task_started", "task_id": "bo", "tool_use_id": "toolu_HdV4", "description": "Wait about six seconds",
                "is_backgrounded": false, "task_type": "local_bash"}),
            json!({"type": "system", "subtype": "task_notification", "task_id": "bo", "tool_use_id": "toolu_HdV4", "status": "completed",
                "output_file": "", "summary": "Wait about six seconds"}),
            json!({"type": "user", "parent_tool_use_id": null, "message": {"content": [{"tool_use_id": "toolu_HdV4", "type": "tool_result",
                "content": "(Bash completed with no output)"}]}}),
            json!({"type": "assistant", "parent_tool_use_id": null, "message": {"content": [{"type": "tool_use", "id": "toolu_6rh4", "name": "TaskStop",
                "input": {"task_id": "bh"}}]}}),
            json!({"type": "system", "subtype": "task_notification", "task_id": "bh", "tool_use_id": "toolu_F5hq", "status": "stopped",
                "output_file": "/nowhere/bh.output", "summary": "Long sleep"}),
        ];
        let (failed, stopped) = (Some("toolu_asqP".to_owned()), Some("toolu_F5hq".to_owned()));
        let steps = told_steps(&mut Progress { folder: PathBuf::from("/work"), ..Progress::default() }, &lines);
        let ends: Vec<_> = steps.iter().filter(|step| step.3 == Some(StepAct::AgentDone)).map(|step| (step.1.as_str(), step.5.clone())).collect();
        assert_eq!(ends, [("Command failed", failed), ("Command stopped", stopped)]);
        // The command it waited for printed what its result says, and nothing more.
        assert!(steps.iter().all(|step| step.1 != "Wait about six seconds" || step.4.is_none()));
        assert_eq!(steps.iter().filter(|step| step.0 == StepKind::Text).count(), 0);
    }

    /// Claude Code 2.1.339, trimmed: a sub-agent in the background, which it does not wait for. Its answer comes only
    /// once the sub-agent has ended, so what it wrote says it waits; what the sub-agent does meanwhile does not change
    /// that.
    #[test]
    fn claude_waits_for_a_sub_agent() {
        let lines = [
            json!({"type": "assistant", "parent_tool_use_id": null, "message": {"content": [{"type": "tool_use", "id": "toolu_uR5h", "name": "Agent",
                "input": {"description": "Wait then say hi", "prompt": "Run `sleep 10; echo hi` and report what it printed.", "run_in_background": true}}]}}),
            json!({"type": "system", "subtype": "background_tasks_changed", "tasks": [
                {"task_id": "a1", "task_type": "local_agent", "subagent_type": "general-purpose", "description": "Wait then say hi"}]}),
            json!({"type": "system", "subtype": "task_started", "task_id": "a1", "tool_use_id": "toolu_uR5h", "is_backgrounded": true, "task_type": "local_agent"}),
            json!({"type": "user", "parent_tool_use_id": null, "message": {"content": [{"tool_use_id": "toolu_uR5h", "type": "tool_result",
                "content": [{"type": "text", "text": "Async agent launched successfully."}]}]}}),
            json!({"type": "assistant", "parent_tool_use_id": null, "message": {"content": [{"type": "text", "text": "I started the background agent."}]}}),
            json!({"type": "assistant", "parent_tool_use_id": "toolu_uR5h", "message": {"content": [{"type": "tool_use", "id": "toolu_s1", "name": "Bash",
                "input": {"command": "sleep 10; echo hi", "description": "Sleep then say hi"}}]}}),
            json!({"type": "system", "subtype": "task_progress", "task_id": "a1", "tool_use_id": "toolu_uR5h", "description": "Running Sleep then say hi"}),
            json!({"type": "user", "parent_tool_use_id": "toolu_uR5h", "message": {"content": [{"tool_use_id": "toolu_s1", "type": "tool_result", "content": "hi"}]}}),
            json!({"type": "assistant", "parent_tool_use_id": "toolu_uR5h", "message": {"content": [{"type": "text", "text": "It printed hi."}]}}),
            json!({"type": "system", "subtype": "task_notification", "task_id": "a1", "tool_use_id": "toolu_uR5h", "status": "completed",
                "summary": "It printed hi.", "summary_is_report": true}),
            json!({"type": "system", "subtype": "background_tasks_changed", "tasks": []}),
            json!({"type": "system", "subtype": "init", "session_id": "s-1"}),
            json!({"type": "assistant", "parent_tool_use_id": null, "message": {"content": [{"type": "text", "text": "The background agent finished: it printed hi."}]}}),
            json!({"type": "result", "subtype": "success", "is_error": false, "result": "I started the background agent.", "session_id": "s-1"}),
            json!({"type": "result", "subtype": "success", "is_error": false, "result": "The background agent finished: it printed hi.", "session_id": "s-1"}),
        ];
        assert_eq!(told_notes(&mut Progress::default(), &lines), ["Working", "Waiting for a sub-agent", "Working", "Writing"]);
    }

    /// Grok Build 1.0.112 as it wrote a short turn, trimmed: a command it does not wait for at all is started in the
    /// background; it answers, and goes on when the command has ended, which an update of the call says with what it
    /// printed.
    #[test]
    fn grok_background_command_is_waited_for() {
        let call = "call-c11b-0";
        let lines = [
            json!({"type": "tool_call", "toolCallId": call, "title": "run_terminal_command", "kind": "execute", "status": "pending", "toolName": "run_terminal_command",
                "rawInput": {"command": "sleep 15; echo done", "description": "Run sleep then echo done in background", "block_until_ms": 0}}),
            json!({"type": "tool_call_update", "toolCallId": call, "status": null, "rawOutput": null}),
            json!({"type": "tool_call_update", "toolCallId": call, "status": "completed",
                "content": [{"type": "content", "content": {"type": "text", "text": "Background task 6713 started"}}],
                "rawOutput": {"type": "BackgroundTaskStarted", "task_id": "6713", "task_type": "bash", "output_file": "/x/terminal/call-c11b-0.log", "status": "running",
                    "command": "sleep 15; echo done", "pid": 7290}}),
            json!({"type": "thought", "data": "Started."}),
            json!({"type": "text", "data": "I'll"}),
            json!({"type": "text", "data": " let it run in the background."}),
            json!({"type": "usage", "usage": {"input_tokens": 798, "output_tokens": 44}}),
            json!({"type": "tool_call_update", "toolCallId": call, "status": null, "content": [{"type": "content", "content": {"type": "text", "text": "done\n"}}],
                "rawOutput": {"type": "Bash", "output_for_prompt": "done\n", "exit_code": 0, "command": "sleep 15; echo done", "signal": null, "timed_out": false}}),
            json!({"type": "thought", "data": "It finished."}),
            json!({"type": "text", "data": "It printed done."}),
            json!({"type": "usage", "usage": {"input_tokens": 193, "output_tokens": 151}}),
            json!({"type": "end", "stopReason": "end_turn", "sessionId": "s-1"}),
        ];
        assert_eq!(
            told_notes_of(ProviderId::Grok, &mut Progress::default(), &lines),
            ["Working", "Thinking", "Writing", "Waiting for: Run sleep then echo done in background", "Working", "Thinking", "Writing"]
        );
        let steps = told_steps_of(ProviderId::Grok, &mut Progress { folder: PathBuf::from("/work"), ..Progress::default() }, &lines);
        let on = Some(call.to_owned());
        assert_eq!(
            steps[..3],
            [
                (StepKind::Tool, "Run sleep then echo done in background".to_owned(), Some("sleep 15; echo done".to_owned()), Some(StepAct::Run), on.clone(), None),
                (StepKind::Output, "done".to_owned(), None, None, None, on.clone()),
                (StepKind::Tool, "Command finished".to_owned(), None, Some(StepAct::AgentDone), None, on),
            ]
        );
    }

    /// OpenCode 2.5.1, trimmed: once it has answered with a command still in the background, it says it waits for it,
    /// and goes on, with a step of its own, when the command has ended. It says nothing of that end itself.
    #[test]
    fn opencode_waits_for_a_background_command() {
        let lines = [
            json!({"type": "step_start", "sessionID": "ses_1", "part": {"type": "step-start"}}),
            json!({"type": "tool_use", "sessionID": "ses_1", "part": {"id": "prt_1", "tool": "shell", "state": {"status": "completed",
                "input": {"command": "sleep 15; echo done", "background": true},
                "output": "Command moved to the background (shell ID: sh_2806).\nPID: 8241",
                "metadata": {"metadata": {"status": "running", "shellID": "sh_2806", "pid": 8241}}}}}),
            json!({"type": "step_finish", "sessionID": "ses_1", "part": {"reason": "tool-calls"}}),
            json!({"type": "step_start", "sessionID": "ses_1", "part": {"type": "step-start"}}),
            json!({"type": "text", "sessionID": "ses_1", "part": {"text": "Started it in the background."}}),
            json!({"type": "step_finish", "sessionID": "ses_1", "part": {"reason": "stop"}}),
            json!({"type": "background_wait", "sessionID": "ses_1", "jobs": [{"id": "sh_2806", "kind": "shell", "title": "sleep 15; echo done"}]}),
            json!({"type": "step_start", "sessionID": "ses_1", "part": {"type": "step-start"}}),
            json!({"type": "text", "sessionID": "ses_1", "part": {"text": "It printed done."}}),
            json!({"type": "step_finish", "sessionID": "ses_1", "part": {"reason": "stop"}}),
        ];
        assert_eq!(
            told_notes_of(ProviderId::OpenCode, &mut Progress::default(), &lines),
            ["Thinking", "Working", "Thinking", "Writing", "Waiting for: sleep 15; echo done", "Thinking", "Writing"]
        );
    }

    /// What the agent waits for, by what runs in the background: one command by what it was called, else how many of
    /// each kind.
    #[test]
    fn waiting_for_what_runs_in_the_background() {
        let running = |kinds: &[(&str, &str)]| {
            waiting_for(&kinds.iter().map(|(kind, called)| (String::new(), (*kind).to_owned(), (*called).to_owned())).collect::<Vec<_>>())
        };
        let command = ("local_bash", "Watch GitHub until the release is published");
        let agent = ("local_agent", "Count words");
        assert_eq!(running(&[command]), "Waiting for: Watch GitHub until the release is published");
        assert_eq!(running(&[("local_bash", "")]), "Waiting for a background command");
        assert_eq!(running(&[command, command]), "Waiting for 2 background commands");
        assert_eq!(running(&[agent]), "Waiting for a sub-agent");
        assert_eq!(running(&[agent, agent, agent]), "Waiting for 3 sub-agents");
        assert_eq!(running(&[command, agent]), "Waiting for a background command and a sub-agent");
        assert_eq!(running(&[command, command, agent]), "Waiting for 2 background commands and a sub-agent");
        assert_eq!(running(&[("monitor", "Watch the log")]), "Waiting for a background task");
        assert_eq!(running(&[command, ("monitor", "Watch the log")]), "Waiting for 2 background tasks");
    }

    /// "Writing" is said while words come, and no longer: thinking after them is thinking, and once the agent has
    /// answered with something in the background, it waits for that.
    #[test]
    fn claude_writing_ends_with_the_words() {
        let wrote = json!({"type": "assistant", "parent_tool_use_id": null, "message": {"content": [{"type": "text", "text": "Checking."}]}});
        let thinks = json!({"type": "system", "subtype": "thinking_tokens", "estimated_tokens": 50});
        let answered = json!({"type": "result", "subtype": "success", "is_error": false, "result": "Checking.", "session_id": "s-1"});
        let running = json!({"type": "system", "subtype": "background_tasks_changed", "tasks": [{"task_type": "local_bash", "description": "Poll the release"}]});
        assert_eq!(told_notes(&mut Progress::default(), &[wrote.clone(), thinks.clone()]), ["Writing", "Thinking"]);
        // Something starts in the background after its words: it waits once it has answered.
        assert_eq!(told_notes(&mut Progress::default(), &[wrote.clone(), running.clone(), answered]), ["Writing", "Waiting for: Poll the release"]);
        // With something in the background already, its words are whole when they come: it waits after them, until
        // it thinks again.
        assert_eq!(told_notes(&mut Progress::default(), &[running, wrote, thinks]), ["Waiting for: Poll the release", "Thinking"]);
    }

    /// Claude Code's lines are the ones version 2.1.337 writes; the others are the shapes in their makers' documentation
    /// and source.
    /// The tool steps a stream leaves in the log, as the line that sums them up reads them: body and act.
    fn acts(provider: ProviderId, progress: &mut Progress, lines: &[Value]) -> Vec<(String, StepAct)> {
        let mut told = Vec::new();
        for line in lines {
            read(provider, line, progress);
            told.extend(progress.ready());
        }
        told.extend(progress.rest());
        told.into_iter().filter_map(|did| Some((did.body, did.act?))).collect()
    }

    /// Each tool step says what kind of thing it did, from what its CLI calls the tool.
    /// What Claude Code asks its host is read as a question to the person, and answered on the line it reads.
    #[test]
    fn a_question_is_read_and_answered() {
        let (to, mut written) = mpsc::unbounded_channel::<String>();
        let ask = |id: &str, tool: &str, input: Value| {
            json!({"type": "control_request", "request_id": id, "request": {"subtype": "can_use_tool", "tool_name": tool, "display_name": tool, "input": input, "description": "what it is for", "tool_use_id": "toolu_1"}})
        };
        let write = Asked::read(&ask("r-1", "Write", json!({"file_path": "/work/hello.txt", "content": "hi"})), to.downgrade()).unwrap();
        assert_eq!((write.id.as_str(), write.tool.as_str(), write.detail.as_str()), ("r-1", "Write", "/work/hello.txt"));
        let bash = Asked::read(&ask("r-2", "Bash", json!({"command": "git push --force", "description": "Push"})), to.downgrade()).unwrap();
        assert_eq!(bash.detail, "git push --force");
        let other = Asked::read(&ask("r-3", "mcp__notes__add", json!({})), to.downgrade()).unwrap();
        assert_eq!((other.tool.as_str(), other.detail.as_str()), ("mcp__notes__add", "what it is for"));
        assert!(Asked::read(&json!({"type": "control_request", "request_id": "r-4", "request": {"subtype": "hook_callback"}}), to.downgrade()).is_none());

        // A yes hands the tool what it was given; a no says who refused.
        assert!(write.answer(true));
        let allowed: Value = serde_json::from_str(&written.try_recv().unwrap()).unwrap();
        assert_eq!(
            allowed,
            json!({"type": "control_response", "response": {"subtype": "success", "request_id": "r-1", "response": {"behavior": "allow", "updatedInput": {"file_path": "/work/hello.txt", "content": "hi"}}}})
        );
        assert!(bash.answer(false));
        let refused = written.try_recv().unwrap();
        assert!(refused.ends_with('\n') && refused.contains(r#""behavior":"deny""#) && refused.contains(r#""request_id":"r-2""#), "{refused}");
        // Once its turn reads no more, there is no one to answer.
        drop(to);
        assert!(!other.answer(true));
    }

    /// A turn that is not written to as it runs still reads the answer to what it asks, and reads no more once it
    /// has answered: its CLI, which ends when it is written to no more, ends.
    #[cfg(unix)]
    #[tokio::test]
    async fn a_turn_waits_for_the_answer_and_then_ends() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        let stand_in = r#"#!/bin/sh
IFS= read -r prompt
printf '%s\n' '{"type":"system","subtype":"init","session_id":"s-1"}'
printf '%s\n' '{"type":"control_request","request_id":"r-1","request":{"subtype":"can_use_tool","tool_name":"Bash","input":{"command":"make install"}}}'
IFS= read -r answer
case "$answer" in *'"behavior":"allow"'*) said=Installed. ;; *) said=Refused. ;; esac
printf '{"type":"assistant","message":{"content":[{"type":"text","text":"%s"}]}}\n' "$said"
printf '{"type":"result","subtype":"success","is_error":false,"result":"%s","session_id":"s-1"}\n' "$said"
cat > /dev/null
"#;
        std::fs::write(dir.path().join("claude"), stand_in).unwrap();
        std::fs::set_permissions(dir.path().join("claude"), std::fs::Permissions::from_mode(0o755)).unwrap();
        let paths = Paths::within(vec![dir.path().to_owned()]);
        for (allow, said) in [(true, "Installed."), (false, "Refused.")] {
            let turn = Turn {
                provider: ProviderId::Claude,
                model: "m",
                effort: DEFAULT,
                fast: false,
                access: Access::Auto,
                folder: dir.path(),
                extra_folders: &[],
                session: None,
                prompt: "Install it.",
                system: None,
                images: &[],
                browser: None,
                browser_mcp_config: None,
                bridge: None,
                live: None,
                teammates: false,
                apart: false,
                asks: true,
                sandbox: None,
            };
            let mut asked = Vec::new();
            let reply = tokio::time::timeout(Duration::from_secs(20), run(&paths, turn, |heard| {
                if let Heard::Asks(question) = heard {
                    asked.push((question.tool.clone(), question.detail.clone()));
                    assert!(question.answer(allow));
                }
            }))
            .await
            .expect("the turn ends once it has answered")
            .unwrap();
            assert_eq!(reply.text, said);
            assert_eq!(asked, [("Bash".to_owned(), "make install".to_owned())]);
        }
    }

    #[test]
    fn tool_steps_say_what_they_did() {
        use StepAct::{Agent, Edit, Other, Read, Run, Search, Web};
        let call = |name: &str, input: Value| json!({"type": "assistant", "message": {"content": [{"type": "tool_use", "id": format!("toolu_{name}"), "name": name, "input": input}]}});
        let claude = acts(
            ProviderId::Claude,
            &mut Progress::default(),
            &[
                call("Read", json!({"file_path": "/work/a.ts"})),
                call("Edit", json!({"file_path": "/work/a.ts"})),
                call("Bash", json!({"command": "ls", "description": "List the files"})),
                call("Grep", json!({"pattern": "fn main"})),
                call("WebFetch", json!({"url": "https://example.com"})),
                call("Agent", json!({"prompt": "Find the tests."})),
                call("ToolSearch", json!({"query": "select:Read"})),
                call("mcp__umbratic_browser__browser_navigate", json!({"url": "https://example.com"})),
            ],
        );
        assert_eq!(claude.iter().map(|(_, act)| *act).collect::<Vec<_>>(), [Read, Edit, Run, Search, Web, Agent, Other, Other]);

        let codex = acts(
            ProviderId::Codex,
            &mut Progress::default(),
            &[
                json!({"type": "item.completed", "item": {"type": "command_execution", "command": "ls", "aggregated_output": ""}}),
                json!({"type": "item.completed", "item": {"type": "file_change", "changes": [{"path": "/work/a.ts"}, {"path": "/work/b.ts"}]}}),
                json!({"type": "item.completed", "item": {"type": "web_search", "query": "rust"}}),
                json!({"type": "item.completed", "item": {"type": "mcp_tool_call", "tool": "lookup"}}),
            ],
        );
        assert_eq!(codex.iter().map(|(_, act)| *act).collect::<Vec<_>>(), [Run, Edit, Web, Other]);

        let tool = |name: &str| json!({"event": "step_update", "step_update": {"step_type": "tool", "tool_name": name, "state": "DONE", "step_index": name, "tool_info": {"parameters": {}}}});
        let antigravity = acts(ProviderId::Antigravity, &mut Progress::default(), &[tool("view_file"), tool("replace_file_content"), tool("grep_search"), tool("read_url_content"), tool("codebase_lookup")]);
        assert_eq!(antigravity.iter().map(|(_, act)| *act).collect::<Vec<_>>(), [Read, Edit, Search, Web, Other]);

        let grok = |kind: &str, id: &str| json!({"type": "tool_call", "kind": kind, "toolCallId": id, "toolName": "t", "rawInput": {"path": "/work/a.ts", "command": "ls"}});
        let grok = acts(ProviderId::Grok, &mut Progress::default(), &[grok("read", "1"), grok("edit", "2"), grok("execute", "3"), grok("search", "4"), grok("fetch", "5"), grok("think", "6")]);
        assert_eq!(grok.iter().map(|(_, act)| *act).collect::<Vec<_>>(), [Read, Edit, Run, Search, Web, Other]);
    }

    /// Claude Code's to-do list reads as the tasks it adds, starts and completes: a list told whole by what changed in
    /// it since it was last told, in this turn or an earlier one of the session; a task added by itself by its title,
    /// and a change to it by the title the number it was given stands for.
    #[test]
    fn claude_tasks_are_steps() {
        use StepAct::{TaskAdded, TaskCompleted, TaskStarted};
        let todo = |todos: Value| json!({"type": "assistant", "message": {"content": [{"type": "tool_use", "id": "toolu_t", "name": "TodoWrite", "input": {"todos": todos}}]}});
        let item = |content: &str, status: &str| json!({"content": content, "status": status, "activeForm": content});
        let mut progress = Progress::default();
        let first = acts(
            ProviderId::Claude,
            &mut progress,
            &[
                json!({"type": "system", "subtype": "init", "session_id": "s-tasks"}),
                todo(json!([item("Read the parser", "in_progress"), item("Write the tests", "pending")])),
                todo(json!([item("Read the parser", "in_progress"), item("Write the tests", "pending")])),
                todo(json!([item("Read the parser", "completed"), item("Write the tests", "in_progress"), item("Run them", "pending")])),
            ],
        );
        let step = |act, body: &str| (body.to_owned(), act);
        assert_eq!(
            first,
            [
                step(TaskAdded, "Added task Read the parser"),
                step(TaskAdded, "Added task Write the tests"),
                step(TaskStarted, "Started task Read the parser"),
                step(TaskAdded, "Added task Run them"),
                step(TaskCompleted, "Completed task Read the parser"),
                step(TaskStarted, "Started task Write the tests"),
            ]
        );
        // The next turn of the session goes on from the list as it was left.
        remember_tasks(progress.session.as_deref(), std::mem::take(&mut progress.tasks));
        let mut next = Progress { tasks: remembered_tasks(Some("s-tasks")), ..Progress::default() };
        let second = acts(
            ProviderId::Claude,
            &mut next,
            &[todo(json!([item("Read the parser", "completed"), item("Write the tests", "completed"), item("Run them", "in_progress")]))],
        );
        assert_eq!(second, [step(TaskCompleted, "Completed task Write the tests"), step(TaskStarted, "Started task Run them")]);

        let call = |id: &str, name: &str, input: Value| json!({"type": "assistant", "message": {"content": [{"type": "tool_use", "id": id, "name": name, "input": input}]}});
        let said = |id: &str, text: &str| json!({"type": "user", "message": {"content": [{"type": "tool_result", "tool_use_id": id, "content": text}]}});
        let one_by_one = acts(
            ProviderId::Claude,
            &mut Progress::default(),
            &[
                call("toolu_1", "TaskCreate", json!({"subject": "Fix the login", "description": "It fails on a long name.", "activeForm": "Fixing the login"})),
                said("toolu_1", "Task #4 created successfully: Fix the login"),
                call("toolu_2", "TaskUpdate", json!({"taskId": "4", "status": "in_progress"})),
                call("toolu_3", "TaskUpdate", json!({"taskId": "4", "owner": "me"})),
                call("toolu_4", "TaskUpdate", json!({"taskId": "4", "status": "completed"})),
                call("toolu_5", "TaskUpdate", json!({"taskId": "9", "status": "completed"})),
            ],
        );
        assert_eq!(
            one_by_one,
            [
                step(TaskAdded, "Added task Fix the login"),
                step(TaskStarted, "Started task Fix the login"),
                step(TaskCompleted, "Completed task Fix the login"),
                step(TaskCompleted, "Completed task #9"),
            ]
        );
    }

    /// Codex's plan says only which of its tasks are done: the one it is on is the first that is not. OpenCode's
    /// `todowrite` gives its list whole, as Claude Code's `TodoWrite` does.
    #[test]
    fn codex_and_opencode_tasks_are_steps() {
        use StepAct::{TaskAdded, TaskCompleted, TaskStarted};
        let plan = |kind: &str, items: Value| json!({"type": kind, "item": {"id": "item_0", "type": "todo_list", "items": items}});
        let codex = acts(
            ProviderId::Codex,
            &mut Progress::default(),
            &[
                plan("item.started", json!([{"text": "Look at the parser", "completed": false}, {"text": "Fix it", "completed": false}])),
                plan("item.updated", json!([{"text": "Look at the parser", "completed": true}, {"text": "Fix it", "completed": false}])),
                plan("item.completed", json!([{"text": "Look at the parser", "completed": true}, {"text": "Fix it", "completed": true}])),
            ],
        );
        let step = |act, body: &str| (body.to_owned(), act);
        assert_eq!(
            codex,
            [
                step(TaskAdded, "Added task Look at the parser"),
                step(TaskAdded, "Added task Fix it"),
                step(TaskStarted, "Started task Look at the parser"),
                step(TaskCompleted, "Completed task Look at the parser"),
                step(TaskStarted, "Started task Fix it"),
                step(TaskCompleted, "Completed task Fix it"),
            ]
        );

        let todo = |id: &str, todos: Value| json!({"type": "tool_use", "part": {"tool": "todowrite", "callID": id, "state": {"status": "completed", "input": {"todos": todos}}}});
        let opencode = acts(
            ProviderId::OpenCode,
            &mut Progress::default(),
            &[
                todo("c1", json!([{"content": "Read the docs", "status": "in_progress", "priority": "high", "id": "1"}])),
                todo("c2", json!([{"content": "Read the docs", "status": "completed", "priority": "high", "id": "1"}])),
            ],
        );
        assert_eq!(
            opencode,
            [step(TaskAdded, "Added task Read the docs"), step(TaskStarted, "Started task Read the docs"), step(TaskCompleted, "Completed task Read the docs")]
        );
    }

    #[test]
    fn steps_logged() {
        use StepKind::{Output, Text, Tool};
        let step = |kind, body: &str, detail: Option<&str>| (kind, body.to_owned(), detail.map(str::to_owned));
        let claude = steps(
            ProviderId::Claude,
            &[
                json!({"type": "assistant", "parent_tool_use_id": null, "message": {"content": [{"type": "text", "text": "I'll look first."}]}}),
                json!({"type": "assistant", "parent_tool_use_id": null, "message": {"content": [
                    {"type": "tool_use", "id": "toolu_1", "name": "Bash", "input": {"command": "ls -la", "description": "List the files"}, "caller": {"type": "direct"}}]}}),
                json!({"type": "user", "parent_tool_use_id": null, "message": {"content": [
                    {"tool_use_id": "toolu_1", "type": "tool_result", "content": "total 12\nnote.txt\n", "is_error": false}]}}),
                json!({"type": "assistant", "parent_tool_use_id": null, "message": {"content": [
                    {"type": "tool_use", "id": "toolu_2", "name": "Read", "input": {"file_path": "/work/docs/note.txt"}}]}}),
                json!({"type": "assistant", "parent_tool_use_id": null, "message": {"content": [
                    {"type": "tool_use", "id": "toolu_2b", "name": "Edit", "input": {"file_path": "/work/note.txt"}}]}}),
                json!({"type": "user", "parent_tool_use_id": null, "message": {"content": [{"tool_use_id": "toolu_2", "type": "tool_result", "content": "1\thello"}]}}),
                json!({"type": "assistant", "parent_tool_use_id": null, "message": {"content": [
                    {"type": "tool_use", "id": "toolu_3", "name": "Agent", "input": {"description": "Look around", "prompt": "Find the tests."}}]}}),
                // Inside the CLI's own sub-agent: its step, kept under the call that started it.
                json!({"type": "assistant", "parent_tool_use_id": "toolu_3", "message": {"content": [
                    {"type": "tool_use", "id": "toolu_4", "name": "Bash", "input": {"command": "find . -name '*.test.*'"}}]}}),
                json!({"type": "assistant", "parent_tool_use_id": null, "message": {"content": [
                    {"type": "tool_use", "id": "toolu_5", "name": "Bash", "input": {"command": "npm test"}}]}}),
                json!({"type": "user", "parent_tool_use_id": null, "message": {"content": [
                    {"tool_use_id": "toolu_5", "type": "tool_result", "content": [{"type": "text", "text": "14 passed"}], "is_error": false}]}}),
                json!({"type": "assistant", "parent_tool_use_id": null, "message": {"content": [
                    {"type": "tool_use", "id": "toolu_6", "name": "Bash", "input": {"command": "/work/bin/check --all", "description": "Check everything"}}]}}),
                json!({"type": "assistant", "parent_tool_use_id": null, "message": {"content": [{"type": "text", "text": "One file."}]}}),
                json!({"type": "assistant", "parent_tool_use_id": null, "message": {"content": [{"type": "text", "text": "Its tests pass."}]}}),
                json!({"type": "result", "subtype": "success", "is_error": false, "result": "One file.\n\nIts tests pass.", "session_id": "s-1"}),
            ],
        );
        assert_eq!(
            claude,
            [
                step(Text, "I'll look first.", None),
                step(Tool, "List the files", Some("ls -la")),
                step(Output, "total 12\nnote.txt", None),
                // A path in the turn's folder is told from the folder, and not at all when the few words end with it.
                step(Tool, "Reading note.txt", Some("docs/note.txt")),
                step(Tool, "Editing note.txt", None),
                step(Tool, "Look around", Some("Find the tests.")),
                step(Tool, "Running find . -name '*.test.*'", None),
                // The few words say the whole command, so nothing is added to them.
                step(Tool, "Running npm test", None),
                step(Output, "14 passed", None),
                // A command is told as it was run.
                step(Tool, "Check everything", Some("/work/bin/check --all")),
                // What it wrote last is its answer, in however many parts: that is the reply, not a step.
            ]
        );
        // What it wrote before the part that became the answer stays in the log.
        let two = steps(
            ProviderId::Claude,
            &[
                json!({"type": "assistant", "message": {"content": [{"type": "text", "text": "Checking."}]}}),
                json!({"type": "assistant", "message": {"content": [{"type": "text", "text": "All good."}]}}),
                json!({"type": "result", "subtype": "success", "is_error": false, "result": "All good."}),
            ],
        );
        assert_eq!(two, [step(Text, "Checking.", None)]);
        // A turn that fails keeps what it wrote last.
        let failed = steps(
            ProviderId::Claude,
            &[
                json!({"type": "assistant", "message": {"content": [{"type": "text", "text": "Starting."}]}}),
                json!({"type": "result", "subtype": "error_during_execution", "is_error": true, "result": "Not logged in"}),
            ],
        );
        assert_eq!(failed, [step(Text, "Starting.", None)]);

        let codex = steps(
            ProviderId::Codex,
            &[
                json!({"type": "item.started", "item": {"id": "item_1", "type": "command_execution", "command": "bash -lc ls", "status": "in_progress"}}),
                json!({"type": "item.completed", "item": {"id": "item_1", "type": "command_execution", "command": "bash -lc ls",
                    "aggregated_output": "docs\nsdk\n", "exit_code": 0, "status": "completed"}}),
                json!({"type": "item.completed", "item": {"id": "item_2", "type": "agent_message", "text": "Now the change."}}),
                json!({"type": "item.completed", "item": {"id": "item_3", "type": "file_change", "status": "completed",
                    "changes": [{"path": "/work/docs/cli.md", "kind": "update"}, {"path": "/work/src/export.ts", "kind": "add"}]}}),
                json!({"type": "item.completed", "item": {"id": "item_4", "type": "web_search", "query": "json flag conventions"}}),
                json!({"type": "item.completed", "item": {"id": "item_5", "type": "agent_message", "text": "Done."}}),
            ],
        );
        assert_eq!(
            codex,
            [
                step(Tool, "Running bash -lc ls", None),
                step(Output, "docs\nsdk", None),
                step(Text, "Now the change.", None),
                step(Tool, "Editing files", Some("docs/cli.md\nsrc/export.ts")),
                step(Tool, "Searching the web", Some("json flag conventions")),
            ]
        );
        // Real codex-cli 0.174.0 lines: informational error item on model switch, file_change started/completed, zsh-wrapped command.
        let codex_real = steps(
            ProviderId::Codex,
            &[
                json!({"type": "thread.started", "thread_id": "01a24852-7f02-74c1-ba7c-a830e8a61e2b"}),
                json!({"type": "item.completed", "item": {"id": "item_0", "type": "error", "message": "This session was recorded with another model."}}),
                json!({"type": "turn.started"}),
                json!({"type": "item.completed", "item": {"id": "item_1", "type": "agent_message", "text": "I'll update the file."}}),
                json!({"type": "item.started", "item": {"id": "item_2", "type": "file_change", "changes": [{"path": "/work/hello.txt", "kind": "update"}], "status": "in_progress"}}),
                json!({"type": "item.completed", "item": {"id": "item_2", "type": "file_change", "changes": [{"path": "/work/hello.txt", "kind": "update"}], "status": "completed"}}),
                json!({"type": "item.started", "item": {"id": "item_3", "type": "command_execution", "command": "/bin/zsh -lc 'cat hello.txt'", "aggregated_output": "", "exit_code": null, "status": "in_progress"}}),
                json!({"type": "item.completed", "item": {"id": "item_3", "type": "command_execution", "command": "/bin/zsh -lc 'cat hello.txt'", "aggregated_output": "hello\n", "exit_code": 0, "status": "completed"}}),
                json!({"type": "item.completed", "item": {"id": "item_4", "type": "agent_message", "text": "Updated hello.txt."}}),
                json!({"type": "turn.completed", "usage": {"input_tokens": 1000, "cached_input_tokens": 800, "output_tokens": 50}}),
            ],
        );
        assert_eq!(
            codex_real,
            [
                step(Text, "I'll update the file.", None),
                step(Tool, "Editing files", Some("hello.txt")),
                step(Tool, "Running /bin/zsh -lc 'cat hello.txt'", None),
                step(Output, "hello", None),
            ]
        );
        let failed = steps(
            ProviderId::Codex,
            &[
                json!({"type": "item.completed", "item": {"id": "item_1", "type": "agent_message", "text": "Let me check."}}),
                json!({"type": "turn.failed", "error": {"message": "stream disconnected"}}),
            ],
        );
        assert_eq!(failed, [step(Text, "Let me check.", None)]);

        let antigravity = steps(
            ProviderId::Antigravity,
            &[
                json!({"event": "step_update", "step_update": {"step_index": 4, "state": "RUNNING", "step_type": "tool", "tool_name": "run_command",
                    "tool_info": {"name": "run_command", "parameters": {"CommandLine": "echo hello_headless_demo"}}}}),
                json!({"event": "step_update", "step_update": {"step_index": 4, "state": "DONE", "step_type": "tool", "tool_name": "run_command",
                    "tool_info": {"name": "run_command", "parameters": {"CommandLine": "echo hello_headless_demo"}, "output": "hello_headless_demo\r\n"}}}),
                json!({"event": "step_update", "step_update": {"step_index": 5, "state": "DONE", "step_type": "tool", "tool_name": "view_file",
                    "tool_info": {"name": "view_file", "parameters": {"AbsolutePath": "/work/a.md"}}}}),
                json!({"event": "step_update", "step_update": {"step_index": 6, "state": "DONE", "step_type": "tool", "tool_name": "grep_search",
                    "tool_info": {"name": "grep_search", "parameters": {"Query": "json", "SearchPath": "/work"}}}}),
                // A step that ends badly is a step all the same.
                json!({"event": "step_update", "step_update": {"step_index": 7, "state": "RUNNING", "step_type": "tool", "tool_name": "run_command",
                    "tool_info": {"name": "run_command", "parameters": {"CommandLine": "npm test"}}}}),
                json!({"event": "step_update", "step_update": {"step_index": 7, "state": "ERROR", "step_type": "tool", "tool_name": "run_command",
                    "tool_info": {"name": "run_command", "parameters": {"CommandLine": "npm test"}, "output": "1 failing"}}}),
                // Steps without a number are each their own.
                json!({"event": "step_update", "step_update": {"step_type": "tool", "tool_name": "view_file", "tool_info": {"parameters": {"AbsolutePath": "/work/b.md"}}}}),
                json!({"event": "step_update", "step_update": {"step_type": "tool", "tool_name": "view_file", "tool_info": {"parameters": {"AbsolutePath": "/work/c.md"}}}}),
                json!({"event": "result", "result": {"status": "SUCCESS", "response": "Done."}}),
            ],
        );
        assert_eq!(
            antigravity,
            [
                step(Tool, "Running echo hello_headless_demo", None),
                step(Output, "hello_headless_demo", None),
                step(Tool, "Using view_file", Some("a.md")),
                step(Tool, "Using grep_search", Some(r#"{"Query":"json","SearchPath":"/work"}"#)),
                step(Tool, "Running npm test", None),
                step(Output, "1 failing", None),
                step(Tool, "Using view_file", Some("b.md")),
                step(Tool, "Using view_file", Some("c.md")),
            ]
        );
        // Real agy 1.5.25 stream: text_delta arrives in pieces across ACTIVE/DONE, tool errors live under tool_info.error.message.
        let agy_real = steps(
            ProviderId::Antigravity,
            &[
                json!({"event": "step_update", "step_update": {"step_index": 0, "state": "DONE", "step_type": "user_input"}}),
                json!({"event": "step_update", "step_update": {"step_index": 1, "state": "ACTIVE", "step_type": "agent_response", "text_delta": "I'll list "}}),
                json!({"event": "step_update", "step_update": {"step_index": 1, "state": "ACTIVE", "step_type": "agent_response", "text_delta": "the files."}}),
                json!({"event": "step_update", "step_update": {"step_index": 1, "state": "DONE", "step_type": "agent_response", "text_delta": "\n"}}),
                json!({"event": "step_update", "step_update": {"step_index": 2, "state": "ACTIVE", "step_type": "tool", "tool_name": "run_command",
                    "tool_info": {"name": "run_command", "parameters": {"CommandLine": "ls -la"}}}}),
                json!({"event": "step_update", "step_update": {"step_index": 2, "state": "DONE", "step_type": "tool", "tool_name": "run_command",
                    "tool_info": {"name": "run_command", "parameters": {"CommandLine": "ls -la"}, "output": "README.md\r\n"}}}),
                json!({"event": "step_update", "step_update": {"step_index": 3, "state": "ERROR", "step_type": "tool", "tool_name": "run_command",
                    "tool_info": {"name": "run_command", "parameters": {"CommandLine": "rm README.md"}, "error": {"type": "TOOL_ERROR", "message": "permission check failed"}}}}),
                json!({"event": "step_update", "step_update": {"step_index": 4, "state": "ACTIVE", "step_type": "agent_response", "text_delta": "Only README.md."}}),
                json!({"event": "step_update", "step_update": {"step_index": 4, "state": "DONE", "step_type": "agent_response", "text_delta": "\n"}}),
                json!({"event": "result", "result": {"status": "SUCCESS", "response": "I'll list the files.\nOnly README.md.\n"}}),
            ],
        );
        assert_eq!(
            agy_real,
            [
                step(Text, "I'll list the files.", None),
                step(Tool, "Running ls -la", None),
                step(Output, "README.md", None),
                step(Tool, "Running rm README.md", None),
                step(Output, "permission check failed", None),
            ]
        );

        let grok = steps(
            ProviderId::Grok,
            &[
                json!({"type": "text", "data": "Let me run "}),
                json!({"type": "text", "data": "the tests."}),
                json!({"type": "tool_call", "toolCallId": "call_1", "title": "Run", "kind": "execute", "status": "in_progress", "toolName": "run_terminal_cmd",
                    "rawInput": {"command": "cargo test --workspace --all-targets --quiet --no-fail-fast -- --test-threads 1 --nocapture"}}),
                json!({"type": "tool_call_update", "toolCallId": "call_1", "status": "in_progress", "rawOutput": {"type": "Bash", "output_for_prompt": "running"}}),
                json!({"type": "tool_call_update", "toolCallId": "call_1", "status": "completed", "rawOutput": {"type": "Bash", "output_for_prompt": "running\nok"}}),
                json!({"type": "tool_call", "toolCallId": "call_2", "title": "Read", "kind": "read", "toolName": "read_file", "rawInput": {"path": "src/main.rs"}}),
                json!({"type": "text", "data": "They pass."}),
                json!({"type": "end", "sessionId": "abc123"}),
            ],
        );
        assert_eq!(
            grok,
            [
                step(Text, "Let me run the tests.", None),
                step(
                    Tool,
                    "Running cargo test --workspace --all-targets --quiet --no-fail-fast …",
                    Some("cargo test --workspace --all-targets --quiet --no-fail-fast -- --test-threads 1 --nocapture")
                ),
                step(Output, "running\nok", None),
                step(Tool, "Reading main.rs", Some("src/main.rs")),
            ]
        );
        // Real grok 1.0.104 ending on a tool call: its last words are the reply, not duplicated in the log.
        let grok_ending_on_tool = steps(
            ProviderId::Grok,
            &[
                json!({"type": "text", "data": "All done."}),
                json!({"type": "tool_call", "toolCallId": "call-1", "title": "run_terminal_command", "kind": "execute", "status": "pending",
                    "toolName": "run_terminal_command", "rawInput": {"command": "cat hello.txt", "description": "Print hello.txt"}}),
                json!({"type": "tool_call_update", "toolCallId": "call-1", "status": "completed",
                    "rawOutput": {"type": "Bash", "output_for_prompt": "exit: 0\nhello\n", "exit_code": 0}}),
                json!({"type": "end", "stopReason": "end_turn", "sessionId": "01a2488b-d3d1-78f0-84a3-4d2f0bfd1014"}),
            ],
        );
        assert_eq!(grok_ending_on_tool, [step(Tool, "Print hello.txt", Some("cat hello.txt")), step(Output, "exit: 0\nhello", None)]);

        // A long output keeps its end, and says that its start is gone.
        let mut progress = Progress::default();
        progress.printed(&format!("{}the end", "x".repeat(OUTPUT)));
        let kept = &progress.did[0].body;
        assert!(kept.starts_with('…') && kept.ends_with("the end") && kept.chars().count() == OUTPUT + 1);
    }

    #[test]
    fn claude_stream() {
        let (progress, notes) = feed(
            ProviderId::Claude,
            &[
                json!({"type": "system", "subtype": "init", "session_id": "s-1"}),
                json!({"type": "assistant", "message": {"content": [{"type": "tool_use", "name": "Bash", "input": {"command": "npm test", "description": "Run the tests"}}]}}),
                json!({"type": "assistant", "message": {"content": [{"type": "tool_use", "name": "Edit", "input": {"file_path": "/work/src/app.ts"}}]}}),
                json!({"type": "assistant", "message": {"content": [{"type": "text", "text": "Done."}]}}),
                json!({"type": "result", "subtype": "success", "is_error": false, "result": "Done.", "session_id": "s-1"}),
            ],
        );
        assert_eq!(notes, ["Run the tests", "Editing app.ts", "Writing"]);
        assert_eq!((progress.text.as_deref(), progress.session.as_deref(), progress.error), (Some("Done."), Some("s-1"), None));

        // Written to after its answer, it answers again: the two are one reply, and neither is a step of the work.
        let again = [
            json!({"type": "assistant", "parent_tool_use_id": null, "message": {"content": [{"type": "text", "text": "Built it."}]}}),
            json!({"type": "result", "subtype": "success", "is_error": false, "result": "Built it.", "session_id": "s-1"}),
            json!({"type": "assistant", "parent_tool_use_id": null, "message": {"content": [{"type": "tool_use", "id": "toolu_1", "name": "Read", "input": {"file_path": "/work/a.md"}}]}}),
            json!({"type": "assistant", "parent_tool_use_id": null, "message": {"content": [{"type": "text", "text": "Renamed it too."}]}}),
            json!({"type": "result", "subtype": "success", "is_error": false, "result": "Renamed it too.", "session_id": "s-1"}),
        ];
        assert_eq!(feed(ProviderId::Claude, &again).0.text.as_deref(), Some("Built it.\n\nRenamed it too."));
        assert_eq!(steps(ProviderId::Claude, &again), [(StepKind::Tool, "Reading a.md".to_owned(), None)]);

        // Told apart, the first answer is told once the second is given, and the second is the reply.
        let mut progress = Progress::default();
        let mut said = Vec::new();
        for line in &again {
            read(ProviderId::Claude, line, &mut progress);
            said.push(progress.apart(false));
        }
        assert_eq!(said, [vec![], vec![], vec![], vec![], vec!["Built it.".to_owned()]]);
        assert_eq!(progress.answers, ["Renamed it too."]);
        // One that reads on after an answer, for a command it left in the background, has that answer told at once.
        let mut progress = Progress::default();
        read(ProviderId::Claude, &again[1], &mut progress);
        assert_eq!(progress.apart(true), ["Built it."]);
        assert!(progress.answers.is_empty() && progress.apart(false).is_empty());
    }

    #[test]
    fn claude_error() {
        let (progress, _) =
            feed(ProviderId::Claude, &[json!({"type": "result", "subtype": "error_during_execution", "is_error": true, "result": "Not logged in"})]);
        assert_eq!(progress.error.as_deref(), Some("Not logged in"));
    }

    /// The lines are the ones in Codex's documentation of `codex exec --json`.
    #[test]
    fn codex_stream() {
        let (progress, notes) = feed(
            ProviderId::Codex,
            &[
                json!({"type": "thread.started", "thread_id": "0199a213-81c0-7800-8aa1-bbab2a035a53"}),
                json!({"type": "turn.started"}),
                json!({"type": "item.started", "item": {"id": "item_1", "type": "command_execution", "command": "bash -lc ls", "status": "in_progress"}}),
                json!({"type": "item.completed", "item": {"id": "item_3", "type": "agent_message", "text": "Repo contains docs, sdk, and examples directories."}}),
                json!({"type": "turn.completed", "usage": {"input_tokens": 24763, "cached_input_tokens": 24448, "output_tokens": 122}}),
            ],
        );
        assert_eq!(notes, ["Running bash -lc ls", "Writing"]);
        assert_eq!(progress.text.as_deref(), Some("Repo contains docs, sdk, and examples directories."));
        assert_eq!(progress.session.as_deref(), Some("0199a213-81c0-7800-8aa1-bbab2a035a53"));
        let (failed, _) = feed(ProviderId::Codex, &[json!({"type": "turn.failed", "error": {"message": "usage limit reached"}})]);
        assert_eq!(failed.error.as_deref(), Some("usage limit reached"));
    }

    /// The lines are the ones in Antigravity's documentation of `agy -p --output-format stream-json`.
    #[test]
    fn antigravity_stream() {
        let id = "c3b66b04-872b-4fbe-a3a4-058a026ef20a";
        let (progress, notes) = feed(
            ProviderId::Antigravity,
            &[
                json!({"event": "init", "conversation_id": id, "init": {"cwd": "/home/user/project", "tools": ["run_command"], "permission_mode": "request-review"}}),
                json!({"event": "step_update", "step_update": {"conversation_id": id, "step_index": 0, "state": "DONE", "step_type": "user_input"}}),
                json!({"event": "step_update", "step_update": {"conversation_id": id, "step_index": 4, "state": "DONE", "step_type": "tool", "tool_name": "run_command",
                    "tool_info": {"name": "run_command", "parameters": {"CommandLine": "echo hello_headless_demo"}, "output": "hello_headless_demo\r\n"}}}),
                json!({"event": "step_update", "step_update": {"conversation_id": id, "step_index": 5, "state": "DONE", "step_type": "agent_response", "text_delta": "Git rebase rewrites history.\n"}}),
                json!({"event": "result", "result": {"conversation_id": id, "status": "SUCCESS", "response": "Git rebase rewrites history.\n", "num_turns": 1}}),
            ],
        );
        assert_eq!(notes, ["Running echo hello_headless_demo", "Writing"]);
        assert_eq!((progress.text.as_deref(), progress.session.as_deref()), (Some("Git rebase rewrites history.\n"), Some(id)));
        let (failed, _) = feed(
            ProviderId::Antigravity,
            &[json!({"event": "result", "result": {"conversation_id": "", "status": "ERROR", "response": "", "error": "authentication required"}})],
        );
        assert_eq!(failed.error.as_deref(), Some("authentication required"));
        // Real agy 1.5.27 on an account without its Auto mode: a refused command leaves no answer, and the result says
        // what was refused.
        let (refused, _) = feed(
            ProviderId::Antigravity,
            &[json!({"event": "result", "result": {"conversation_id": id, "status": "SUCCESS", "response": "", "num_turns": 1,
                "denied_actions": [{"action": "command", "display_name": "Bash"}]}})],
        );
        assert_eq!((refused.error.as_deref(), refused.text), (Some("its CLI did not allow it to use Bash."), None));
    }

    /// The lines are the ones in Grok Build's guide to `grok -p --output-format streaming-json`, with a tool between
    /// two things it wrote.
    #[test]
    fn grok_stream() {
        let (progress, notes) = feed(
            ProviderId::Grok,
            &[
                json!({"type": "thought", "data": "Analyzing the directory structure..."}),
                json!({"type": "text", "data": "Let me read the file."}),
                json!({"type": "tool_call", "toolCallId": "call_1", "title": "Read", "kind": "read", "status": "in_progress", "toolName": "read_file",
                    "rawInput": {"path": "src/main.rs"}, "content": [], "locations": []}),
                json!({"type": "tool_call_update", "toolCallId": "call_1", "status": "completed", "content": [], "rawOutput": null, "locations": []}),
                json!({"type": "tool_call", "toolCallId": "call_2", "title": "Run", "kind": "execute", "status": "in_progress", "toolName": "run_terminal_cmd",
                    "rawInput": {"command": "cargo test"}, "content": [], "locations": []}),
                json!({"type": "text", "data": "\n"}),
                json!({"type": "text", "data": "Here's a "}),
                json!({"type": "text", "data": "summary"}),
                json!({"type": "usage", "stopReason": "end_turn"}),
                json!({"type": "end", "stopReason": "end_turn", "sessionId": "abc123", "requestId": "xyz789", "num_turns": 7}),
            ],
        );
        assert_eq!(notes, ["Thinking", "Writing", "Reading main.rs", "Running cargo test", "Writing", "Writing"]);
        assert_eq!((progress.text.as_deref(), progress.session.as_deref(), progress.error), (Some("Here's a summary"), Some("abc123"), None));
        // An answer written before the last tool is still the answer.
        let (early, _) = feed(
            ProviderId::Grok,
            &[
                json!({"type": "text", "data": "All done."}),
                json!({"type": "tool_call", "kind": "other", "toolName": "todo_write", "rawInput": {}}),
                json!({"type": "text", "data": "\n"}),
            ],
        );
        assert_eq!(early.text.as_deref(), Some("All done."));
        let (failed, _) = feed(ProviderId::Grok, &[json!({"type": "error", "message": "Couldn't start session: ..."})]);
        assert_eq!(failed.error.as_deref(), Some("Couldn't start session: ..."));
    }

    /// The event is the shape Claude Code 2.1.337 gives it; the replies are the shapes in Codex's and Grok Build's
    /// published source.
    #[test]
    fn limits_said() {
        let (progress, _) = feed(
            ProviderId::Claude,
            &[
                json!({"type": "rate_limit_event", "rate_limit_info": {"status": "allowed", "resetsAt": 1900000000, "rateLimitType": "five_hour", "utilization": 0.42,
                "unifiedWindows": {"five_hour": {"utilization": 0.42, "resetsAt": 1900000000}, "seven_day": {"utilization": 1.04, "resetsAt": 1900400000, "status": "rejected"}}}}),
            ],
        );
        let limit = |minutes, used, resets_at| Limit { minutes, used, resets_at, label: None };
        assert_eq!(progress.limits, Some(vec![limit(300, 42.0, Some(1900000000)), limit(10_080, 104.0, Some(1900400000))]));
        let older = json!({"status": "allowed_warning", "resetsAt": 1900400000, "rateLimitType": "seven_day", "utilization": 0.8});
        assert_eq!(claude_limits(&older), Some(vec![limit(10_080, 80.0, Some(1900400000))]));
        assert_eq!(claude_limits(&json!({"status": "allowed"})), None);
        let asked = json!({"session": {"total_cost_usd": 0}, "subscription_type": "max", "rate_limits_available": true, "behaviors": null,
            "rate_limits": {"five_hour": {"utilization": 42, "utilization_precise": 41.6, "resets_at": "2001-09-09T01:46:40.000000+00:00"},
                "seven_day": {"utilization": 7, "resets_at": null}, "seven_day_opus": null, "extra_usage": null,
                "model_scoped": [{"display_name": "Fable", "utilization": 76, "utilization_precise": 75.1, "resets_at": "2001-09-09T01:46:40.000000+00:00"}]}});
        assert_eq!(
            claude_usage(&asked),
            Some(vec![
                limit(300, 41.6, Some(1_000_000_000)),
                limit(10_080, 7.0, None),
                Limit { minutes: 10_080, used: 75.1, resets_at: Some(1_000_000_000), label: Some("Fable weekly limit".to_owned()) },
            ])
        );
        let reached =
            json!({"rate_limits_available": true, "rate_limits": {"five_hour": {"utilization": 100, "utilization_precise": 99.4, "resets_at": null}}});
        assert_eq!(claude_usage(&reached), Some(vec![limit(300, 100.0, None)]));
        assert_eq!(claude_usage(&json!({"subscription_type": null, "rate_limits_available": false, "rate_limits": null})), Some(Vec::new()));
        assert_eq!(claude_usage(&json!({})), None);

        let codex = json!({"rateLimits": {"limitId": "codex", "primary": {"usedPercent": 25, "windowDurationMins": 10080, "resetsAt": 1900400000},
            "secondary": {"usedPercent": 7, "windowDurationMins": 300, "resetsAt": null}, "planType": "plus"}, "rateLimitsByLimitId": null});
        assert_eq!(codex_limits(&codex), Some(vec![limit(300, 7.0, None), limit(10_080, 25.0, Some(1900400000))]));
        assert_eq!(codex_limits(&json!({"rateLimits": {"primary": null, "secondary": null}})), Some(Vec::new()));

        let agy = json!({"command": {"name": "usage", "data": {"groups": [
            {"name": "Gemini Models", "buckets": [
                {"id": "gemini-weekly", "window": "weekly", "remaining_fraction": 0.989, "reset_time": "2001-09-09T01:46:40Z"},
                {"id": "gemini-5h", "window": "5h", "remaining_fraction": 0.976, "reset_time": "2001-09-09T01:46:40Z"}
            ]},
            {"name": "Claude and GPT models", "buckets": [
                {"id": "3p-weekly", "window": "weekly", "remaining_fraction": 1.0, "reset_time": "1970-01-01T00:00:00Z"},
                {"id": "3p-5h", "window": "5h", "remaining_fraction": 1.0, "reset_time": "1970-01-01T00:00:00Z"}
            ]}
        ]}}});
        assert_eq!(antigravity_limits(&agy), Some(vec![limit(300, 2.4, Some(1_000_000_000)), limit(10_080, 1.1, Some(1_000_000_000))]));
        // The Claude and GPT pool is left out even when it is the more used one.
        let claude_used = json!({"command": {"name": "usage", "data": {"groups": [
            {"name": "Claude and GPT models", "buckets": [
                {"id": "3p-weekly", "window": "weekly", "remaining_fraction": 0.2, "reset_time": "2001-09-09T01:46:40Z"},
                {"id": "3p-5h", "window": "5h", "remaining_fraction": 0.1, "reset_time": "2001-09-09T01:46:40Z"}
            ]},
            {"name": "Gemini Models", "buckets": [
                {"id": "gemini-weekly", "window": "weekly", "remaining_fraction": 0.989, "reset_time": "2001-09-09T01:46:40Z"},
                {"id": "gemini-5h", "window": "5h", "remaining_fraction": 0.976, "reset_time": "2001-09-09T01:46:40Z"}
            ]}
        ]}}});
        assert_eq!(antigravity_limits(&claude_used), Some(vec![limit(300, 2.4, Some(1_000_000_000)), limit(10_080, 1.1, Some(1_000_000_000))]));
        assert_eq!(antigravity_limits(&json!({})), None);

        let grok = json!({"config": {"creditUsagePercent": 12.5, "currentPeriod": {"type": "USAGE_PERIOD_TYPE_WEEKLY", "end": "2001-09-09T01:46:40Z"}}});
        assert_eq!(grok_limits(&grok), Some(vec![limit(10_080, 12.5, Some(1_000_000_000))]));
        let monthly = json!({"result": {"config": {"creditUsagePercent": 3.0, "currentPeriod": {"type": "USAGE_PERIOD_TYPE_MONTHLY"}}}});
        assert_eq!(grok_limits(&monthly), Some(vec![limit(43_200, 3.0, None)]));
        let unused = json!({"config": {"currentPeriod": {"type": "USAGE_PERIOD_TYPE_WEEKLY", "end": "2001-09-09T01:46:40Z"}}});
        assert_eq!(grok_limits(&unused), Some(vec![limit(10_080, 0.0, Some(1_000_000_000))]));
        assert_eq!(grok_limits(&json!({"config": null})), None);
        assert_eq!(grok_limits(&json!({"config": {}})), None);
    }

    /// Who is signed in, as each CLI says it: the fields are those of Claude Code's `auth status` and of its answer
    /// about usage, of Codex's published protocol, and of Grok Build's published source.
    #[test]
    fn accounts_said() {
        let account = |name: Option<&str>, plan: Option<&str>| Some(Account { name: name.map(str::to_owned), plan: plan.map(str::to_owned) });
        let status = json!({"loggedIn": true, "authMethod": "claude.ai", "apiProvider": "firstParty", "email": "ada@example.com", "subscriptionType": "max"});
        assert_eq!(claude_account(Some(&status), None), account(Some("ada@example.com"), Some("Max")));
        // The plan its status leaves out is in its answer about usage.
        let bare = json!({"loggedIn": true, "authMethod": "claude.ai", "email": "ada@example.com", "subscriptionType": null});
        assert_eq!(claude_account(Some(&bare), Some(&json!({"subscription_type": "pro"}))), account(Some("ada@example.com"), Some("Pro")));
        assert_eq!(claude_account(Some(&json!({"loggedIn": true, "authMethod": "api_key"})), None), account(Some("API key"), None));
        assert_eq!(claude_account(Some(&json!({"loggedIn": true})), None), None);
        assert_eq!(claude_account(None, None), None);

        let chatgpt = json!({"account": {"type": "chatgpt", "email": "ada@example.com", "planType": "plus"}, "requiresOpenaiAuth": true});
        assert_eq!(codex_account(&chatgpt), account(Some("ada@example.com"), Some("Plus")));
        assert_eq!(codex_account(&json!({"account": {"type": "chatgpt", "email": null, "planType": "unknown"}})), None);
        assert_eq!(codex_account(&json!({"account": {"type": "apiKey"}})), account(Some("API key"), None));
        assert_eq!(codex_account(&json!({"account": null, "requiresOpenaiAuth": true})), None);
        assert_eq!(plan_name("self_serve_business_usage_based").as_deref(), Some("Self serve business usage based"));

        let listed = "You are logged in with grok.com.\n\nDefault model: grok-4.6\n";
        let billing = json!({"config": {"creditUsagePercent": 12.5}, "subscription_tier": "SuperGrok"});
        assert_eq!(grok_account(Some(listed), Some(&billing)), account(Some("grok.com"), Some("SuperGrok")));
        let wrapped = json!({"result": {"subscriptionTier": "SuperGrok Heavy"}});
        assert_eq!(grok_account(Some(listed), Some(&wrapped)), account(Some("grok.com"), Some("SuperGrok Heavy")));
        assert_eq!(grok_account(Some(listed), None), account(Some("grok.com"), None));
        assert_eq!(grok_account(Some("You are not authenticated.\n"), Some(&json!({"config": {}}))), None);
    }

    #[test]
    fn times() {
        assert_eq!(seconds_of("1970-01-01T00:00:00Z"), Some(0));
        assert_eq!(seconds_of("2000-01-01T00:00:00Z"), Some(946_684_800));
        assert_eq!(seconds_of("2001-09-09T01:46:40.123456Z"), Some(1_000_000_000));
        assert_eq!(seconds_of("2001-09-09T03:46:40+02:00"), Some(1_000_000_000));
        assert_eq!(seconds_of("2001-09-08T20:16:40-05:30"), Some(1_000_000_000));
        assert_eq!(seconds_of("2024-02-29T12:00:00Z"), Some(1_709_208_000));
        assert_eq!(seconds_of("next week"), None);
    }

    /// Grok Build 1.0.106 ended a turn at its second 429 in a row until `models.rate_limit_retry_threshold` was set:
    /// five turns started at once lost two without it and none with it.
    #[test]
    fn grok_is_told_to_wait_out_rate_limits() {
        assert_eq!(grok_config(None), r#"{"models":{"rate_limit_retry_threshold":15}}"#);
        assert_eq!(grok_config(Some("")), grok_config(None));
        assert_eq!(grok_config(Some("not json")), grok_config(None));
        assert_eq!(grok_config(Some("[1]")), grok_config(None));
        let kept: Value = serde_json::from_str(&grok_config(Some(r#"{"features":{"x":true},"models":{"default_reasoning_effort":"high"}}"#))).unwrap();
        assert_eq!(kept, json!({"features": {"x": true}, "models": {"default_reasoning_effort": "high", "rate_limit_retry_threshold": 15}}));
        let own: Value = serde_json::from_str(&grok_config(Some(r#"{"models":{"rate_limit_retry_threshold":3}}"#))).unwrap();
        assert_eq!(own["models"]["rate_limit_retry_threshold"], 3);
    }

    /// The errors each CLI ends a turn with at its usage limit, as their users have reported them; the formats of
    /// Antigravity's and Grok Build's are not published, so theirs are the quota and credit errors of their makers' APIs.
    #[test]
    fn usage_limits_told_apart() {
        let now = 1_765_800_000;
        let limit = |id, error: &str| usage_limit(id, error, now);
        assert_eq!(limit(ProviderId::Claude, "Claude Code could not finish its turn: Claude AI usage limit reached|1765810000"), Some(Some(1_765_810_000)));
        assert_eq!(limit(ProviderId::Claude, "5-hour limit reached ∙ resets 3pm"), Some(None));
        assert_eq!(limit(ProviderId::Claude, "You've hit your limit · resets 3pm (Europe/London)"), Some(None));
        assert_eq!(limit(ProviderId::Codex, "Codex could not finish its turn: usage limit reached"), Some(None));
        assert_eq!(
            limit(ProviderId::Codex, "You've hit your usage limit. Upgrade to Pro or try again in 1 day 2 hours 5 minutes."),
            Some(Some(now + 86_400 + 2 * 3_600 + 5 * 60))
        );
        assert_eq!(limit(ProviderId::Codex, "You've hit your usage limit. Try again in 3h 20m."), Some(Some(now + 3 * 3_600 + 20 * 60)));
        assert_eq!(limit(ProviderId::Codex, "usage limit reached; resets at 2025-12-15T13:00:00Z"), Some(Some(1_765_803_600)));
        assert_eq!(limit(ProviderId::Antigravity, "RESOURCE_EXHAUSTED: Quota exceeded for quota metric 'Generate Content'"), Some(None));
        assert_eq!(limit(ProviderId::Grok, "Grok Build could not finish its turn: 429 Too Many Requests"), Some(None));
        assert_eq!(limit(ProviderId::Grok, "You are out of credits for this period."), Some(None));
        // What is not a limit of the account is not one.
        for (id, error) in [
            (ProviderId::Codex, "error: model gpt-stand-in is overloaded"),
            (ProviderId::Codex, "exceeded retry limit, last status: 429 Too Many Requests"),
            (ProviderId::Claude, "Not logged in"),
            (ProviderId::Claude, "API Error: 529 Overloaded"),
            (ProviderId::Antigravity, "Couldn't start session: ..."),
            (ProviderId::Grok, "Connection reset by peer"),
        ] {
            assert_eq!(limit(id, error), None, "{error}");
        }
        // A time long past or far ahead is no reset time.
        assert_eq!(limit(ProviderId::Claude, "Claude AI usage limit reached|1000000000"), Some(None));
    }

    #[test]
    fn claude_models_listed() {
        let entry = |value: &str, resolved: &str, name: &str, about: &str, efforts: &[&str]| {
            json!({"value": value, "resolvedModel": resolved, "displayName": name, "description": about, "supportsEffort": true, "supportedEffortLevels": efforts})
        };
        let all = ["low", "medium", "high", "xhigh", "max"];
        // What Claude Code answers `initialize` with, and a model only some accounts have.
        let said = json!({"models": [
            entry("default", "claude-opus-5-5", "Default (recommended)", "Use the default model (currently Opus 5.5) · $4/$20 per Mtok", &all),
            entry("claude-fable-5-2[1m]", "claude-fable-5-2", "Fable", "Fable 5.2 · Most capable for your hardest and longest-running tasks", &all),
            entry("opus", "claude-opus-5-5", "Opus", "Opus 5.5 · Best for everyday, complex tasks · $4/$20 per Mtok", &all),
            entry("claude-mythos-5-2", "claude-mythos-5-2", "Mythos", "Mythos 5.2 · For approved organizations", &["high", "max"]),
            entry("haiku", "claude-haiku-5-5", "Haiku", "Fastest for quick answers", &[]),
        ]});
        let listed = claude_models(&said).unwrap();
        let told: Vec<(&str, &str)> = listed.iter().map(|model| (model.id.as_str(), model.label.as_str())).collect();
        // Every model it lists, by the name its own picker shows, the one it uses by default first.
        assert_eq!(told, [("opus", "Opus 5.5"), ("claude-fable-5-2[1m]", "Fable 5.2"), ("claude-mythos-5-2", "Mythos 5.2"), ("haiku", "Haiku")]);
        // The one its default entry stands for is marked as its default, and no other.
        assert_eq!(listed.iter().map(|model| model.default).collect::<Vec<_>>(), [true, false, false, false]);
        assert_eq!((listed[0].efforts.as_slice(), listed[2].efforts.as_slice(), listed[3].efforts.is_empty()), (&all.map(str::to_owned)[..], &["high".to_owned(), "max".to_owned()][..], true));
        // A default that no other entry names stays, first, and runs as the CLI's default.
        let alone = json!({"models": [said["models"][1].clone(), entry("default", "claude-next-6", "Default (recommended)", "Use the default model", &all)]});
        let told: Vec<String> = claude_models(&alone).unwrap().into_iter().map(|model| format!("{} {}", model.id, model.label)).collect();
        assert_eq!(told, ["default Default (recommended)", "claude-fable-5-2[1m] Fable 5.2"]);
        assert!(claude_models(&alone).unwrap()[0].default);
        // Without a default entry, none is marked.
        let unmarked = json!({"models": [said["models"][1].clone(), said["models"][2].clone()]});
        assert!(claude_models(&unmarked).unwrap().iter().all(|model| !model.default));
        // An answer without models is no list, and nothing stands in for it.
        assert_eq!(claude_models(&json!({"commands": []})), None);
        assert_eq!(claude_models(&json!({"models": []})), None);
        // A seat kept by a model's short name still means the model the CLI lists by its whole one.
        let found = |id: &str| crate::model::listed(&listed, id).map(|model| model.id.as_str());
        assert_eq!((found("fable"), found("opus"), found("mythos"), found("sonnet"), found("")), (Some("claude-fable-5-2[1m]"), Some("opus"), Some("claude-mythos-5-2"), None, None));
    }

    #[test]
    fn grok_models_listed() {
        let listed =
            grok_models("You are logged in with grok.com.\n\nDefault model: grok-4.6\n\nAvailable models:\n  * grok-4.6 (default)\n  - grok-4.5\n").unwrap();
        assert_eq!(listed.iter().map(|model| model.id.as_str()).collect::<Vec<_>>(), ["grok-4.6", "grok-4.5"]);
        // That list names no efforts: none is made up for a model.
        assert!(listed[0].efforts.is_empty());
        // The names and the efforts are the ones version 1.0.106 gives in its answer to `initialize`, each model its own.
        let effort = |value: &str, label: &str, default: bool| json!({"id": value, "value": value, "label": label, "description": "As the menu says it.", "default": default});
        let said = json!({"protocolVersion": 1, "_meta": {"agentVersion": "1.0.106", "modelState": {"currentModelId": "grok-4.6", "availableModels": [
            {"modelId": "grok-4.6", "name": "Grok 4.6", "_meta": {"totalContextTokens": 256000, "supportsReasoningEffort": true, "reasoningEffort": "high",
                "reasoningEfforts": [effort("xhigh", "Extra High", false), effort("high", "High", true), effort("medium", "Medium", false), effort("low", "Low", false)]}},
            {"modelId": "grok-4.5", "name": "Grok 4.5", "_meta": {"supportsReasoningEffort": true, "reasoningEffort": "high",
                "reasoningEfforts": [effort("high", "High", true), effort("medium", "Medium", false), effort("low", "Low", false)]}},
            {"modelId": "grok-unlisted", "name": "Not in the list", "_meta": {}},
        ]}}});
        let mut told = listed.clone();
        grok_told(&mut told, &said);
        assert_eq!(
            told.iter().map(|model| (model.id.as_str(), model.label.as_str(), model.efforts.join(" "))).collect::<Vec<_>>(),
            [("grok-4.6", "Grok 4.6", "low medium high xhigh".to_owned()), ("grok-4.5", "Grok 4.5", "low medium high".to_owned())]
        );
        // An answer that says nothing of the models leaves them as they were listed.
        let mut untold = listed.clone();
        grok_told(&mut untold, &json!({"protocolVersion": 1}));
        assert_eq!(untold, listed);
        // Its default comes first, wherever it lists it.
        let listed = grok_models("You are logged in with grok.com.\n\nAvailable models:\n  - grok-4.7-fast\n  * grok-4.7 (default)\n  - grok-4.6\n").unwrap();
        assert_eq!(listed.iter().map(|model| model.id.as_str()).collect::<Vec<_>>(), ["grok-4.7", "grok-4.7-fast", "grok-4.6"]);
        // The one marked `*` is its default, and no other.
        assert_eq!(listed.iter().map(|model| model.default).collect::<Vec<_>>(), [true, false, false]);
        // Signed in with a key, and its models could not be asked for: still signed in.
        assert_eq!(grok_models("You are using XAI_API_KEY.\n\n"), Some(Vec::new()));
        // ANSI escapes are stripped cleanly and expired/unauthenticated outputs are rejected.
        assert!(grok_models("\x1b[32mYou are logged in with grok.com.\x1b[0m\n  * grok-4.7 (default)\n").is_some());
        assert_eq!(grok_models("You are not authenticated.\n\nDefault model: grok-4.6\n\nAvailable models:\n  * grok-4.6 (default)\n"), None);
        assert_eq!(grok_models("Error: Session expired. Please run `grok login`.\n"), None);
        assert_eq!(grok_models("Something unexpected happened.\n"), None);
        assert_eq!(grok_models(""), None);
        assert!(is_auth_error("HTTP 401 Unauthorized: token expired"));
        assert!(!is_auth_error("Connection reset by peer"));
    }

    /// A sandbox that does not start says so, naming it, rather than letting the turn run without it.
    #[tokio::test]
    async fn a_sandbox_that_cannot_start_says_so() {
        let true_ = || vec!["-p".into(), "(version 1)\n(allow default)\n(deny no-such-operation)".into(), "/usr/bin/true".into()];
        let missing = sandbox_starts(Path::new("/nowhere/sandbox-exec"), true_()).await.unwrap_err();
        assert!(missing.starts_with("OpenCode's sandbox could not start on this Mac, so the turn did not run: /nowhere/sandbox-exec could not be run"), "{missing}");
        if crate::sandbox::HERE {
            let refused = sandbox_starts(Path::new(crate::sandbox::PROGRAM), true_()).await.unwrap_err();
            assert_eq!(refused, "OpenCode's sandbox could not start on this Mac, so the turn did not run: unbound variable: no-such-operation at <input string>, line 3, column 7.".to_owned(), "{refused}");
        }
    }

    #[test]
    fn command_lines() {
        let folder = Path::new("/work");
        let turn = |provider, access, session| Turn {
            provider,
            model: "m",
            effort: DEFAULT,
            fast: false,
            access,
            folder,
            extra_folders: &[],
            session,
            prompt: "Do it.",
            images: &[],
            browser: None,
            browser_mcp_config: None,
            bridge: None,
            live: None,
            teammates: false,
            system: None,
            apart: false,
            asks: false,
            sandbox: None,
        };
        let line = |turn: Turn| arguments(&turn).unwrap().0.join(" ");
        assert_eq!(
            line(turn(ProviderId::Claude, Access::Auto, Some("s-1"))),
            "-p --output-format stream-json --verbose --permission-prompts none --permission-mode auto --model m --resume s-1"
        );
        assert_eq!(
            line(turn(ProviderId::Codex, Access::Auto, Some("t-1"))),
            "exec --json --skip-git-repo-check --color never -c approval_policy=\"never\" --sandbox workspace-write -c sandbox_mode=\"workspace-write\" --model m resume t-1 -"
        );
        assert_eq!(
            line(turn(ProviderId::Codex, Access::Read, Some("t-1"))),
            "exec --json --skip-git-repo-check --color never -c approval_policy=\"never\" --sandbox read-only -c sandbox_mode=\"read-only\" --model m resume t-1 -"
        );
        assert_eq!(
            line(turn(ProviderId::Codex, Access::Read, None)),
            "exec --json --skip-git-repo-check --color never -c approval_policy=\"never\" --sandbox read-only --model m -"
        );
        assert_eq!(
            line(turn(ProviderId::Antigravity, Access::Full, Some("c-1"))),
            "-p Do it. --output-format stream-json --mode auto --dangerously-skip-permissions --model m --conversation c-1"
        );
        assert_eq!(
            line(turn(ProviderId::Grok, Access::Auto, Some("g-1"))),
            "--single=Do it. --output-format streaming-json --permission-mode auto --always-approve --sandbox workspace --model m --resume g-1"
        );
        assert_eq!(
            line(turn(ProviderId::Grok, Access::Read, None)),
            "--single=Do it. --output-format streaming-json --permission-mode plan --sandbox read-only --model m"
        );
        assert_eq!(
            line(turn(ProviderId::Grok, Access::Full, None)),
            "--single=Do it. --output-format streaming-json --permission-mode bypassPermissions --always-approve --sandbox off --model m"
        );
        let default = Turn { model: DEFAULT, ..turn(ProviderId::Claude, Access::Read, None) };
        assert_eq!(line(default), "-p --output-format stream-json --verbose --permission-prompts none --permission-mode plan");
        // A command first in a new session: the brief goes to the system prompt.
        let commanded = |provider| Turn { prompt: "/goal tests pass", system: Some("You are lead."), ..turn(provider, Access::Read, None) };
        assert_eq!(
            line(commanded(ProviderId::Claude)),
            "-p --output-format stream-json --verbose --permission-prompts none --permission-mode plan --model m --append-system-prompt You are lead."
        );
        assert_eq!(
            line(commanded(ProviderId::Grok)),
            "--single=/goal tests pass --output-format streaming-json --permission-mode plan --sandbox read-only --model m --rules You are lead."
        );
        assert!(goal(ProviderId::Claude).is_some() && goal(ProviderId::Grok).is_some());
        assert!(goal(ProviderId::Codex).is_none() && goal(ProviderId::Antigravity).is_none() && goal(ProviderId::OpenCode).is_none());
        // A lead with teammates runs without Claude Code's own sub-agents, and the other CLIs as they are.
        // Claude Code asks the person on Auto, where the turn's questions are shown: over its own stream, which it
        // then reads from. On Read, on Full access and as a lead it asks nothing.
        let asking = |access, lead| Turn { asks: true, bridge: Some(BridgeEnv { port: 1, token: "t", lead }), ..turn(ProviderId::Claude, access, None) };
        assert_eq!(
            line(asking(Access::Auto, false)),
            "-p --output-format stream-json --verbose --permission-prompts host --permission-prompt-tool stdio --permission-mode auto --input-format stream-json --model m"
        );
        assert!(line(asking(Access::Read, false)).contains("--permission-prompts none --permission-mode plan --model"));
        assert!(line(asking(Access::Full, false)).contains("--permission-prompts none --permission-mode bypassPermissions --model"));
        assert!(line(asking(Access::Auto, true)).contains("--permission-prompts none --permission-mode dontAsk --model"));
        // Codex asks through a hook it is told with the run, and to trust: on Auto only, and not as a lead. The
        // others ask nothing yet.
        let codex = |access, lead| Turn { asks: true, bridge: Some(BridgeEnv { port: 1, token: "t", lead }), ..turn(ProviderId::Codex, access, None) };
        let asked = line(codex(Access::Auto, false));
        assert!(asked.starts_with("exec --json --skip-git-repo-check --color never -c approval_policy=\"on-request\" --sandbox workspace-write --model m "));
        let (hook, trusted) = codex_hook(&bridge_binary().unwrap(), cfg!(windows));
        assert!(asked.ends_with(&format!(" -c {hook} -c {trusted} -")));
        for quiet in [codex(Access::Read, false), codex(Access::Full, false), codex(Access::Auto, true)] {
            let told = line(quiet);
            assert!(told.contains("approval_policy=\"never\"") && !told.contains("hooks."), "{told}");
        }
        assert_eq!(line(Turn { asks: true, ..turn(ProviderId::Grok, Access::Auto, None) }), line(turn(ProviderId::Grok, Access::Auto, None)));
        // The hook is this program, as the shell that runs it reads it, and trusted by the hash Codex 0.178.0 gives
        // it (its `hooks/list`).
        let (hook, trusted) = codex_hook("/Applications/Umbratic.app/Contents/MacOS/umbratic-engine", false);
        assert_eq!(
            hook,
            "hooks.PermissionRequest=[{matcher=\".*\",hooks=[{type=\"command\",command=\"'/Applications/Umbratic.app/Contents/MacOS/umbratic-engine' --ask\",timeout=86400}]}]"
        );
        assert_eq!(trusted, "hooks.state={\"/<session-flags>/config.toml:permission_request:0:0\"={trusted_hash=\"sha256:ac60e3aa191bfd1bf84ed56a57dc3ae7fba6960d0338a59ec1f63de03042be33\"}}");
        let (hook, trusted) = codex_hook("C:\\Program Files\\Umbratic\\umbratic-engine.exe", true);
        assert!(hook.contains("command=\"\\\"C:\\\\Program Files\\\\Umbratic\\\\umbratic-engine.exe\\\" --ask\""), "{hook}");
        assert!(trusted.starts_with("hooks.state={\"C:\\\\<session-flags>\\\\config.toml:permission_request:0:0\"={trusted_hash=\"sha256:"), "{trusted}");
        assert!(codex_hook("/it's/engine", false).0.contains("command=\"'/it'\\\\''s/engine' --ask\""));
        let leading = |provider| Turn { teammates: true, ..turn(provider, Access::Auto, None) };
        assert_eq!(
            line(leading(ProviderId::Claude)),
            "-p --output-format stream-json --verbose --permission-prompts none --permission-mode auto --model m --disallowedTools Task,Agent,Workflow"
        );
        assert_eq!(line(leading(ProviderId::Codex)), line(turn(ProviderId::Codex, Access::Auto, None)));
        assert_eq!(
            line(turn(ProviderId::Claude, Access::Full, None)),
            "-p --output-format stream-json --verbose --permission-prompts none --permission-mode bypassPermissions --model m"
        );
        assert_eq!(
            line(turn(ProviderId::Codex, Access::Full, Some("t-2"))),
            "exec --json --skip-git-repo-check --color never -c approval_policy=\"never\" --dangerously-bypass-approvals-and-sandbox -c sandbox_mode=\"danger-full-access\" --model m resume t-2 -"
        );
        // Antigravity may read what its MCP tools take, in its own folder outside the one it works in.
        let tools = antigravity_tools_rule();
        assert!(tools.starts_with("read_file(") && tools.ends_with("/.gemini/antigravity-cli/mcp)"));
        assert_eq!(
            line(turn(ProviderId::Antigravity, Access::Read, None)),
            format!("-p Do it. --output-format stream-json --mode plan --sandbox --settings {{\"permissions\":{{\"allow\":[\"{tools}\"]}}}} --model m")
        );
        assert_eq!(
            line(turn(ProviderId::Antigravity, Access::Auto, None)),
            format!("-p Do it. --output-format stream-json --mode auto --sandbox --settings {{\"permissions\":{{\"allow\":[\"{tools}\"]}},\"toolPermission\":\"proceed-in-sandbox\"}} --model m")
        );
    }

    /// A channel's extra folders go to each CLI that takes folders besides the one it works in; OpenCode takes none.
    #[test]
    fn extra_folders_go_to_each_cli() {
        let extra = ["/docs".to_owned(), "/api".to_owned()];
        let turn = |provider, access, session| Turn {
            provider,
            model: "m",
            effort: DEFAULT,
            fast: false,
            access,
            folder: Path::new("/work"),
            extra_folders: &extra,
            session,
            prompt: "Do it.",
            images: &[],
            browser: None,
            browser_mcp_config: None,
            bridge: None,
            live: None,
            teammates: false,
            system: None,
            apart: false,
            asks: false,
            sandbox: None,
        };
        let line = |turn: Turn| arguments(&turn).unwrap().0.join(" ");
        assert_eq!(
            line(turn(ProviderId::Claude, Access::Auto, Some("s-1"))),
            "-p --output-format stream-json --verbose --permission-prompts none --permission-mode auto --model m --add-dir /docs --add-dir /api --resume s-1"
        );
        assert_eq!(
            line(turn(ProviderId::Codex, Access::Auto, Some("t-1"))),
            "exec --json --skip-git-repo-check --color never -c approval_policy=\"never\" --sandbox workspace-write -c sandbox_mode=\"workspace-write\" --model m --add-dir /docs --add-dir /api resume t-1 -"
        );
        // Codex's read-only sandbox reads them already.
        assert!(!line(turn(ProviderId::Codex, Access::Read, None)).contains("--add-dir"));
        assert_eq!(
            line(turn(ProviderId::Antigravity, Access::Full, Some("c-1"))),
            "-p Do it. --output-format stream-json --mode auto --dangerously-skip-permissions --add-dir /docs --add-dir /api --model m --conversation c-1"
        );
        assert_eq!(
            line(turn(ProviderId::Grok, Access::Read, None)),
            "--single=Do it. --output-format streaming-json --permission-mode plan --sandbox read-only --model m --add-dir /docs --add-dir /api"
        );
        assert!(!opencode_arguments(&turn(ProviderId::OpenCode, Access::Auto, None), false).iter().any(|word| word.contains("/docs")));
        // A picture in one of them is not added twice.
        let images = [MessageImage { path: "/docs/shot.png".to_owned(), media_type: "image/png".to_owned() }];
        let pictured = line(Turn { images: &images, ..turn(ProviderId::Antigravity, Access::Full, None) });
        assert_eq!(pictured.matches("--add-dir /docs").count(), 1, "{pictured}");
    }

    /// A turn the person can write to as it runs: Claude Code is given its messages a line each and says each one
    /// it read. What it never read is for the next turn.
    #[test]
    fn written_to_as_it_runs() {
        let steering = Steering::default();
        // No CLI reads yet.
        assert!(!steering.write("early", "said early", "early", &[]));
        let turn = Turn {
            provider: ProviderId::Claude,
            model: "m",
            effort: DEFAULT,
            fast: false,
            access: Access::Auto,
            folder: Path::new("/work"),
            extra_folders: &[],
            session: Some("s-1"),
            prompt: "Do it.",
            images: &[],
            browser: None,
            browser_mcp_config: None,
            bridge: None,
            live: Some(&steering),
            teammates: false,
            system: None,
            apart: false,
            asks: false,
            sandbox: None,
        };
        let (arguments, stdin) = arguments(&turn).unwrap();
        assert_eq!(
            arguments.join(" "),
            "-p --output-format stream-json --verbose --permission-prompts none --permission-mode auto --input-format stream-json --replay-user-messages --model m --resume s-1"
        );
        let prompt: Value = serde_json::from_str(stdin.as_deref().unwrap().trim()).unwrap();
        assert_eq!(prompt, json!({"type": "user", "message": {"role": "user", "content": [{"type": "text", "text": "Do it."}]}}));

        let mut written = steering.open();
        assert!(steering.write("one", "said one", "one", &[]));
        assert!(steering.write("two", "said two", "two", &[]));
        let line: Value = serde_json::from_str(written.try_recv().unwrap().trim()).unwrap();
        assert_eq!(line["message"]["content"], json!([{"type": "text", "text": "said one"}]));
        // The first message it says it read is the prompt it was started with, the next the person's first.
        let read_one = json!({"type": "user", "isReplay": true});
        assert!(steering.hears(&read_one) && steering.hears(&read_one));
        // Once it has answered it is written to no more.
        assert!(!steering.hears(&json!({"type": "result", "result": "Done."})));
        assert!(!steering.write("three", "said three", "three", &[]));
        assert!(written.try_recv().is_ok() && written.try_recv().is_err());
        let (unread, read) = steering.end();
        assert_eq!(unread.iter().map(|written| written.body.as_str()).collect::<Vec<_>>(), ["two"]);
        assert_eq!(read, ["one"]);

        // A CLI that ended without reading what it was written leaves it unread, whatever the next one reads.
        let _first = steering.open();
        assert!(steering.write("four", "said four", "four", &[]));
        let _second = steering.open();
        assert!(steering.write("five", "said five", "five", &[]));
        assert!(steering.hears(&read_one) && steering.hears(&read_one));
        let (unread, read) = steering.end();
        assert_eq!(unread.iter().map(|written| written.body.as_str()).collect::<Vec<_>>(), ["four"]);
        assert_eq!(read, ["five"]);

        // One that answered while a command it left in the background still runs reads on, until that has ended
        // and it has answered again.
        let background = |tasks: Value| json!({"type": "system", "subtype": "background_tasks_changed", "tasks": tasks});
        let _waiting = steering.open();
        steering.hears(&background(json!([{"task_id": "b1"}])));
        steering.hears(&json!({"type": "result", "result": "It runs."}));
        assert!(steering.write("six", "said six", "six", &[]));
        steering.hears(&json!({"type": "assistant"}));
        steering.hears(&background(json!([])));
        assert!(steering.write("seven", "said seven", "seven", &[]));
        steering.hears(&json!({"type": "result", "result": "It ended."}));
        assert!(!steering.write("eight", "said eight", "eight", &[]));
        // One whose command ends after its answer is written to no more: it says so, and ends.
        let _waiting = steering.open();
        steering.hears(&background(json!([{"task_id": "b2"}])));
        steering.hears(&json!({"type": "result", "result": "It runs."}));
        steering.hears(&background(json!([])));
        assert!(!steering.write("nine", "said nine", "nine", &[]));
    }

    /// Antigravity's sandbox is told where a worktree's repository keeps its history, outside the folder.
    #[test]
    fn antigravity_reaches_a_worktrees_history() {
        let dir = tempfile::tempdir().unwrap();
        let (repo, worktree) = (dir.path().join("repo"), dir.path().join("trees").join("team"));
        let own = repo.join(".git").join("worktrees").join("team");
        std::fs::create_dir_all(&own).unwrap();
        std::fs::create_dir_all(worktree.join("src")).unwrap();
        std::fs::create_dir_all(repo.join("docs")).unwrap();
        std::fs::write(own.join("commondir"), "../..\n").unwrap();
        std::fs::write(worktree.join(".git"), format!("gitdir: {}\n", own.display().to_string().replace('\\', "/"))).unwrap();

        assert_eq!(history_outside(&repo), None);
        assert_eq!(history_outside(&repo.join("docs")), Some(repo.join(".git")));
        assert_eq!(history_outside(&worktree), Some(repo.join(".git")));
        assert_eq!(history_outside(&worktree.join("src")), Some(repo.join(".git")));
        let tools = antigravity_tools_rule();
        let settings: Value = serde_json::from_str(&antigravity_settings(&repo, false)).unwrap();
        assert_eq!(settings, json!({"toolPermission": "proceed-in-sandbox", "permissions": {"allow": [tools]}}));
        let settings: Value = serde_json::from_str(&antigravity_settings(&worktree, false)).unwrap();
        let history = repo.join(".git").display().to_string().replace('\\', "/");
        assert_eq!(settings, json!({"toolPermission": "proceed-in-sandbox", "permissions": {"allow": [tools, format!("write_file({history})")]}}));
    }

    #[test]
    fn installed_browsers_are_found_where_playwright_looks() {
        let mac_chrome = "/Applications/Google Chrome.app/Contents/MacOS/Google Chrome";
        let mac_edge = "/Applications/Microsoft Edge.app/Contents/MacOS/Microsoft Edge";
        let none = |_: &str| None;
        let on_mac = |files: &[&str]| browsers_on("macos", none, |path| files.contains(&path));
        assert_eq!(on_mac(&[mac_chrome, mac_edge]), [Browser::Chrome, Browser::Edge]);
        assert_eq!(on_mac(&[mac_edge]), [Browser::Edge]);
        assert_eq!(on_mac(&[]), []);
        assert_eq!(browsers_on("linux", none, |path| path == "/opt/microsoft/msedge/msedge"), [Browser::Edge]);
        assert_eq!(browsers_on("linux", none, |path| path == "/opt/google/chrome/chrome"), [Browser::Chrome]);

        let env = |name: &str| match name {
            "LOCALAPPDATA" => Some("C:\\Users\\a\\AppData\\Local".to_owned()),
            "PROGRAMFILES" => Some("C:\\Program Files".to_owned()),
            "PROGRAMFILES(X86)" => Some("C:\\Program Files (x86)".to_owned()),
            "HOMEDRIVE" => Some("D:".to_owned()),
            _ => None,
        };
        let on_windows = |files: &[&str]| browsers_on("windows", env, |path| files.contains(&path));
        assert_eq!(on_windows(&["C:\\Users\\a\\AppData\\Local\\Google\\Chrome\\Application\\chrome.exe"]), [Browser::Chrome]);
        assert_eq!(on_windows(&["D:\\Program Files (x86)\\Google\\Chrome\\Application\\chrome.exe"]), [Browser::Chrome]);
        assert_eq!(on_windows(&["C:\\Program Files (x86)\\Microsoft\\Edge\\Application\\msedge.exe"]), [Browser::Edge]);
        assert_eq!(on_windows(&[mac_chrome]), []);
    }

    #[test]
    fn browser_in_effect_for_each_choice_and_what_is_installed() {
        use Browser::{Chrome, Chromium, Edge};
        let all: [&[Browser]; 4] = [&[Chrome, Edge], &[Chrome], &[Edge], &[]];
        // Never chosen: Google Chrome if installed, else Microsoft Edge, else Chromium.
        let unchosen = all.map(|installed| browser_in_effect(None, installed));
        assert_eq!(unchosen, [Chrome, Chrome, Edge, Chromium]);
        // Chromium is always there to choose: it is downloaded when it is not.
        assert_eq!(all.map(|installed| browser_in_effect(Some(Chromium), installed)), [Chromium; 4]);
        // A browser chosen and then removed from the computer gives way as if none was chosen.
        assert_eq!(all.map(|installed| browser_in_effect(Some(Chrome), installed)), [Chrome, Chrome, Edge, Chromium]);
        assert_eq!(all.map(|installed| browser_in_effect(Some(Edge), installed)), [Edge, Chrome, Edge, Chromium]);
    }

    #[test]
    fn playwright_keeps_its_browsers_in_its_cache() {
        let env = |pairs: &'static [(&'static str, &'static str)]| move |name: &str| pairs.iter().find(|(key, _)| *key == name).map(|(_, value)| (*value).to_owned());
        assert_eq!(playwright_browsers_on("macos", env(&[("HOME", "/Users/a")])), Path::new("/Users/a/Library/Caches/ms-playwright"));
        assert_eq!(playwright_browsers_on("linux", env(&[("HOME", "/home/a")])), Path::new("/home/a/.cache/ms-playwright"));
        assert_eq!(playwright_browsers_on("linux", env(&[("HOME", "/home/a"), ("XDG_CACHE_HOME", "/c")])), Path::new("/c/ms-playwright"));
        assert_eq!(playwright_browsers_on("windows", env(&[("LOCALAPPDATA", "C:\\Users\\a\\AppData\\Local")])), Path::new("C:\\Users\\a\\AppData\\Local").join("ms-playwright"));
        assert_eq!(playwright_browsers_on("macos", env(&[("HOME", "/Users/a"), ("PLAYWRIGHT_BROWSERS_PATH", "/scratch")])), Path::new("/scratch"));
        // "0" keeps them beside the package, which an `npx` package has none of: its cache is where they go.
        assert_eq!(playwright_browsers_on("macos", env(&[("HOME", "/Users/a"), ("PLAYWRIGHT_BROWSERS_PATH", "0")])), Path::new("/Users/a/Library/Caches/ms-playwright"));
    }

    /// Lays out Chromium in `browsers` as Playwright's installer leaves it.
    pub fn place_chromium(browsers: &Path) -> PathBuf {
        let folder = browsers.join(CHROMIUM_FOLDER);
        let build = if cfg!(windows) { "chrome-headless-shell-win64" } else if cfg!(target_os = "macos") { "chrome-headless-shell-mac-x64" } else { "chrome-headless-shell-linux64" };
        let program = folder.join(build).join(if cfg!(windows) { "chrome-headless-shell.exe" } else { "chrome-headless-shell" });
        std::fs::create_dir_all(program.parent().unwrap()).unwrap();
        std::fs::write(&program, "").unwrap();
        std::fs::write(folder.join("INSTALLATION_COMPLETE"), "").unwrap();
        program
    }

    #[test]
    fn chromium_is_downloaded_once_playwright_marked_it_complete() {
        let dir = tempfile::tempdir().unwrap();
        assert_eq!(chromium_in(dir.path()), None);
        assert_eq!(playwright_mcp_command(Browser::Chromium, dir.path()), None);
        let program = place_chromium(dir.path());
        assert_eq!(chromium_in(dir.path()), Some(program.clone()));
        // Half there, as a download that was stopped leaves it.
        std::fs::remove_file(dir.path().join(CHROMIUM_FOLDER).join("INSTALLATION_COMPLETE")).unwrap();
        assert_eq!(chromium_in(dir.path()), None);
        // Google Chrome and Microsoft Edge need nothing downloaded.
        assert!(playwright_mcp_command(Browser::Chrome, dir.path()).is_some());
        assert!(playwright_mcp_command(Browser::Edge, dir.path()).is_some());
    }

    #[test]
    fn browser_command_for_each_browser() {
        let line = |browser, windows| {
            let (command, args) = browser_command(browser, Path::new("/cache/chromium_headless_shell-1259/chrome-headless-shell"), windows);
            std::iter::once(command).chain(args).collect::<Vec<_>>()
        };
        let server = ["-y", "@playwright/mcp@0.0.87", "--headless", "--isolated"];
        let shell = ["--browser", "chromium", "--executable-path", "/cache/chromium_headless_shell-1259/chrome-headless-shell"];
        assert_eq!(line(Browser::Chrome, false), [&["npx"][..], &server].concat());
        assert_eq!(line(Browser::Edge, false), [&["npx"][..], &server, &["--browser", "msedge"]].concat());
        assert_eq!(line(Browser::Chromium, false), [&["npx"][..], &server, &shell].concat());
        assert_eq!(line(Browser::Chrome, true), [&["cmd", "/c", "npx"][..], &server].concat());
        assert_eq!(line(Browser::Edge, true), [&["cmd", "/c", "npx"][..], &server, &["--browser", "msedge"]].concat());
        assert_eq!(line(Browser::Chromium, true), [&["cmd", "/c", "npx"][..], &server, &shell].concat());
        // The installer that downloads Chromium is the very server version that runs it.
        assert_eq!(PLAYWRIGHT_MCP, server[1]);
    }

    #[test]
    fn download_progress_is_read_from_the_installer() {
        assert_eq!(download_percent("|■■■■■■■■■■■■■■■■■■■■■■■■■■■■■■■■                                                |  40% of 102.6 MiB"), Some(40));
        assert_eq!(download_percent("|                                                                                |   0% of 1.4 MiB"), Some(0));
        assert_eq!(download_percent("|■■■■■■■■■■■■■■■■■■■■■■■■■■■■■■■■■■■■■■■■■■■■■■■■■■■■■■■■■■■■■■■■■■■■■■■■■■■■■■■■| 100% of 102.6 MiB"), Some(100));
        assert_eq!(download_percent("Downloading Chrome Headless Shell 160.0.8195.19 (playwright chromium-headless-shell v1259) from https://cdn.playwright.dev/x.zip"), None);
        assert_eq!(
            download_failure("Error: Download failed: server closed connection. URL: https://cdn.playwright.dev/builds/cft/x.zip").as_deref(),
            Some("Download failed: server closed connection")
        );
        assert_eq!(download_failure("    at IncomingMessage.emit (node:events:509:20)"), None);
    }

    #[test]
    fn browser_mcp_arguments_and_config() {
        let dir = tempfile::tempdir().unwrap();
        let browser = browser_command(Browser::Chromium, &dir.path().join("chrome-headless-shell"), false);
        let cfg = ensure_claude_mcp_config(dir.path(), Some(&browser), false).unwrap().unwrap();
        assert_eq!(cfg.file_name().unwrap(), "playwright-mcp.json");
        let parsed: Value = serde_json::from_str(&std::fs::read_to_string(&cfg).unwrap()).unwrap();
        let (expected_cmd, expected_args) = browser.clone();
        assert_eq!(parsed["mcpServers"][BROWSER_MCP_NAME]["command"], expected_cmd);
        assert_eq!(parsed["mcpServers"][BROWSER_MCP_NAME]["args"], json!(expected_args));

        let folder = Path::new("/work");
        let claude = arguments(&Turn {
            provider: ProviderId::Claude,
            model: "m",
            effort: DEFAULT,
            fast: false,
            access: Access::Auto,
            folder,
            extra_folders: &[],
            session: Some("s-1"),
            prompt: "Browse.",
            images: &[],
            browser: Some(&browser),
            browser_mcp_config: Some(&cfg),
            bridge: None,
            live: None,
            teammates: false,
            system: None,
            apart: false,
            asks: false,
            sandbox: None,
        })
        .unwrap()
        .0;
        assert!(claude.windows(2).any(|w| w == ["--mcp-config", cfg.to_str().unwrap()]));

        let codex = arguments(&Turn {
            provider: ProviderId::Codex,
            model: "m",
            effort: DEFAULT,
            fast: false,
            access: Access::Auto,
            folder,
            extra_folders: &[],
            session: Some("t-1"),
            prompt: "Browse.",
            images: &[],
            browser: Some(&browser),
            browser_mcp_config: None,
            bridge: None,
            live: None,
            teammates: false,
            system: None,
            apart: false,
            asks: false,
            sandbox: None,
        })
        .unwrap()
        .0;
        let codex_joined = codex.join(" ");
        assert!(codex_joined.contains(&format!("-c mcp_servers.{BROWSER_MCP_NAME}.command=\"{expected_cmd}\"")));
        let args_toml = expected_args.iter().map(|arg| format!("\"{}\"", toml_escape(arg))).collect::<Vec<_>>().join(",");
        assert!(codex.contains(&format!("mcp_servers.{BROWSER_MCP_NAME}.args=[{args_toml}]")));
        assert!(codex_joined.find("mcp_servers.").unwrap() < codex_joined.find("resume t-1").unwrap());
    }

    #[test]
    fn direct_bridge_mcp_arguments_and_configs() {
        let dir = tempfile::tempdir().unwrap();
        assert_eq!(ensure_claude_mcp_config(dir.path(), None, false).unwrap(), None);

        let bridge_only = ensure_claude_mcp_config(dir.path(), None, true).unwrap().unwrap();
        assert_eq!(bridge_only.file_name().unwrap(), "umbratic-mcp.json");
        let raw_only = std::fs::read_to_string(&bridge_only).unwrap();
        assert!(!raw_only.contains(crate::mcp::ENV_TOKEN));
        assert!(!raw_only.contains(crate::mcp::ENV_PORT));
        let parsed_only: Value = serde_json::from_str(&raw_only).unwrap();
        assert!(parsed_only["mcpServers"].get(BROWSER_MCP_NAME).is_none());
        assert_eq!(parsed_only["mcpServers"][UMBRATIC_MCP_NAME]["args"], json!(["--mcp-bridge"]));

        let browser = browser_command(Browser::Chrome, Path::new(""), false);
        let both = ensure_claude_mcp_config(dir.path(), Some(&browser), true).unwrap().unwrap();
        assert_eq!(both.file_name().unwrap(), "direct-mcp.json");
        let parsed_both: Value = serde_json::from_str(&std::fs::read_to_string(&both).unwrap()).unwrap();
        assert!(parsed_both["mcpServers"].get(BROWSER_MCP_NAME).is_some());
        assert!(parsed_both["mcpServers"].get(UMBRATIC_MCP_NAME).is_some());

        let folder = Path::new("/work");
        let bridge = Some(BridgeEnv { port: 43210, token: "ephemeral-token", lead: false });
        let claude = arguments(&Turn {
            provider: ProviderId::Claude,
            model: "m",
            effort: DEFAULT,
            fast: false,
            access: Access::Auto,
            folder,
            extra_folders: &[],
            session: Some("s-1"),
            prompt: "Coordinate.",
            images: &[],
            browser: None,
            browser_mcp_config: Some(&bridge_only),
            bridge,
            live: None,
            teammates: false,
            system: None,
            apart: false,
            asks: false,
            sandbox: None,
        })
        .unwrap()
        .0;
        assert_eq!(claude.iter().filter(|arg| arg.as_str() == "--mcp-config").count(), 1);
        assert!(claude.windows(2).any(|w| w == ["--mcp-config", bridge_only.to_str().unwrap()]));
        assert!(!claude.join(" ").contains("ephemeral-token"));

        let codex = arguments(&Turn {
            provider: ProviderId::Codex,
            model: "m",
            effort: DEFAULT,
            fast: false,
            access: Access::Auto,
            folder,
            extra_folders: &[],
            session: Some("t-1"),
            prompt: "Coordinate.",
            images: &[],
            browser: None,
            browser_mcp_config: None,
            bridge,
            live: None,
            teammates: false,
            system: None,
            apart: false,
            asks: false,
            sandbox: None,
        })
        .unwrap()
        .0;
        let codex_joined = codex.join(" ");
        assert!(codex_joined.contains(&format!("mcp_servers.{UMBRATIC_MCP_NAME}.args=[\"--mcp-bridge\"]")));
        assert!(codex_joined.contains(&format!(
            "mcp_servers.{UMBRATIC_MCP_NAME}.env_vars=[\"{}\",\"{}\",\"{}\"]",
            crate::mcp::ENV_PORT,
            crate::mcp::ENV_TOKEN,
            crate::mcp::ENV_TOOLS
        )));
        assert!(codex_joined.contains(&format!("mcp_servers.{UMBRATIC_MCP_NAME}.tool_timeout_sec=3600")));
        assert!(!claude.join(" ").contains("--allowedTools"));
        assert!(!codex_joined.contains("ephemeral-token"));
        assert!(codex_joined.find("mcp_servers.").unwrap() < codex_joined.find("resume t-1").unwrap());
    }

    /// A channel's lead edits nothing and calls Umbratic's tools without a yes on every CLI.
    #[test]
    fn a_lead_can_use_umbratics_tools_and_edit_nothing() {
        let folder = Path::new("/work");
        let line = |provider, bridge| {
            arguments(&Turn {
                provider,
                model: DEFAULT,
                effort: DEFAULT,
                fast: false,
                access: Access::Read,
                folder,
                extra_folders: &[],
                session: None,
                prompt: "Coordinate.",
                images: &[],
                browser: None,
                browser_mcp_config: None,
                bridge,
                live: None,
                teammates: true,
                system: None,
                apart: false,
                asks: false,
                sandbox: None,
            })
            .unwrap()
            .0
            .join(" ")
        };
        let lead = Some(BridgeEnv { port: 43210, token: "t", lead: true });
        let claude = line(ProviderId::Claude, lead);
        assert!(claude.contains("--permission-mode dontAsk"));
        assert!(claude.contains("--disallowedTools Task,Agent,Workflow,Edit,Write,NotebookEdit"));
        assert!(claude.contains(&format!("--allowedTools mcp__{UMBRATIC_MCP_NAME}")));
        assert!(line(ProviderId::Claude, None).contains("--permission-mode plan"));

        let approve = format!("mcp_servers.{UMBRATIC_MCP_NAME}.default_tools_approval_mode=\"approve\"");
        let codex = line(ProviderId::Codex, lead);
        assert!(codex.contains("--sandbox read-only") && codex.contains(&approve));
        assert!(!line(ProviderId::Codex, None).contains(&approve));

        let antigravity = line(ProviderId::Antigravity, lead);
        assert!(antigravity.contains("--mode plan --sandbox --settings"));
        assert!(antigravity.contains(&format!("mcp({UMBRATIC_MCP_NAME}/*)")));
        // Without Umbratic's tools it is allowed only the reading of what its other tools take.
        assert!(!line(ProviderId::Antigravity, None).contains("mcp("));
        assert!(line(ProviderId::Antigravity, None).contains(&antigravity_tools_rule()));

        let grok = line(ProviderId::Grok, lead);
        assert!(grok.contains("--permission-mode plan --sandbox read-only"));
        assert!(grok.contains(&format!("--allow MCPTool({UMBRATIC_MCP_NAME}__*)")));
        assert!(!line(ProviderId::Grok, None).contains("--allow"));
    }

    /// All four CLIs take an effort beside the model, and a word that is not an effort's name never reaches a command line.
    #[test]
    fn efforts() {
        let folder = Path::new("/work");
        let words = |provider, effort, fast| {
            arguments(&Turn {
                provider,
                model: "m",
                effort,
                fast,
                access: Access::Auto,
                folder,
                extra_folders: &[],
                session: None,
                prompt: "Do it.",
                images: &[],
                browser: None,
                browser_mcp_config: None,
                bridge: None,
                live: None,
                teammates: false,
                system: None,
                apart: false,
                asks: false,
                sandbox: None,
            })
            .unwrap()
            .0
        };
        let line = |provider, effort| words(provider, effort, false).join(" ");
        assert_eq!(
            line(ProviderId::Claude, "xhigh"),
            "-p --output-format stream-json --verbose --permission-prompts none --permission-mode auto --model m --effort xhigh"
        );
        assert_eq!(
            line(ProviderId::Codex, "high"),
            "exec --json --skip-git-repo-check --color never -c approval_policy=\"never\" --sandbox workspace-write --model m -c model_reasoning_effort=\"high\" -"
        );
        assert_eq!(
            line(ProviderId::Antigravity, "high"),
            format!(
                "-p Do it. --output-format stream-json --mode auto --sandbox --settings {{\"permissions\":{{\"allow\":[\"{}\"]}},\"toolPermission\":\"proceed-in-sandbox\"}} --model m --effort high",
                antigravity_tools_rule()
            )
        );
        assert_eq!(
            line(ProviderId::Grok, "high"),
            "--single=Do it. --output-format streaming-json --permission-mode auto --always-approve --sandbox workspace --model m --effort high"
        );
        assert!(!line(ProviderId::Codex, "high\" --oops").contains("oops"));

        // Fast mode: Claude Code takes it as one settings value, Codex as its fast service tier; the others have none.
        let claude = words(ProviderId::Claude, "high", true);
        assert!(claude.windows(2).any(|pair| pair == ["--settings", r#"{"fastMode":true}"#]));
        let codex = words(ProviderId::Codex, "high", true);
        assert!(codex.windows(2).any(|pair| pair == ["-c", "service_tier=\"fast\""]));
        assert_eq!(words(ProviderId::Grok, "high", true), words(ProviderId::Grok, "high", false));
        assert_eq!(words(ProviderId::Antigravity, "high", true), words(ProviderId::Antigravity, "high", false));
    }

    #[test]
    fn fast_modes_listed() {
        let said = json!({"models": [
            {"value": "opus", "displayName": "Opus", "supportedEffortLevels": ["high"], "supportsFastMode": true},
            {"value": "haiku", "displayName": "Haiku", "supportedEffortLevels": []},
        ]});
        let fast: Vec<bool> = claude_models(&said).unwrap().iter().map(|model| model.fast).collect();
        assert_eq!(fast, [true, false]);

        let catalog = json!({"models": [
            {"slug": "gpt-6.2-sol", "display_name": "GPT-6.2 Sol", "visibility": "list", "context_window": 272000,
             "supported_reasoning_levels": [{"effort": "low"}, {"effort": "high"}],
             "service_tiers": [{"id": "priority", "name": "Fast"}]},
            {"slug": "gpt-6.1", "display_name": "GPT-6.1", "additional_speed_tiers": ["fast"]},
            {"slug": "gpt-6.2-mini", "display_name": "GPT-6.2 Mini", "service_tiers": [{"id": "flex"}]},
            {"slug": "hidden", "visibility": "hide", "service_tiers": [{"id": "priority"}]},
        ]});
        let listed = codex_models(&catalog).unwrap();
        let told: Vec<(&str, bool)> = listed.iter().map(|model| (model.id.as_str(), model.fast)).collect();
        assert_eq!(told, [("gpt-6.2-sol", true), ("gpt-6.1", true), ("gpt-6.2-mini", false)]);
        assert_eq!((listed[0].efforts.len(), listed[0].context_window), (2, Some(272_000)));
    }

    #[test]
    fn image_inputs_for_every_cli() {
        let dir = tempfile::tempdir().unwrap();
        let img_path = dir.path().join("shot.png");
        let bytes = b"\x89PNG\r\n\x1a\ntest";
        std::fs::write(&img_path, bytes).unwrap();
        let images = [MessageImage { path: img_path.display().to_string(), media_type: "image/png".into() }];
        let folder = Path::new("/work");
        let turn = |provider, access, session, prompt| Turn {
            provider,
            model: "m",
            effort: DEFAULT,
            fast: false,
            access,
            folder,
            extra_folders: &[],
            session,
            prompt,
            images: &images,
            browser: None,
            browser_mcp_config: None,
            bridge: None,
            live: None,
            teammates: false,
            system: None,
            apart: false,
            asks: false,
            sandbox: None,
        };

        let (claude_args, claude_stdin) = arguments(&turn(ProviderId::Claude, Access::Auto, None, "Check this")).unwrap();
        assert!(claude_args.windows(2).any(|w| w == ["--input-format", "stream-json"]));
        let parsed: Value = serde_json::from_str(claude_stdin.as_deref().unwrap().trim()).unwrap();
        assert_eq!(parsed["type"], "user");
        assert_eq!(parsed["message"]["content"][0]["type"], "image");
        assert_eq!(parsed["message"]["content"][0]["source"]["media_type"], "image/png");
        assert_eq!(parsed["message"]["content"][0]["source"]["data"], crate::store::encode_base64(bytes));
        assert_eq!(parsed["message"]["content"][1]["text"], "Check this");

        let (codex_args, codex_stdin) = arguments(&turn(ProviderId::Codex, Access::Read, Some("s-1"), "")).unwrap();
        assert!(codex_args.windows(2).any(|w| w == ["-i", img_path.to_str().unwrap()]));
        assert_eq!(codex_args.last().map(String::as_str), Some("-"));
        assert_eq!(codex_stdin.as_deref(), Some("See attached image(s)."));

        let (agy_args, agy_stdin) = arguments(&turn(ProviderId::Antigravity, Access::Read, None, "Look")).unwrap();
        assert!(agy_stdin.is_none());
        assert!(agy_args.windows(2).any(|w| w == ["--add-dir", dir.path().to_str().unwrap()]));
        let prompt_arg = &agy_args[agy_args.iter().position(|a| a == "-p").unwrap() + 1];
        assert!(prompt_arg.contains(img_path.to_str().unwrap()));

        let (grok_args, grok_stdin) = arguments(&turn(ProviderId::Grok, Access::Auto, None, "Look")).unwrap();
        assert!(grok_stdin.is_none());
        let json_idx = grok_args.iter().position(|a| a == "--prompt-json").unwrap();
        let blocks: Value = serde_json::from_str(&grok_args[json_idx + 1]).unwrap();
        assert_eq!(blocks[0]["type"], "image");
        assert_eq!(blocks[0]["mimeType"], "image/png");
        assert_eq!(blocks[0]["data"], crate::store::encode_base64(bytes));
        assert_eq!(blocks[1]["type"], "text");
        assert_eq!(blocks[1]["text"], "Look");
    }

    #[test]
    fn versions() {
        assert_eq!(version_in("2.1.337 (Claude Code)").as_deref(), Some("2.1.337"));
        assert_eq!(version_in("codex-cli 0.174.0").as_deref(), Some("0.174.0"));
        assert_eq!(version_in("agy version 1.5.25-4542227695927296").as_deref(), Some("1.5.25"));
        assert_eq!(version_in("grok 1.0.104 (0123abcd4567) [stable]").as_deref(), Some("1.0.104"));
        assert_eq!(version_in("no number here."), None);
        assert!(later("2.1.10", "2.1.9") && later("1.6", "1.5.25") && later("1.0.0.1", "1"));
        assert!(!later("2.1.9", "2.1.9") && !later("2.1", "2.1.0") && !later("0.173.9", "0.174.0"));
    }

    #[test]
    fn antigravity_models() {
        let listed = agy_models(
            "Available models:\n  gemini-4-neon-high   Gemini 4 Neon (High)\n  gemini-4-neon-xhigh  Gemini 4 Neon (XHigh)\n  gemini-4-neon-low    Gemini 4 Neon (Low)\n  gemini-pro-orchestrator-neon   Orchestrator (Neon)\n",
        );
        assert_eq!(
            listed.iter().map(|model| (model.id.as_str(), model.label.as_str(), model.efforts.as_slice())).collect::<Vec<_>>(),
            [
                ("gemini-4-neon", "Gemini 4 Neon", &["low".to_owned(), "high".to_owned(), "xhigh".to_owned()][..]),
                ("gemini-pro-orchestrator-neon", "Orchestrator (Neon)", &[][..]),
            ]
        );
    }

    #[test]
    fn context_usage_is_read_live_for_every_cli() {
        // Claude: per-call assistant usage (additive input + cache_read + cache_creation) + modelUsage.contextWindow,
        // and compact_boundary updates post_tokens.
        let (claude, _) = feed(
            ProviderId::Claude,
            &[
                json!({"type": "assistant", "parent_tool_use_id": null, "message": {
                    "usage": {"input_tokens": 1200, "cache_read_input_tokens": 45_000, "cache_creation_input_tokens": 1800},
                    "content": [{"type": "text", "text": "Done."}]
                }}),
                json!({"type": "result", "session_id": "s-1", "result": "Done.",
                    "usage": {"input_tokens": 99_999},
                    "modelUsage": {
                        "claude-haiku-4-5": {"contextWindow": 200_000, "inputTokens": 400},
                        "claude-opus-4-6": {"contextWindow": 1_000_000, "inputTokens": 1200, "cacheReadInputTokens": 45_000}
                    }}),
            ],
        );
        assert_eq!(
            claude.last_usage,
            Some(TurnUsage { context_tokens: 48_000, cached_tokens: 45_000, context_window: Some(1_000_000) })
        );
        assert_eq!(context_window_for(ProviderId::Claude, "opus", &[]), 1_000_000);
        assert_eq!(context_window_for(ProviderId::Claude, "haiku", &[]), 200_000);

        let (compacted, _) = feed(
            ProviderId::Claude,
            &[json!({"type": "system", "subtype": "compact_boundary", "session_id": "s-1", "compact_metadata": {"post_tokens": 6_400}})],
        );
        assert_eq!(compacted.last_usage, Some(TurnUsage { context_tokens: 6_400, cached_tokens: 0, context_window: None }));

        // Codex: turn.completed input_tokens already includes cached_input_tokens.
        let (codex, _) = feed(
            ProviderId::Codex,
            &[json!({"type": "turn.completed", "usage": {"input_tokens": 64_000, "cached_input_tokens": 52_000, "model_context_window": 272_000}})],
        );
        assert_eq!(codex.last_usage, Some(TurnUsage { context_tokens: 64_000, cached_tokens: 52_000, context_window: Some(272_000) }));

        // Antigravity: step_update live usage (additive input + cache_read).
        let (agy, _) = feed(
            ProviderId::Antigravity,
            &[json!({"event": "step_update", "step_update": {
                "step_type": "agent_response", "step_index": 0, "text_delta": "Hi",
                "usage": {"input_tokens": 3_000, "cache_read_tokens": 27_000, "context_window": 1_000_000}
            }})],
        );
        assert_eq!(agy.last_usage, Some(TurnUsage { context_tokens: 30_000, cached_tokens: 27_000, context_window: Some(1_000_000) }));

        // Grok: live usage event + end.modelUsage.contextWindow.
        let (grok, _) = feed(
            ProviderId::Grok,
            &[
                json!({"type": "usage", "input_tokens": 2_000, "cache_read_input_tokens": 18_000, "cache_creation_input_tokens": 500}),
                json!({"type": "end", "sessionId": "g-1", "modelUsage": {"grok-code": {"contextWindow": 500_000}}}),
            ],
        );
        assert_eq!(grok.last_usage, Some(TurnUsage { context_tokens: 20_500, cached_tokens: 18_000, context_window: Some(500_000) }));

        // Catalog lookup prefers model-specific window, then default model's window, then provider fallback.
        let catalog = vec![
            Model { id: "gpt-default".into(), label: "GPT".into(), efforts: vec![], context_window: Some(272_000), fast: false, default: false, local: false },
            Model { id: "gpt-big".into(), label: "GPT Big".into(), efforts: vec![], context_window: Some(500_000), fast: false, default: false, local: false },
        ];
        assert_eq!(context_window_for(ProviderId::Codex, "gpt-big", &catalog), 500_000);
        assert_eq!(context_window_for(ProviderId::Codex, DEFAULT, &catalog), 272_000);
        assert_eq!(context_window_for(ProviderId::Claude, DEFAULT, &[]), 1_000_000);
        assert_eq!(context_window_for(ProviderId::Claude, "haiku", &[]), 200_000);
    }

    /// An OpenCode turn as OpenCode 2 and OpenCode 1 take it: the prompt on stdin, the variant beside the model, and
    /// a read-only turn's limits, the lead's tools and the browser in one configuration.
    #[test]
    fn opencode_command_lines() {
        let folder = Path::new("/work");
        let images = [MessageImage { path: "/tmp/shot.png".into(), media_type: "image/png".into() }];
        let turn = |access, session| Turn {
            provider: ProviderId::OpenCode,
            model: "ollama/qwen3-coder",
            effort: DEFAULT,
            fast: false,
            access,
            folder,
            extra_folders: &[],
            session,
            prompt: "Do it.",
            images: &[],
            browser: None,
            browser_mcp_config: None,
            bridge: None,
            live: None,
            teammates: false,
            system: None,
            apart: false,
            asks: false,
            sandbox: None,
        };
        let line = |turn: &Turn, v1| opencode_arguments(turn, v1).join(" ");
        assert_eq!(line(&turn(Access::Read, None), false), "run --standalone --format json -m ollama/qwen3-coder");
        assert_eq!(line(&turn(Access::Auto, Some("ses_4f2a1c")), false), "run --standalone --format json -m ollama/qwen3-coder -s ses_4f2a1c --auto");
        assert_eq!(line(&turn(Access::Full, None), false), "run --standalone --format json -m ollama/qwen3-coder --auto");
        assert_eq!(line(&turn(Access::Read, None), true), "run --format json -m ollama/qwen3-coder");
        assert_eq!(line(&turn(Access::Auto, Some("ses_1")), true), "run --format json -m ollama/qwen3-coder -s ses_1 --auto");
        let effort = Turn { effort: "high", ..turn(Access::Auto, None) };
        assert_eq!(line(&effort, false), "run --standalone --format json -m ollama/qwen3-coder#high --auto");
        assert_eq!(line(&effort, true), "run --format json -m ollama/qwen3-coder --variant high --auto");
        // A variant without a model is OpenCode 2's error, and a word that is no effort reaches neither.
        assert_eq!(line(&Turn { model: DEFAULT, ..effort }, false), "run --standalone --format json --auto");
        assert_eq!(line(&Turn { effort: "high; rm -rf /", ..effort }, false), "run --standalone --format json -m ollama/qwen3-coder --auto");
        let pictured = Turn { images: &images, prompt: "", ..turn(Access::Auto, None) };
        assert_eq!(line(&pictured, false), "run --standalone --format json -m ollama/qwen3-coder --auto -f /tmp/shot.png");
        // The prompt goes in on stdin, through `arguments` as for every CLI.
        assert_eq!(arguments(&turn(Access::Auto, None)).unwrap().1.as_deref(), Some("Do it."));
        assert_eq!(arguments(&pictured).unwrap().1.as_deref(), Some("See attached image(s)."));

        // Full is told nothing more; Auto may not reach outside its folder; Read is denied edits and commands too.
        let config = |turn: &Turn, v1, own: Option<&str>| opencode_config(turn, v1, own, None).unwrap().map(|text| serde_json::from_str::<Value>(&text).unwrap());
        assert_eq!(config(&turn(Access::Full, None), false, None), None);
        assert_eq!(
            config(&turn(Access::Auto, None), false, None),
            Some(json!({"permissions": [{"action": "external_directory", "resource": "*", "effect": "deny"}], "mcp": {}}))
        );
        assert_eq!(
            config(&turn(Access::Read, None), false, None),
            Some(json!({"permissions": [
                {"action": "edit", "resource": "*", "effect": "deny"},
                {"action": "shell", "resource": "*", "effect": "deny"},
                {"action": "external_directory", "resource": "*", "effect": "deny"}
            ], "mcp": {}}))
        );
        assert_eq!(
            config(&turn(Access::Read, None), true, None),
            Some(json!({"permission": {"edit": "deny", "bash": "deny", "external_directory": "deny"}, "mcp": {}}))
        );

        // A lead: read-only, no sub-agents of its own, Umbratic's tools as a server of its own whose tools are allowed,
        // all in one object laid over the person's own.
        let binary = bridge_binary().unwrap();
        let browser_line = browser_command(Browser::Edge, Path::new(""), false);
        let lead = Turn { bridge: Some(BridgeEnv { port: 43210, token: "t-1", lead: true }), teammates: true, browser: Some(&browser_line), ..turn(Access::Read, None) };
        let own = r#"{"permissions":[{"action":"webfetch","resource":"*","effect":"deny"}],"mcp":{"servers":{"mine":{"type":"local","command":["mine"]}}}}"#;
        let v2 = config(&lead, false, Some(own)).unwrap();
        assert_eq!(
            v2["permissions"],
            json!([
                {"action": "webfetch", "resource": "*", "effect": "deny"},
                {"action": "edit", "resource": "*", "effect": "deny"},
                {"action": "shell", "resource": "*", "effect": "deny"},
                {"action": "external_directory", "resource": "*", "effect": "deny"},
                {"action": "subagent", "resource": "*", "effect": "deny"},
                {"action": format!("{UMBRATIC_MCP_NAME}_*"), "resource": "*", "effect": "allow"}
            ])
        );
        let servers = &v2["mcp"]["servers"];
        assert_eq!(servers["mine"]["command"], json!(["mine"]));
        assert_eq!(
            servers[UMBRATIC_MCP_NAME],
            json!({"type": "local", "command": [binary, "--mcp-bridge"], "codemode": false, "environment": {
                crate::mcp::ENV_PORT: "43210", crate::mcp::ENV_TOKEN: "t-1", crate::mcp::ENV_TOOLS: "lead"
            }})
        );
        let (command, args) = browser_line.clone();
        let browser: Vec<String> = std::iter::once(command.clone()).chain(args).collect();
        assert_eq!(servers[BROWSER_MCP_NAME], json!({"type": "local", "command": browser, "environment": {}, "codemode": false}));
        let v1 = config(&lead, true, None).unwrap();
        assert_eq!(v1["permission"], json!({"edit": "deny", "bash": "deny", "external_directory": "deny", "task": "deny", format!("{UMBRATIC_MCP_NAME}_*"): "allow"}));
        assert_eq!(v1["mcp"][UMBRATIC_MCP_NAME]["enabled"], true);
        assert_eq!(v1["mcp"][UMBRATIC_MCP_NAME]["timeout"], 3_600_000);
        assert_eq!(v1["mcp"][UMBRATIC_MCP_NAME]["environment"][crate::mcp::ENV_TOOLS], "lead");
        assert!(v1["mcp"].get("servers").is_none() && v1["mcp"][BROWSER_MCP_NAME]["command"][0] == command);
        // A DM's agent writes as it likes, with its subagent tools; the token stays off the command line.
        let dm = Turn { bridge: Some(BridgeEnv { port: 1, token: "secret", lead: false }), ..turn(Access::Auto, None) };
        let said = config(&dm, false, Some("not json")).unwrap();
        assert_eq!(
            said["permissions"],
            json!([
                {"action": "external_directory", "resource": "*", "effect": "deny"},
                {"action": format!("{UMBRATIC_MCP_NAME}_*"), "resource": "*", "effect": "allow"}
            ])
        );
        assert_eq!(said["mcp"]["servers"][UMBRATIC_MCP_NAME]["environment"][crate::mcp::ENV_TOOLS], "dm");
        assert!(!line(&dm, false).contains("secret"));
        // A person's own permission said in one word stays theirs, under Umbratic's.
        assert_eq!(config(&turn(Access::Read, None), true, Some(r#"{"permission":"ask"}"#)).unwrap()["permission"], json!({"*": "ask", "edit": "deny", "bash": "deny", "external_directory": "deny"}));
    }

    /// The lines are the shapes in OpenCode's source and its research notes; none was captured from a real run.
    #[test]
    fn opencode_stream() {
        let lines = [
            json!({"type":"step_start","timestamp":1765800000100u64,"sessionID":"ses_4f2a1c","part":{"id":"prt_a1","sessionID":"ses_4f2a1c","messageID":"msg_a1","type":"step-start","snapshot":"3b9c"}}),
            json!({"type":"text","timestamp":1765800001000u64,"sessionID":"ses_4f2a1c","part":{"id":"prt_a0","type":"text","text":"Let me check the tree."}}),
            json!({"type":"tool_use","timestamp":1765800002300u64,"sessionID":"ses_4f2a1c","part":{"partID":"prt_a2","sessionID":"ses_4f2a1c","messageID":"msg_a1","type":"tool","id":"call_01","tool":"shell","state":{"status":"completed","input":{"command":"git status --short"},"output":" M src/a.ts\n","title":"shell","metadata":{},"time":{"start":1765800001800u64,"end":1765800002300u64}}}}),
            json!({"type":"tool_use","timestamp":1765800003000u64,"sessionID":"ses_4f2a1c","part":{"partID":"prt_a3","sessionID":"ses_4f2a1c","messageID":"msg_a1","type":"tool","id":"call_02","tool":"shell","state":{"status":"error","input":{"command":"printf partial && false"},"error":"tool failed","metadata":{},"time":{"start":1765800002800u64,"end":1765800003000u64}}}}),
            json!({"type":"tool_use","timestamp":1765800003100u64,"sessionID":"ses_4f2a1c","part":{"type":"tool","id":"call_03","tool":"read","state":{"status":"completed","input":{"path":"/work/src/a.ts"},"output":"…"}}}),
            json!({"type":"step_finish","timestamp":1765800003200u64,"sessionID":"ses_4f2a1c","part":{"type":"step-finish","reason":"tool-calls","cost":0.004,"tokens":{"input":3000,"output":90,"reasoning":0,"cache":{"read":0,"write":0}}}}),
            json!({"type":"text","timestamp":1765800004000u64,"sessionID":"ses_4f2a1c","part":{"id":"prt_a4","sessionID":"ses_4f2a1c","messageID":"msg_a2","type":"text","text":"I changed one file.","time":{"start":1765800003500u64,"end":1765800004000u64}}}),
            json!({"type":"step_finish","timestamp":1765800004100u64,"sessionID":"ses_4f2a1c","part":{"id":"prt_a5","sessionID":"ses_4f2a1c","messageID":"msg_a2","type":"step-finish","reason":"stop","snapshot":"7d1e","cost":0.0123,"tokens":{"input":5230,"output":410,"reasoning":0,"cache":{"read":4096,"write":0}}}}),
        ];
        let (progress, notes) = feed(ProviderId::OpenCode, &lines);
        assert_eq!(notes, ["Thinking", "Writing", "Running git status --short", "Running printf partial && false", "Reading a.ts", "Writing"]);
        assert_eq!((progress.text.as_deref(), progress.session.as_deref(), progress.error.as_deref()), (Some("I changed one file."), Some("ses_4f2a1c"), None));
        assert_eq!(progress.last_usage, Some(TurnUsage { context_tokens: 9326, cached_tokens: 4096, context_window: None }));
        assert_eq!(
            steps(ProviderId::OpenCode, &lines),
            [
                (StepKind::Text, "Let me check the tree.".to_owned(), None),
                (StepKind::Tool, "Running git status --short".to_owned(), None),
                (StepKind::Output, " M src/a.ts".to_owned(), None),
                (StepKind::Tool, "Running printf partial && false".to_owned(), None),
                (StepKind::Output, "tool failed".to_owned(), None),
                (StepKind::Tool, "Reading a.ts".to_owned(), Some("src/a.ts".to_owned())),
            ]
        );
        // OpenCode 1 names its tools and their calls its own way, and says the same call once.
        let v1 = json!({"type":"tool_use","sessionID":"ses_1","part":{"id":"prt_1","callID":"call_9","tool":"bash","state":{"status":"completed","input":{"command":"ls","description":"Lists files"},"output":"a\n"}}});
        let (progress, notes) = feed(ProviderId::OpenCode, &[v1.clone(), v1]);
        assert_eq!((notes, progress.did.len()), (vec!["Lists files".to_owned(), "Lists files".to_owned()], 2));
        // Errors: OpenCode 2's type and wait, OpenCode 1's provider error, and a run that died before its session.
        let (failed, _) = feed(ProviderId::OpenCode, &[json!({"type":"error","timestamp":1,"sessionID":"ses_4f2a1c","error":{"type":"provider.quota","message":"Out of credits","status":429}})]);
        assert_eq!(failed.error.as_deref(), Some("Out of credits (provider.quota)"));
        let (waited, _) = feed(ProviderId::OpenCode, &[json!({"type":"error","sessionID":"","error":{"type":"provider.rate-limit","message":"Rate limited","status":429,"retryAfterMs":120500}})]);
        assert_eq!((waited.error.as_deref(), waited.session), (Some("Rate limited (provider.rate-limit). Try again in 121 seconds."), None));
        let api = json!({"type":"error","sessionID":"ses_1","error":{"name":"APIError","data":{"message":"Too Many Requests","statusCode":429,"isRetryable":true,"responseHeaders":{"retry-after":"30"}}}});
        assert_eq!(feed(ProviderId::OpenCode, &[api]).0.error.as_deref(), Some("Too Many Requests (HTTP 429). Try again in 30 seconds."));
        let unknown = json!({"type":"error","sessionID":"","error":{"type":"unknown","message":"Model not found: nope/nope"}});
        assert_eq!(feed(ProviderId::OpenCode, &[unknown]).0.error.as_deref(), Some("Model not found: nope/nope"));
    }

    #[test]
    fn opencode_limits_told_apart() {
        let now = 1_765_800_000;
        let limit = |error: &str| usage_limit(ProviderId::OpenCode, error, now);
        assert_eq!(limit("OpenCode could not finish its turn: Rate limited (provider.rate-limit). Try again in 121 seconds."), Some(Some(now + 121)));
        assert_eq!(limit("Out of credits (provider.quota)"), Some(None));
        assert_eq!(limit("Your 5-hour limit is used (provider.go-limit)"), Some(None));
        assert_eq!(limit("Budget reached (provider.budget-limit)"), Some(None));
        assert_eq!(limit("Too Many Requests (HTTP 429). Try again in 30 seconds."), Some(Some(now + 30)));
        for error in ["Model not found: nope/nope", "Bad key (provider.auth)", "Overloaded (provider.internal)", "Upstream (HTTP 500)"] {
            assert_eq!(limit(error), None, "{error}");
        }
        assert!(!tells_limits(ProviderId::OpenCode) && tells_limits(ProviderId::Grok));
    }

    #[test]
    fn opencode_versions_models_and_sign_in() {
        assert!(!opencode_v1_said("opencode v2.5.1\n"));
        assert!(!opencode_v1_said("\u{1b}[90mopencode v2.10.0\u{1b}[0m"));
        assert!(opencode_v1_said("1.19.6\n"));
        assert!(!opencode_v1_said(""));
        assert_eq!(version_in("opencode v2.5.1").as_deref(), Some("2.5.1"));

        // `auth list --format json`: providers with a connection that works.
        let said = r#"[
            {"id":"anthropic","name":"Anthropic","connections":[{"type":"credential","id":"crd_1","label":"work","method":"key"},{"type":"env","name":"ANTHROPIC_API_KEY"}]},
            {"id":"openai","name":"OpenAI","connections":[{"type":"credential","id":"crd_2","method":"oauth","status":{"status":"needs_auth","message":"Sign in again"}}]},
            {"id":"opencode","name":"OpenCode Zen","connections":[{"type":"credential","id":"crd_3","method":"key"}]},
            {"id":"empty","name":"Empty","connections":[]}
        ]"#;
        assert_eq!(opencode_connections(said), ["anthropic", "opencode"]);
        assert_eq!(opencode_connections("[]"), Vec::<String>::new());
        assert_eq!(opencode_connections("No authenticated integrations"), Vec::<String>::new());

        // `opencode models`: a model a line, its id split at the first `/` only.
        let listed = opencode_listed("anthropic/claude-sonnet-5-5\nopencode/big-pickle\nopenrouter/anthropic/claude-sonnet-5.5\n");
        let models: Vec<Model> = listed.iter().map(|(id, said)| opencode_model(id, said.as_ref())).collect();
        assert_eq!(models.iter().map(|model| model.id.as_str()).collect::<Vec<_>>(), ["anthropic/claude-sonnet-5-5", "opencode/big-pickle", "openrouter/anthropic/claude-sonnet-5.5"]);
        assert_eq!(models[2], Model { id: "openrouter/anthropic/claude-sonnet-5.5".into(), label: "openrouter/anthropic/claude-sonnet-5.5".into(), efforts: vec![], context_window: None, fast: false, default: false, local: false });
        // OpenCode 1's `--verbose` says each model's variants and context under it.
        let verbose = "opencode/big-pickle\n{\n  \"id\": \"big-pickle\",\n  \"limit\": {\n    \"context\": 200000,\n    \"output\": 32000\n  },\n  \"variants\": {}\n}\nanthropic/claude-sonnet-5-5\n{\n  \"id\": \"claude-sonnet-5-5\",\n  \"limit\": {\n    \"context\": 1000000\n  },\n  \"variants\": {\n    \"max\": {},\n    \"high\": {},\n    \"weird value\": {}\n  }\n}\n";
        let models: Vec<Model> = opencode_listed(verbose).iter().map(|(id, said)| opencode_model(id, said.as_ref())).collect();
        assert_eq!(models.len(), 2);
        assert_eq!((models[0].context_window, models[0].efforts.len()), (Some(200_000), 0));
        assert_eq!((models[1].context_window, models[1].efforts.clone()), (Some(1_000_000), vec!["high".to_owned(), "max".to_owned()]));
        // OpenCode 2's server says them as a list.
        let told = json!({"id": "qwen3-coder", "providerID": "ollama", "variants": [{"id": "high"}, {"id": "low"}], "limit": {"context": 262144, "output": 8192}});
        assert_eq!(opencode_model("ollama/qwen3-coder", Some(&told)).efforts, ["low", "high"]);

        // The free models alone are no sign the person connected a provider of their own; another provider's model,
        // or a connected provider's own, is.
        let model = |id: &str| opencode_model(id, None);
        let free = [model("opencode/big-pickle"), model("opencode-go/kimi-k3")];
        assert!(!opencode_own(&free, &[]));
        assert!(!opencode_own(&free, &["github".to_owned()]));
        assert!(opencode_own(&free, &["opencode".to_owned()]));
        assert!(opencode_own(&[free[0].clone(), model("ollama/qwen3-coder")], &[]));
        assert!(!opencode_own(&[], &["anthropic".to_owned()]));
    }
}
