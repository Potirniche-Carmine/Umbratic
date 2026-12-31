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

use serde_json::{json, Map, Value};
use sha2::{Digest, Sha256};
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::process::Command;
use tokio::sync::{mpsc, oneshot};

use crate::model::{Access, Account, AskApp, AskOption, AskQuestion, Browser, Limit, MessageImage, Model, Provider, ProviderId, StepAct, StepKind, DEFAULT};

mod acp;
mod commands;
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
    // Codex's browser sign-in returns to localhost on the computer that ran it, which a server reached over SSH is
    // not: there it shows a link and a one-time code instead, opened on the person's own computer.
    if id == ProviderId::Codex && no_screen() {
        return Some(&["login", "--device-auth"]);
    }
    facts(id).sign_in_arguments
}

/// A Linux computer with no display to open a browser on, as a server Umbratic was started on over SSH.
fn no_screen() -> bool {
    cfg!(target_os = "linux") && ["DISPLAY", "WAYLAND_DISPLAY"].iter().all(|name| std::env::var_os(name).is_none_or(|value| value.is_empty()))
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
        Paths { ask_shell, places: RwLock::new(Self::places(ask_shell).await), resolved: RwLock::new(std::collections::HashMap::new()) }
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
        directories.extend(
            [".local/bin", ".claude/local", ".grok/bin", ".opencode/bin", ".npm-global/bin", ".bun/bin", ".volta/bin", ".cargo/bin"]
                .map(|place| home.join(place)),
        );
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

    pub(crate) fn command(&self, program: &Path) -> Command {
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
        command.args(args).current_dir(dir).env("GIT_TERMINAL_PROMPT", "0").env("GIT_ASKPASS", "").env("GCM_INTERACTIVE", "never").env("LC_ALL", "C");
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
fn reg_path(root: isize, subkey: &str) -> String {
    use std::os::windows::ffi::OsStrExt;
    #[link(name = "advapi32")]
    extern "system" {
        fn RegGetValueW(key: isize, subkey: *const u16, value: *const u16, flags: u32, kind: *mut u32, data: *mut u8, size: *mut u32) -> i32;
    }
    // RRF_RT_REG_SZ alone reads REG_SZ and automatically expands REG_EXPAND_SZ (`%SystemRoot%` etc.) without spawning `reg.exe`.
    // Passing RRF_RT_REG_EXPAND_SZ without RRF_NOEXPAND causes RegGetValueW to fail with ERROR_INVALID_PARAMETER.
    const RRF_RT_REG_SZ: u32 = 0x0000_0002;
    let wide = |text: &str| std::ffi::OsStr::new(text).encode_wide().chain(Some(0)).collect::<Vec<u16>>();
    let subkey = wide(subkey);
    let value = wide("Path");
    let mut bytes = 0u32;
    // SAFETY: `subkey` and `value` are NUL-terminated UTF-16 strings; first call queries required byte size.
    if unsafe { RegGetValueW(root, subkey.as_ptr(), value.as_ptr(), RRF_RT_REG_SZ, std::ptr::null_mut(), std::ptr::null_mut(), &mut bytes) } != 0
        || bytes == 0
        || bytes > 1 << 20
    {
        return String::new();
    }
    let mut data = vec![0u8; bytes as usize];
    // SAFETY: `data` has `bytes` bytes allocated for the queried string value.
    if unsafe { RegGetValueW(root, subkey.as_ptr(), value.as_ptr(), RRF_RT_REG_SZ, std::ptr::null_mut(), data.as_mut_ptr(), &mut bytes) } != 0 {
        return String::new();
    }
    let units: Vec<u16> = data[..bytes as usize].chunks_exact(2).map(|pair| u16::from_le_bytes([pair[0], pair[1]])).take_while(|&unit| unit != 0).collect();
    String::from_utf16_lossy(&units)
}

#[cfg(windows)]
async fn shell_path() -> Vec<PathBuf> {
    // Read User and Machine PATH directly from the registry so startup spawns no `reg.exe` or PowerShell consoles.
    const HKEY_CURRENT_USER: isize = 0x8000_0001_u32 as i32 as isize;
    const HKEY_LOCAL_MACHINE: isize = 0x8000_0002_u32 as i32 as isize;
    let user = reg_path(HKEY_CURRENT_USER, "Environment");
    let machine = reg_path(HKEY_LOCAL_MACHINE, r"SYSTEM\CurrentControlSet\Control\Session Manager\Environment");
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
    // For OpenCode, read `--version` once first so `opencode_models` doesn't spawn a duplicate `--version` process.
    let (version, listed, authed) = if id == ProviderId::OpenCode {
        let version = paths.output(&program, &["--version"], QUICK).await;
        let v1 = version.as_ref().map(|(_, text)| opencode_v1_said(text)).unwrap_or(false);
        OPENCODE_V1.store(v1, Ordering::Relaxed);
        let listed = match opencode_models_v1(paths, &program, v1).await {
            None => opencode_models_v1(paths, &program, v1).await,
            listed => listed,
        };
        (version, listed.map(|(models, own)| (models, !own)), None)
    } else {
        tokio::join!(paths.output(&program, &["--version"], QUICK), async { models(id, paths, &program).await.map(|models| (models, false)) }, async {
            if matches!(id, ProviderId::Antigravity | ProviderId::Grok) {
                None
            } else {
                Some(signed_in_program(id, paths, &program).await)
            }
        })
    };
    // "2.1.337 (Claude Code)", "codex-cli 0.174.0": the number is the version.
    let said = version.and_then(|(_, text)| text.lines().next().map(|line| line.trim().to_owned())).filter(|line| !line.is_empty());
    provider.version = said.map(|line| version_in(&line).unwrap_or(line));
    if id == ProviderId::Antigravity {
        remember_antigravity_version(&program, provider.version.clone());
    }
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

/// Whether a CLI is brought up to date by running its maker's installer again: on Linux, when it is in the folder that
/// installer puts it in. Anywhere else (npm's, a package manager's) the installer would add a second copy beside it, so
/// that one is left to its own `update`.
fn reinstalls(id: ProviderId, program: &Path, home: &Path) -> bool {
    let folder = match id {
        ProviderId::Claude | ProviderId::Codex | ProviderId::Antigravity => ".local/bin",
        ProviderId::Grok => ".grok/bin",
        ProviderId::OpenCode => ".opencode/bin",
    };
    cfg!(target_os = "linux") && program.parent() == Some(home.join(folder).as_path())
}

/// Brings a CLI up to date: with its maker's installer again (`reinstalls`), else with its own `update` (OpenCode's
/// `upgrade`), which knows how it was installed.
pub async fn update(id: ProviderId, paths: &Paths) -> Result<(), String> {
    let facts = facts(id);
    let program = paths.find(facts.cli).ok_or_else(|| format!("{} is not installed on this computer.", facts.name))?;
    if reinstalls(id, &program, &home()) {
        return install(id, paths).await.map_err(|why| why.replacen("could not be installed", "could not be updated", 1));
    }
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
            let (output, replies) =
                tokio::join!(paths.output(program, &["models"], QUICK), converse(paths, program, &["agent", "--no-leader", "stdio"], &request));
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
        let fast = words(entry, "service_tiers").iter().any(|tier| tier["id"] == "priority")
            || words(entry, "additional_speed_tiers").iter().any(|tier| tier == "fast");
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
        ProviderId::OpenCode => {
            &["provider.rate-limit", "provider.quota", "provider.go-limit", "provider.budget-limit", "provider.model-budget-limit", "http 429"]
        }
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
                models.push(Model {
                    id: base_id.to_owned(),
                    label: base_label.to_owned(),
                    efforts: vec![effort.to_owned()],
                    context_window: None,
                    fast: false,
                    default: false,
                    local: false,
                });
            }
        } else {
            models.push(Model {
                id: slug.to_owned(),
                label: label.to_owned(),
                efforts: Vec::new(),
                context_window: None,
                fast: false,
                default: false,
                local: false,
            });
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
    /// Live tokens-per-second speed reported incrementally for a local model turn.
    Speed(f64),
    /// An answer of a turn that goes on after it (`Turn::apart`), or what the agent wrote just before it handed out or
    /// collected work (`hands_out_work`) or asked the person its questions: told as it was given, and no part of the
    /// reply.
    Said(String),
    /// The CLI asks the person whether it may use a tool, or a question of its own, and waits for the answer
    /// (`Turn::asks`).
    Asks(Asked),
    /// The CLI asks that no longer: the question of this id is over, unanswered.
    Unasked(String),
    /// The CLI created or resumed this session id, reported as soon as it is known so interrupting mid-turn can resume it.
    Session(String),
    /// Live streaming response text as the model writes (empty string clears the live preview).
    Stream(String),
}

/// What an "Always allow" answer covers, computed by the engine from raw input, never from free-form text.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AllowRule {
    /// "app", "command", "file", or "tool".
    pub kind: String,
    /// Exact match key; never empty.
    pub key: String,
    /// Short name shown in Settings ("Calculator", "npm run build", "Write hello.txt", "add").
    pub name: String,
    /// Optional secondary text shown in Settings (command line for open-app-with-command, path for file, server for tool).
    pub detail: Option<String>,
    /// Optional app icon data URL.
    pub icon: Option<String>,
    /// Whether this rule is limited to the project it was allowed in (`false` for installed apps).
    pub project: bool,
}

impl AllowRule {
    /// Plain short name of what would be always allowed, for a tooltip (`Asking.always`).
    pub fn label(&self) -> String {
        match self.kind.as_str() {
            "app" => clip(&self.name, 80),
            "command" => clip(self.detail.as_deref().unwrap_or(&self.name), 80),
            "file" => clip(&self.name, 80),
            "tool" => match self.detail.as_deref().filter(|s| !s.is_empty()) {
                Some(server) => clip(&format!("{} from {server}", self.name), 80),
                None => clip(&self.name, 80),
            },
            _ => clip(&self.name, 80),
        }
    }
}

/// A CLI's question to the person whether it may use a tool, or Claude Code's own questions to choose answers to
/// (its `AskUserQuestion`). Its turn waits until it is answered; one left unanswered is over when its turn is.
pub struct Asked {
    /// What the CLI calls the question.
    pub id: String,
    /// The tool as the CLI names it to a person: "Write", "Bash".
    pub tool: String,
    /// What it would do with it, in a line: the file, the command. For questions, the first one.
    pub detail: String,
    /// The questions to choose answers to, when it asks the person rather than for a tool.
    pub questions: Option<Vec<AskQuestion>>,
    /// The app it would open, when that is what it asks.
    pub app: Option<AskApp>,
    /// What an "Always allow" answer would cover, or `None` when Always is not offered.
    pub always: Option<AllowRule>,
    to: Answers,
}

/// Claude Code's tool that asks the person questions, answered with what they chose.
const ASK_USER_QUESTION: &str = "AskUserQuestion";
/// The most questions, and options to a question, that are shown; Claude Code asks at most four of each.
const MOST_ASKED: usize = 4;
/// The longest a person's answer to a question is passed on.
const ANSWER_CHARS: usize = 4000;

/// Text as it is shown, cut at `length` characters: unlike `clip`, it keeps all of its lines.
fn cut(text: &str, length: usize) -> String {
    let text = text.trim();
    if text.chars().count() <= length {
        text.to_owned()
    } else {
        format!("{}…", text.chars().take(length).collect::<String>())
    }
}

/// A question as it is shown to the person: its text cut, which an answer names it by.
fn shown_question(question: &str) -> String {
    cut(question, 1000)
}

/// The questions of an `AskUserQuestion`, as they are shown: no more than are asked of a person at once, each
/// with its text, a short header, and the options to choose from (without their previews).
fn ask_questions(input: &Value) -> Vec<AskQuestion> {
    let Some(questions) = input["questions"].as_array() else { return Vec::new() };
    questions
        .iter()
        .filter_map(|question| {
            let text = shown_question(question["question"].as_str()?);
            let options = question["options"].as_array().map(Vec::as_slice).unwrap_or_default();
            let options = options
                .iter()
                .filter_map(|option| {
                    let label = cut(option["label"].as_str()?, 200);
                    let description = cut(option["description"].as_str().unwrap_or_default(), 1000);
                    (!label.is_empty()).then_some(AskOption { label, description })
                })
                .take(MOST_ASKED)
                .collect();
            let header = clip(question["header"].as_str().unwrap_or_default(), 30);
            (!text.is_empty()).then(|| AskQuestion { question: text, header, options, multi_select: question["multiSelect"].as_bool().unwrap_or(false) })
        })
        .take(MOST_ASKED)
        .collect()
}

/// The person's answers as Claude Code reads them: by the full text of each question it asked, which an answer
/// names as it was shown; answers to no question it asked are left out.
fn chosen(input: &Value, answers: &HashMap<String, String>) -> Map<String, Value> {
    let mut chosen = Map::new();
    for question in input["questions"].as_array().into_iter().flatten().filter_map(|question| question["question"].as_str()) {
        let answer = answers.get(question).or_else(|| answers.get(&shown_question(question)));
        if let Some(answer) = answer.map(|answer| answer.trim()).filter(|answer| !answer.is_empty()) {
            chosen.insert(question.to_owned(), Value::String(answer.chars().take(ANSWER_CHARS).collect()));
        }
    }
    chosen
}

/// Where a question's answer goes.
enum Answers {
    /// To Claude Code, which reads it as a line, with what the tool was given handed back as it is.
    Claude { input: Value, to: mpsc::WeakUnboundedSender<String> },
    /// To the hook that asked for its CLI (`ask.rs`).
    Hook(oneshot::Sender<bool>),
}

fn parse_mcp_name(name: &str) -> Option<(&str, &str)> {
    let rest = name.strip_prefix("mcp__")?;
    let (server, tool) = rest.split_once("__")?;
    (!server.trim().is_empty() && !tool.trim().is_empty()).then_some((server, tool))
}

fn mcp_rule(provider: &str, server: &str, tool: &str) -> Option<AllowRule> {
    let (server, tool) = (server.trim(), tool.trim());
    if server.is_empty() || tool.is_empty() {
        return None;
    }
    Some(AllowRule {
        kind: "tool".to_owned(),
        key: format!("{provider}\0{server}\0{tool}"),
        name: tool.to_owned(),
        detail: Some(server.to_owned()),
        icon: None,
        project: true,
    })
}

fn command_rule(raw_command: &str, shown_detail: &str, input: &Value, extra_args: Option<&[Value]>) -> Option<AllowRule> {
    if raw_command.trim().is_empty() {
        return None;
    }
    let expected_shown = match extra_args.filter(|args| !args.is_empty()) {
        Some(args) => whole(&format!("{} {}", raw_command.trim(), Value::Array(args.to_vec()))),
        None => whole(raw_command),
    };
    if shown_detail != expected_shown {
        return None;
    }
    let mut key = raw_command.to_owned();
    if let Some(args) = extra_args.filter(|args| !args.is_empty()) {
        key.push_str("\0args=");
        key.push_str(&Value::Array(args.to_vec()).to_string());
    }
    for cwd_key in ["cwd", "Cwd", "working_directory", "workingDirectory", "workdir"] {
        if let Some(cwd) = input[cwd_key].as_str().filter(|s| !s.trim().is_empty()) {
            key.push_str("\0cwd=");
            key.push_str(cwd);
            break;
        }
    }
    let unsandboxed =
        ["dangerouslyDisableSandbox", "BypassSandbox", "bypassSandbox", "bypass_sandbox", "with_escalated_permissions", "withEscalatedPermissions"]
            .iter()
            .any(|flag| input[*flag].as_bool() == Some(true));
    if unsandboxed {
        key.push_str("\0unsandboxed=1");
    }
    for perm_key in ["sandbox_permissions", "sandboxPermissions"] {
        if let Some(perm) = input[perm_key].as_str().filter(|s| !s.trim().is_empty()) {
            key.push_str("\0sandbox=");
            key.push_str(perm);
            break;
        }
    }
    Some(AllowRule { kind: "command".to_owned(), key, name: expected_shown, detail: None, icon: None, project: true })
}

fn file_rule(raw_tool: &str, display_tool: &str, raw_path: &str, shown_detail: &str) -> Option<AllowRule> {
    if raw_tool.trim().is_empty() || raw_path.trim().is_empty() {
        return None;
    }
    if shown_detail != whole(raw_path) {
        return None;
    }
    let short = raw_path.rsplit(['/', '\\']).next().filter(|s| !s.is_empty()).unwrap_or(raw_path);
    let label_tool = if display_tool.trim().is_empty() { raw_tool } else { display_tool };
    Some(AllowRule {
        kind: "file".to_owned(),
        key: format!("{raw_tool}\0{raw_path}"),
        name: format!("{label_tool} {short}"),
        detail: Some(raw_path.to_owned()),
        icon: None,
        project: true,
    })
}

/// Computes the "Always allow" rule for an ACP permission prompt from its raw fields, never from free-form titles.
pub(super) fn acp_allow_rule(
    provider_name: &str,
    name: &str,
    kind: &str,
    raw_input: &Value,
    locations: &[String],
    display_tool: &str,
    shown_detail: &str,
) -> Option<AllowRule> {
    let provider = match provider_name {
        "Antigravity" => "antigravity",
        "Grok Build" | "Grok" => "grok",
        "OpenCode" => "opencode",
        other => other,
    };
    if name == "call_mcp_tool" {
        if let Some(obj) = raw_input.as_object() {
            let server = obj.get("ServerName").or_else(|| obj.get("serverName")).and_then(Value::as_str)?;
            let tool = obj.get("ToolName").or_else(|| obj.get("toolName")).and_then(Value::as_str)?;
            return mcp_rule(provider, server, tool);
        }
        return None;
    }
    if let Some((server, tool)) = parse_mcp_name(name) {
        return mcp_rule(provider, server, tool);
    }
    if kind == "execute" {
        let raw_cmd = ["command", "CommandLine", "cmd"].iter().find_map(|k| raw_input[*k].as_str().filter(|s| !s.trim().is_empty()))?;
        let extra_args = raw_input["args"].as_array().map(Vec::as_slice);
        return command_rule(raw_cmd, shown_detail, raw_input, extra_args);
    }
    if matches!(kind, "read" | "edit" | "delete" | "move") {
        let raw_tool = if !name.trim().is_empty() { name.trim() } else { kind };
        let path = if locations.len() == 1 {
            Some(locations[0].as_str())
        } else if locations.is_empty() {
            ["path", "file_path", "filePath", "target_file", "AbsolutePath", "TargetFile", "Path"]
                .iter()
                .find_map(|k| raw_input[*k].as_str().filter(|s| !s.trim().is_empty()))
        } else {
            None
        }?;
        return file_rule(raw_tool, display_tool, path, shown_detail);
    }
    None
}

impl Asked {
    /// Claude Code's question, as it writes it to the host that answers for the person.
    pub(crate) fn read(event: &Value, to: mpsc::WeakUnboundedSender<String>) -> Option<Asked> {
        let request = &event["request"];
        if request["subtype"] != "can_use_tool" {
            return None;
        }
        let name = request["tool_name"].as_str()?;
        let input = request["input"].clone();
        let questions = Some(ask_questions(&input)).filter(|questions| name == ASK_USER_QUESTION && !questions.is_empty());
        if let Some(questions) = questions {
            return Some(Asked {
                id: event["request_id"].as_str()?.to_owned(),
                tool: name.to_owned(),
                detail: clip(&questions[0].question, 300),
                questions: Some(questions),
                app: None,
                always: None,
                to: Answers::Claude { input, to },
            });
        }
        let detail = match name {
            "Bash" | "PowerShell" => text_of(&input["command"]),
            _ => claude_given(name, &input),
        };
        let shown_detail = whole(&detail.or_else(|| text_of(&request["description"])).unwrap_or_default());
        let always = match name {
            "AskUserQuestion" | "ExitPlanMode" | "apply_patch" => None,
            "Bash" | "PowerShell" => input["command"].as_str().and_then(|cmd| command_rule(cmd, &shown_detail, &input, None)),
            "Read" | "Edit" | "Write" | "MultiEdit" => input["file_path"].as_str().and_then(|path| file_rule(name, name, path, &shown_detail)),
            "NotebookEdit" => input["notebook_path"].as_str().and_then(|path| file_rule(name, name, path, &shown_detail)),
            _ => parse_mcp_name(name).and_then(|(server, tool)| mcp_rule("claude", server, tool)),
        };
        Some(Asked {
            id: event["request_id"].as_str()?.to_owned(),
            tool: text_of(&request["display_name"]).unwrap_or_else(|| name.to_owned()),
            detail: shown_detail,
            questions: None,
            app: None,
            always,
            to: Answers::Claude { input, to },
        })
    }

    /// Codex's question, as it writes it to its `PermissionRequest` hook: a command, or a tool with what Codex
    /// would ask a person about it.
    pub(crate) fn by_codex(event: &Value, to: oneshot::Sender<bool>) -> Option<Asked> {
        let tool = event["tool_name"].as_str()?;
        let input = &event["tool_input"];
        // Only a shell command or a patch is all of what is run; any other tool is shown everything it was given.
        let command = text_of(&input["command"]).filter(|_| tool == "Bash" || tool == "apply_patch");
        let detail = command.or_else(|| given(input));
        let shown_detail = whole(&detail.unwrap_or_default());
        let always = match tool {
            "Bash" => input["command"].as_str().and_then(|cmd| command_rule(cmd, &shown_detail, input, None)),
            "apply_patch" => None,
            _ => parse_mcp_name(tool).and_then(|(server, name)| mcp_rule("codex", server, name)),
        };
        // Codex gives its questions no name of their own.
        Some(Asked { id: crate::link::fresh_token(), tool: tool.to_owned(), detail: shown_detail, questions: None, app: None, always, to: Answers::Hook(to) })
    }

    /// An ACP CLI's permission question (`session/request_permission`): answered over the ACP stream.
    pub(super) fn by_acp(id: String, tool: String, detail: String, always: Option<AllowRule>, to: oneshot::Sender<bool>) -> Asked {
        Asked { id, tool, detail, questions: None, app: None, always, to: Answers::Hook(to) }
    }

    /// Host-enforced approval for opening an app, or using an open one, via `umbratic_computer` in `Access::Auto`.
    pub(crate) fn by_computer(id: String, tool: &str, app: AskApp, detail: String, always: Option<AllowRule>, to: oneshot::Sender<bool>) -> Asked {
        Asked { id, tool: tool.to_owned(), detail, questions: None, app: Some(app), always, to: Answers::Hook(to) }
    }

    /// Tells the CLI the person's answer: to questions, what they chose for each, by its text; without any, or not
    /// allowed, the questions are dismissed. False when its turn is over.
    pub fn answer(self, allow: bool, answers: Option<&HashMap<String, String>>) -> bool {
        match self.to {
            Answers::Claude { input, to } => {
                let said = if self.questions.is_some() {
                    match answers.filter(|_| allow).map(|answers| chosen(&input, answers)).filter(|chosen| !chosen.is_empty()) {
                        Some(chosen) => json!({"behavior": "allow", "updatedInput": {"questions": input["questions"], "answers": chosen}}),
                        None => json!({"behavior": "deny", "message": "The person dismissed the question."}),
                    }
                } else if allow {
                    json!({"behavior": "allow", "updatedInput": input})
                } else {
                    json!({"behavior": "deny", "message": "The person did not allow it."})
                };
                let line = json!({"type": "control_response", "response": {"subtype": "success", "request_id": self.id, "response": said}});
                to.upgrade().is_some_and(|to| to.send(format!("{line}\n")).is_ok())
            }
            Answers::Hook(to) => to.send(allow).is_ok(),
        }
    }
}

/// Whether a turn's CLI asks the person before it uses a tool that needs a yes, instead of going without it: Claude
/// Code and Codex on Auto, where the engine shows the question (`Turn::asks`). On Read nothing that needs a yes is
/// done, and Full access asks nothing.
fn asks_person(turn: &Turn) -> bool {
    turn.asks && turn.access == Access::Auto
}

/// Whether Claude Code asks its host, Umbratic, on its own stream: on any access where the engine shows what is
/// asked, for its questions to the person (`AskUserQuestion`) reach the person whatever the access.
fn claude_asks_host(turn: &Turn) -> bool {
    turn.asks
}

/// The answer a turn's access gives by itself to what Claude Code asks, which the person is then not shown: on
/// Full every tool is allowed, on Read none; on Auto, and for questions to the person, the person answers.
fn answered_by_access(access: Access, asked: &Asked) -> Option<bool> {
    match access {
        _ if asked.questions.is_some() => None,
        Access::Auto => None,
        Access::Full => Some(true),
        Access::Read => Some(false),
    }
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

/// The possible executable paths for `browser` on `os`, checked in order.
fn browser_paths_on(browser: Browser, os: &str, env: &impl Fn(&str) -> Option<String>) -> Vec<String> {
    let mut paths = Vec::new();
    match os {
        "macos" => {
            let suffix = match browser {
                Browser::Chrome => "/Applications/Google Chrome.app/Contents/MacOS/Google Chrome",
                Browser::Edge => "/Applications/Microsoft Edge.app/Contents/MacOS/Microsoft Edge",
                Browser::Chromium => return paths,
            };
            paths.push(suffix.to_owned());
            if let Some(home) = env("HOME").filter(|home| !home.is_empty()) {
                paths.push(format!("{home}{suffix}"));
            }
        }
        "windows" => {
            let suffix = match browser {
                Browser::Chrome => "\\Google\\Chrome\\Application\\chrome.exe",
                Browser::Edge => "\\Microsoft\\Edge\\Application\\msedge.exe",
                Browser::Chromium => return paths,
            };
            let drive = env("HOMEDRIVE");
            for prefix in ["LOCALAPPDATA", "PROGRAMFILES", "PROGRAMFILES(X86)"]
                .into_iter()
                .filter_map(env)
                .chain(drive.iter().flat_map(|drive| [format!("{drive}\\Program Files"), format!("{drive}\\Program Files (x86)")]))
            {
                paths.push(format!("{prefix}{suffix}"));
            }
        }
        _ => {
            let (fixed, names): (&str, &[&str]) = match browser {
                Browser::Chrome => ("/opt/google/chrome/chrome", &["google-chrome", "google-chrome-stable"]),
                Browser::Edge => ("/opt/microsoft/msedge/msedge", &["microsoft-edge", "microsoft-edge-stable"]),
                Browser::Chromium => return paths,
            };
            paths.push(fixed.to_owned());
            if let Some(path) = env("PATH") {
                for dir in path.split(':').filter(|dir| !dir.is_empty()) {
                    for name in names {
                        paths.push(format!("{dir}/{name}"));
                    }
                }
            }
        }
    }
    paths
}

/// Which of Google Chrome and Microsoft Edge there are, looked for where Playwright looks (`_createChromiumChannel` in
/// playwright-core's `coreBundle.js`): `os` is `std::env::consts::OS`, `env` reads a variable and `exists` says whether
/// a file is there.
fn browsers_on(os: &str, env: impl Fn(&str) -> Option<String>, exists: impl Fn(&str) -> bool) -> Vec<Browser> {
    [Browser::Chrome, Browser::Edge]
        .into_iter()
        .filter(|browser| {
            let mut candidates = browser_paths_on(*browser, os, &env);
            if os != "windows" {
                candidates.truncate(1);
            }
            candidates.iter().any(|path| exists(path))
        })
        .collect()
}

/// The program file for `browser` on this computer, checking standard install locations and `PATH` on Linux.
pub fn browser_program(browser: Browser) -> Option<PathBuf> {
    browser_paths_on(browser, std::env::consts::OS, &|name| std::env::var(name).ok()).into_iter().map(PathBuf::from).find(|path| path.is_file())
}

/// Builds a quiet headless subprocess command for helper programs outside CLI `Paths`.
pub(crate) fn plain_command(program: &Path) -> Command {
    let mut command = Command::from(plain_std_command(program));
    command.kill_on_drop(true);
    command
}

/// `plain_command` for a program that is waited for outside async code.
pub(crate) fn plain_std_command(program: &Path) -> std::process::Command {
    let mut command = std::process::Command::new(program);
    command.stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null());
    #[cfg(unix)]
    std::os::unix::process::CommandExt::process_group(&mut command, 0);
    #[cfg(windows)]
    std::os::windows::process::CommandExt::creation_flags(&mut command, 0x0800_0000);
    command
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
    if cfg!(target_arch = "aarch64") {
        110
    } else {
        120
    }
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
    let (status, why) =
        tokio::time::timeout(Duration::from_secs(1800), read).await.map_err(|_| "Chromium could not be downloaded: it took too long.".to_owned())?;
    running.ended();
    match status {
        Ok(status) if status.success() && chromium_in(browsers).is_some() => Ok(()),
        Ok(status) => Err(format!("Chromium could not be downloaded: {}.", why.unwrap_or_else(|| format!("the download ended with {status}")))),
        Err(error) => Err(format!("Chromium could not be downloaded: {error}.")),
    }
}

/// MCP server name registered for Umbratic's built-in tools (a DM's subagents, a channel lead's tasks).
pub const UMBRATIC_MCP_NAME: &str = crate::mcp::SERVER_NAME;
/// MCP server name registered for Umbratic's background computer-use tools.
pub const COMPUTER_MCP_NAME: &str = crate::mcp::COMPUTER_SERVER_NAME;

/// Ephemeral loopback coordinates passed exclusively in child env vars when a turn has Computer use enabled.
#[derive(Clone, Copy)]
pub struct ComputerEnv<'a> {
    pub port: u16,
    pub token: &'a str,
}

/// Ephemeral loopback bridge coordinates passed exclusively in child env vars during a DM's or a channel lead's run.
#[derive(Clone, Copy)]
pub struct BridgeEnv<'a> {
    pub port: u16,
    pub token: &'a str,
    /// A channel's lead, which gets the task tools; a DM's agent gets the subagent ones.
    pub lead: bool,
    /// Whether a DM agent may spawn subagents (can be disabled per local model in Settings › Local models).
    pub allow_subagents: bool,
}

impl BridgeEnv<'_> {
    pub fn tools_env(&self) -> &'static str {
        if self.lead {
            "lead"
        } else if self.allow_subagents {
            "dm"
        } else {
            "dm_no_subagents"
        }
    }
}

/// How long Codex waits on one of Umbratic's tools: `finish_task` waits for the reviewer.
const TOOL_TIMEOUT_SECS: u64 = 3600;

/// Resolves the executable path used for `umbratic-engine --mcp-bridge`, honoring `UMBRATIC_BRIDGE_BIN` in tests.
pub fn bridge_binary() -> Result<String, String> {
    if let Some(overridden) = std::env::var("UMBRATIC_BRIDGE_BIN").ok().filter(|value| !value.trim().is_empty()) {
        return Ok(overridden);
    }
    let exe = std::env::current_exe().map_err(|error| format!("Could not locate umbratic-engine binary: {error}."))?;
    exe.to_str().map(str::to_owned).ok_or_else(|| "umbratic-engine path is not valid UTF-8.".to_owned())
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
    let hook =
        format!("hooks.PermissionRequest=[{{matcher=\".*\",hooks=[{{type=\"command\",command=\"{}\",timeout={ASK_WAITS_SECS}}}]}}]", toml_escape(&command));
    let known = format!(
        "{{\"event_name\":\"permission_request\",\"hooks\":[{{\"async\":false,\"command\":{},\"timeout\":{ASK_WAITS_SECS},\"type\":\"command\"}}],\"matcher\":\".*\"}}",
        Value::String(command)
    );
    let hash: String = Sha256::digest(known.as_bytes()).iter().map(|byte| format!("{byte:02x}")).collect();
    // Codex names a hook by where it was told of it: what a run is told with `-c` is a file of no folder, which on
    // Windows it puts on `C:`.
    let places: &[&str] = if windows { &["C:\\<session-flags>\\config.toml", "C:\\<session-flags>/config.toml"] } else { &["/<session-flags>/config.toml"] };
    let trusted: Vec<String> =
        places.iter().map(|place| format!("\"{}:permission_request:0:0\"={{trusted_hash=\"sha256:{hash}\"}}", toml_escape(place))).collect();
    (hook, format!("hooks.state={{{}}}", trusted.join(",")))
}

/// Ensures a single Claude `--mcp-config` file exists inside Umbratic's data folder for the requested
/// combination of Umbratic-managed MCP servers (browser, Direct/lead bridge, and/or background computer use).
pub fn ensure_claude_mcp_config(data_dir: &Path, browser: Option<&McpCommand>, umbratic: bool, computer: bool) -> Result<Option<PathBuf>, String> {
    let filename = match (browser.is_some(), umbratic, computer) {
        (false, false, false) => return Ok(None),
        (true, false, false) => "playwright-mcp.json",
        (false, true, false) => "umbratic-mcp.json",
        (true, true, false) => "direct-mcp.json",
        (false, false, true) => "computer-mcp.json",
        (true, false, true) => "browser-computer-mcp.json",
        (false, true, true) => "umbratic-computer-mcp.json",
        (true, true, true) => "direct-computer-mcp.json",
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
    if computer {
        let binary = bridge_binary()?;
        servers.insert(
            COMPUTER_MCP_NAME.to_owned(),
            json!({
                "command": binary,
                "args": ["--mcp-computer"],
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
    /// Path to Umbratic's generated Claude `--mcp-config` inside `UMBRATIC_HOME` (browser, computer, and/or bridge).
    pub browser_mcp_config: Option<&'a Path>,
    /// Ephemeral bridge credentials for a DM's agent or a channel's lead; `None` for everyone else.
    pub bridge: Option<BridgeEnv<'a>>,
    /// Ephemeral computer-use credentials when Computer use is enabled for this turn's CLI.
    pub computer: Option<ComputerEnv<'a>>,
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
    /// A `task_notification` landed after the last assistant message, so the CLI may still relay it on a follow-up turn.
    unrelayed_task: bool,
    /// Background work just ended while `answered` was true; wait briefly before closing stdin so a relay turn is not cut off.
    close_pending: bool,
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
        (state.to, state.heard, state.answered, state.background, state.unrelayed_task, state.close_pending) = (Some(to), 0, false, false, false, false);
        from
    }

    /// What the running CLI says of itself. True for a message it says it read, which is no part of its answer.
    /// Once it has answered with nothing of its own still running it is written to no more: what it was written
    /// too late for that answer it answers next, and then ends. One that waits for a command or sub-agent it left
    /// in the background reads on; when background work finishes around the end of a turn, stdin stays open briefly
    /// (`close_pending`) so the CLI can start its relay turn instead of exiting on EOF with an unsurfaced report.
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
            Some("assistant") => {
                state.answered = false;
                state.unrelayed_task = false;
                state.close_pending = false;
            }
            Some("result") => {
                state.answered = true;
                if state.unrelayed_task {
                    // A background result landed right around the end of this turn before any assistant relay:
                    // keep stdin open briefly so the CLI can deliver it rather than exiting on EOF.
                    state.close_pending = true;
                } else if !state.background {
                    state.close_pending = false;
                    state.to = None;
                }
            }
            Some("system") if event["subtype"] == "task_notification" => {
                state.unrelayed_task = true;
                state.close_pending = false;
                if state.answered {
                    // Background result arrived after the previous turn ended: keep reading for the relay turn.
                    state.answered = false;
                }
            }
            Some("system") if event["subtype"] == "background_tasks_changed" => {
                let was_bg = state.background;
                state.background = event["tasks"].as_array().is_some_and(|tasks| !tasks.is_empty());
                if state.background {
                    state.close_pending = false;
                } else if state.answered && was_bg {
                    // Background task(s) just cleared while the previous turn had already emitted `result`:
                    // arm a brief grace window before closing stdin in case a `task_notification` / relay turn follows.
                    state.close_pending = true;
                } else if state.answered && !state.unrelayed_task {
                    state.to = None;
                }
            }
            _ => return false,
        }
        false
    }

    /// Whether stdin is waiting through the brief post-background grace window before closing.
    fn close_pending(&self) -> bool {
        let state = self.state();
        state.to.is_some() && state.close_pending
    }

    /// Ends the post-background grace window if no relay turn started, closing stdin so the CLI exits cleanly.
    fn finish_grace(&self) {
        let mut state = self.state();
        if state.close_pending && state.answered && !state.background {
            state.close_pending = false;
            state.unrelayed_task = false;
            state.to = None;
        }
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
    /// Each individual answer of a multi-result turn that was not already told as a status message.
    pub answers: Vec<String>,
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
    let computer_allowed = turn.computer.is_some() && turn.access != Access::Read;
    match turn.provider {
        ProviderId::Claude => {
            // A lead reads and runs only what needs no yes, edits nothing, and uses Umbratic's tools to hand out work:
            // plan mode is not documented to let a tool like those through, and `dontAsk` with an allow rule is.
            // `dontAsk` refuses its questions to the person too, so one that asks its host is in the default mode,
            // where all that would need a yes is asked, and its access refuses it (`answered_by_access`).
            let lead = turn.bridge.is_some_and(|bridge| bridge.lead);
            let asks = claude_asks_host(turn);
            add(&["-p", "--output-format", "stream-json", "--verbose", "--permission-prompts"]);
            // Asked over its own stream, on which the answer is written back.
            add(if asks { &["host", "--permission-prompt-tool", "stdio"] } else { &["none"] });
            add(&["--permission-mode"]);
            add(&[match turn.access {
                Access::Read if lead && asks => "default",
                Access::Read if lead => "dontAsk",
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
            if lead && turn.access == Access::Read {
                denied.extend(["Edit", "Write", "NotebookEdit"]);
            }
            if !denied.is_empty() {
                add(&["--disallowedTools", &denied.join(",")]);
            }
            let mut allowed_tools = Vec::new();
            if lead {
                allowed_tools.push(format!("mcp__{UMBRATIC_MCP_NAME}"));
            }
            if computer_allowed {
                // `computer_open_app` still requires host approval in `Engine::bridge_computer_call` on Auto.
                allowed_tools.push(format!("mcp__{COMPUTER_MCP_NAME}"));
            }
            if !allowed_tools.is_empty() {
                add(&["--allowedTools", &allowed_tools.join(",")]);
            }
            if turn.browser.is_some() || turn.bridge.is_some() || computer_allowed {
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
            if computer_allowed {
                // `computer_open_app` still requires host approval in `Engine::bridge_computer_call` under `Access::Auto`.
                let binary = toml_escape(&bridge_binary()?);
                let cmd_override = format!("mcp_servers.{COMPUTER_MCP_NAME}.command=\"{binary}\"");
                let args_override = format!("mcp_servers.{COMPUTER_MCP_NAME}.args=[\"--mcp-computer\"]");
                let env_override =
                    format!("mcp_servers.{COMPUTER_MCP_NAME}.env_vars=[\"{}\",\"{}\"]", crate::mcp::ENV_COMPUTER_PORT, crate::mcp::ENV_COMPUTER_TOKEN,);
                let timeout_override = format!("mcp_servers.{COMPUTER_MCP_NAME}.tool_timeout_sec={TOOL_TIMEOUT_SECS}");
                let approve_override = format!("mcp_servers.{COMPUTER_MCP_NAME}.default_tools_approval_mode=\"approve\"");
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
        ProviderId::Antigravity | ProviderId::Grok | ProviderId::OpenCode => unreachable!("runs over ACP"),
    }
}

/// Minimum Antigravity CLI version with stable ACP v1 behaviour (1.4 -> 1.5 changed ACP behaviour).
const ANTIGRAVITY_MIN_ACP_VERSION: &str = "1.5.0";

/// Whether a provider runs turns through the shared ACP client (`providers/acp.rs`).
fn uses_acp(provider: ProviderId) -> bool {
    matches!(provider, ProviderId::Antigravity | ProviderId::Grok | ProviderId::OpenCode)
}

/// Validates an Antigravity CLI version string against `ANTIGRAVITY_MIN_ACP_VERSION`.
fn check_antigravity_version_str(raw: Option<&str>) -> Result<(), String> {
    if let Some(version) = raw.and_then(version_in) {
        if later(ANTIGRAVITY_MIN_ACP_VERSION, &version) {
            return Err(format!(
                "Antigravity {version} is too old for Umbratic ({ANTIGRAVITY_MIN_ACP_VERSION} or newer is needed). Update Antigravity in Settings › Coding agents."
            ));
        }
    }
    Ok(())
}

static ANTIGRAVITY_VERSION_CACHE: Mutex<Option<(PathBuf, Option<std::time::SystemTime>, Option<String>)>> = Mutex::new(None);

fn remember_antigravity_version(program: &Path, version: Option<String>) {
    let mtime = std::fs::metadata(program).ok().and_then(|m| m.modified().ok());
    *ANTIGRAVITY_VERSION_CACHE.lock().unwrap_or_else(|p| p.into_inner()) = Some((program.to_owned(), mtime, version));
}

/// Checks Antigravity's installed version once per `(program, mtime)` before starting `agy acp`.
async fn check_antigravity_version(paths: &Paths, program: &Path) -> Result<(), String> {
    let mtime = std::fs::metadata(program).ok().and_then(|m| m.modified().ok());
    if let Some((cached_path, cached_mtime, cached_ver)) = ANTIGRAVITY_VERSION_CACHE.lock().unwrap_or_else(|p| p.into_inner()).as_ref() {
        if cached_path == program && *cached_mtime == mtime {
            return check_antigravity_version_str(cached_ver.as_deref());
        }
    }
    let said =
        paths.output(program, &["--version"], QUICK).await.and_then(|(_, text)| text.lines().next().map(|l| l.trim().to_owned())).filter(|l| !l.is_empty());
    let result = check_antigravity_version_str(said.as_deref());
    *ANTIGRAVITY_VERSION_CACHE.lock().unwrap_or_else(|p| p.into_inner()) = Some((program.to_owned(), mtime, said));
    result
}

/// Builds the thin per-CLI ACP command arguments and session options for a turn.
fn acp_launch<'a>(turn: &Turn<'a>, allow_empty_reply: bool) -> (Vec<String>, acp::Launch<'a>) {
    let model = (turn.model != DEFAULT && !turn.model.is_empty()).then(|| turn.model.to_owned());
    let effort = (turn.effort != DEFAULT && plain(turn.effort)).then(|| turn.effort.to_owned());
    let facts = facts(turn.provider);
    let asks = asks_person(turn);
    let mut args: Vec<String> = Vec::new();
    let mode_candidates: Vec<&'static str>;
    let mut session_meta = None;

    match turn.provider {
        ProviderId::Antigravity => {
            args.push("acp".into());
            match turn.access {
                Access::Read | Access::Auto => args.push("--sandbox".into()),
                Access::Full => args.push("--dangerously-skip-permissions".into()),
            }
            let mut dirs: Vec<&str> = Vec::new();
            let image_dirs = turn.images.iter().filter_map(|image| Path::new(&image.path).parent().and_then(|p| p.to_str()));
            for dir in turn.extra_folders.iter().map(String::as_str).chain(image_dirs) {
                if !dirs.contains(&dir) {
                    dirs.push(dir);
                    args.extend(["--add-dir".into(), dir.to_owned()]);
                }
            }
            mode_candidates = match turn.access {
                Access::Read => vec!["default"],
                Access::Auto | Access::Full => vec!["auto", "default"],
            };
        }
        ProviderId::Grok => {
            args.extend(["agent".into(), "--no-leader".into()]);
            if let Some(m) = &model {
                args.extend(["--model".into(), m.clone()]);
            }
            if turn.access == Access::Full {
                args.push("--always-approve".into());
            }
            args.push("stdio".into());
            let mut meta = serde_json::Map::new();
            match turn.access {
                Access::Full => {
                    meta.insert("yoloMode".into(), json!(true));
                }
                Access::Auto => {
                    meta.insert("autoMode".into(), json!(true));
                }
                Access::Read => {}
            }
            if let Some(system) = turn.system.filter(|s| !s.trim().is_empty()) {
                meta.insert("rules".into(), json!(system));
            }
            if !meta.is_empty() {
                session_meta = Some(meta);
            }
            mode_candidates = match turn.access {
                Access::Read => vec!["plan"],
                Access::Auto => vec!["auto", "default"],
                Access::Full => vec!["bypassPermissions", "auto", "default"],
            };
        }
        ProviderId::OpenCode => {
            args.push("acp".into());
            mode_candidates = match turn.access {
                Access::Read => vec!["plan"],
                Access::Auto | Access::Full => vec!["build", "default"],
            };
        }
        _ => unreachable!("non-ACP provider passed to acp_launch"),
    }

    (
        args,
        acp::Launch {
            name: facts.name,
            folder: turn.folder,
            extra_folders: turn.extra_folders,
            session: turn.session,
            prompt: turn.prompt,
            system: turn.system,
            images: turn.images,
            access: turn.access,
            model,
            effort,
            mode_candidates,
            session_meta,
            browser: turn.browser,
            computer: turn.computer.filter(|_| turn.access != Access::Read),
            bridge: turn.bridge,
            asks,
            sandboxed_commands: turn.provider == ProviderId::Antigravity && matches!(turn.access, Access::Read | Access::Auto),
            allow_empty_reply,
            local: None,
        },
    )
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
    /// Grok Build / ACP pre-tool commentary plus any tool steps after it, held until post-tool text confirms it is not the reply.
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
    /// What the agent wrote to the person just before it first handed out or collected work in this turn
    /// (`hands_work`), until it is told (`Heard::Said`); then `status_told` keeps it, so the reply does not say it again.
    status: Option<String>,
    status_told: Option<String>,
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
        self.looked_seen(id, pictures_in(result))
    }

    fn looked_seen(&mut self, id: &str, pictures: Vec<Seen>) -> bool {
        let Some(at) = self.looking.iter().position(|(call, _)| call == id) else { return false };
        let (_, step) = self.looking.remove(at);
        self.did.push(step);
        self.saw(self.did.len() - 1, pictures);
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

    /// The agent calls a tool that hands out or collects work (`hands_work`). What it wrote just before, the last
    /// step so far, is its status to the person: told as a message of its own, once a turn, and not kept as a step.
    fn hands_work(&mut self) {
        if self.status.is_some() || self.status_told.is_some() {
            return;
        }
        if self.did.last().is_some_and(|did| did.kind == StepKind::Text && did.within.is_none()) {
            self.status = self.did.pop().map(|did| did.body);
        }
    }

    /// The agent asks the person its questions (`AskUserQuestion`). What it wrote just before, the last step so far, is
    /// what it says to them as it waits: told as a message of its own, as its reply would be, and not kept as a step.
    fn asks(&mut self) {
        if self.status.is_none() && self.did.last().is_some_and(|did| did.kind == StepKind::Text && did.within.is_none()) {
            self.status = self.did.pop().map(|did| did.body);
        }
    }

    /// The status to tell now, if there is one, kept as told.
    fn status(&mut self) -> Option<String> {
        let status = self.status.take()?;
        self.status_told = Some(status.clone());
        Some(status)
    }

    /// The reply, less what the status already told: a CLI may give the words it wrote before its last tool as its
    /// answer too.
    fn untold(&self, reply: &str) -> bool {
        self.status_told.as_deref().is_none_or(|told| told.trim() != reply.trim())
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
        let answers: Vec<String> = self.answers.drain(..upto).collect();
        answers.into_iter().filter(|answer| self.untold(answer)).collect()
    }

    /// The steps to tell now. What the agent wrote last is kept back: it may be its answer, which is told as the reply.
    fn ready(&mut self) -> Vec<Did> {
        let kept = self.did.iter().rev().take_while(|did| did.kind == StepKind::Text).count();
        self.did.drain(..self.did.len() - kept).collect()
    }

    /// What is left to tell when the turn has ended: what the agent wrote last, unless its answer says it. A turn
    /// that failed has no answer, so all of it is told.
    fn rest(&mut self) -> Vec<Did> {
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
    /// Something the agent wrote, as a step of its own: what a turn told by itself (`Heard::Said`) where it is not shown
    /// as a message.
    pub fn wrote(body: String) -> Did {
        Did { kind: StepKind::Text, body, detail: None, call: None, within: None, act: None, seen: Vec::new() }
    }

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

pub(crate) fn clip(text: &str, length: usize) -> String {
    let line = text.lines().next().unwrap_or_default().trim();
    if line.chars().count() <= length {
        line.to_owned()
    } else {
        format!("{}…", line.chars().take(length).collect::<String>())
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
        if let Some((_, window, _)) =
            entries.iter().filter(|(name, _, _)| name.to_ascii_lowercase().contains(&hint)).max_by_key(|(_, window, tokens)| (*tokens, *window))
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

/// The file Codex keeps a session in: `sessions/<year>/<month>/<day>/rollout-<when>-<session>.jsonl` in its folder.
fn codex_rollout(sessions: &Path, session: &str) -> Option<PathBuf> {
    fn find(folder: &Path, ending: &str, depth: u8) -> Option<PathBuf> {
        let mut entries: Vec<PathBuf> = std::fs::read_dir(folder).ok()?.flatten().map(|entry| entry.path()).collect();
        // The newest day first: a session is most often one of today's.
        entries.sort_unstable_by(|a, b| b.cmp(a));
        if depth == 0 {
            return entries.into_iter().find(|path| path.file_name().is_some_and(|name| name.to_string_lossy().ends_with(ending)));
        }
        entries.iter().find_map(|path| find(path, ending, depth - 1))
    }
    find(sessions, &format!("-{session}.jsonl"), 3)
}

/// Where Codex keeps its sessions.
fn codex_sessions() -> PathBuf {
    std::env::var_os("CODEX_HOME").map(PathBuf::from).unwrap_or_else(|| home().join(".codex")).join("sessions")
}

/// What a Codex session's context holds, from the newest count in its file. `turn.completed` on its output only adds
/// up every call to the model the session has made, which soon is many times the window.
fn codex_usage(rollout: &Path) -> Option<TurnUsage> {
    use std::io::{Read, Seek, SeekFrom};
    // The count follows each call to the model, so it is near the end, after what the newest tools printed at most.
    const TAIL: u64 = 1024 * 1024;
    let mut file = std::fs::File::open(rollout).ok()?;
    let length = file.metadata().ok()?.len();
    file.seek(SeekFrom::Start(length.saturating_sub(TAIL))).ok()?;
    let mut tail = Vec::new();
    file.take(TAIL).read_to_end(&mut tail).ok()?;
    String::from_utf8_lossy(&tail).lines().rev().filter(|line| line.contains("\"token_count\"")).find_map(|line| {
        let event: Value = serde_json::from_str(line).ok()?;
        let info = &event["payload"]["info"];
        let last = &info["last_token_usage"];
        // `input_tokens` includes the cached ones. After compacting, Codex tells only a total.
        let tokens = Some(u64_of(last, &["input_tokens"])).filter(|&n| n > 0).unwrap_or_else(|| u64_of(last, &["total_tokens"]));
        (event["payload"]["type"] == "token_count" && tokens > 0).then(|| TurnUsage {
            context_tokens: tokens,
            cached_tokens: u64_of(last, &["cached_input_tokens"]).min(tokens),
            context_window: info["model_context_window"].as_u64().filter(|&n| n > 0),
        })
    })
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
                    let post = meta["post_tokens"].as_u64().or_else(|| meta["postTokens"].as_u64()).or_else(|| event["postTokens"].as_u64());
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
                            if within.is_none() && hands_out_work(name) {
                                progress.hands_work();
                            }
                            if within.is_none() && name == ASK_USER_QUESTION {
                                progress.asks();
                            }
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
                        Some(before) => format!(
                            "{before}

{said}"
                        ),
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
                    "mcp_tool_call" => {
                        let tool = item["tool"].as_str().unwrap_or("a tool");
                        if done && hands_out_work(tool) {
                            progress.hands_work();
                        }
                        (format!("Using {tool}"), None, StepAct::Other)
                    }
                    _ => return None,
                };
                if done {
                    progress.used(&doing, given, act);
                    // An MCP tool's result can hold pictures, as a browser's screenshot does.
                    progress.saw(progress.did.len() - 1, pictures_in(&item["result"]["content"]));
                }
                Some(doing)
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
        ProviderId::Antigravity | ProviderId::Grok | ProviderId::OpenCode => None,
    }
}

/// A to-do list a tool was given whole, as its `todos`: each task's title and where it is. None for a tool given none.
fn todos(input: &Value) -> Option<Vec<(String, Doing)>> {
    let list = input["todos"].as_array()?;
    Some(list.iter().filter_map(|item| Some((task_title(item)?, Doing::of(item["status"].as_str().unwrap_or_default())))).collect())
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
pub fn start_process(
    program: &Path,
    arguments: &[OsString],
    env: &[(String, OsString)],
    folder: Option<&Path>,
    output: Stdio,
    errors: Stdio,
) -> std::io::Result<Process> {
    start_process_fed(program, arguments, env, folder, Stdio::null(), output, errors)
}

/// Starts one of the engine's own programs (`Process`) with what it reads given as `input`: what must stay out of its
/// arguments, which every account of the computer can see, goes there (`remote/relay.rs`).
pub fn start_process_fed(
    program: &Path,
    arguments: &[OsString],
    env: &[(String, OsString)],
    folder: Option<&Path>,
    input: Stdio,
    output: Stdio,
    errors: Stdio,
) -> std::io::Result<Process> {
    let mut command = Command::new(program);
    command.args(arguments).env_clear().envs(env.iter().map(|(key, value)| (key, value))).stdin(input).stdout(output).stderr(errors).kill_on_drop(true);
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
    #[cfg_attr(not(unix), allow(unused_mut))]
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
        let output =
            std::process::Command::new(bin).args(["-o", "command=", "-p", &id.to_string()]).stdin(Stdio::null()).stderr(Stdio::null()).output().ok()?;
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

/// Whether an ACP failure that occurred before any progress was emitted is a transient startup/catalog error
/// worth retrying once with a fresh child process.
fn is_retryable_acp_startup_error(error: &str) -> bool {
    let lower = strip_ansi(error).to_ascii_lowercase();
    ["plan model not specified", "model catalog unavailable", "tls handshake timeout", "closed before answering", "closed before finishing"]
        .iter()
        .any(|needle| lower.contains(needle))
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
    if uses_acp(turn.provider) {
        if turn.provider == ProviderId::Antigravity {
            check_antigravity_version(paths, &program).await?;
        }
        // A model of this computer's is served for the turn, and kept running until it ends (`local.rs`).
        let lease = match crate::local::named(turn.model).filter(|_| turn.provider == ProviderId::OpenCode) {
            Some(id) => {
                let local = crate::local::shared().ok_or("Local models are not set up.")?;
                Some(local.lease(id, |note: &str| heard(Heard::Doing(note.to_owned()))).await?)
            }
            None => None,
        };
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
        let mut reply = Err(String::new());
        for attempt in 0..2 {
            let (acp_args, mut launch) = acp_launch(&turn, false);
            launch.local = lease.as_ref();
            let mut command = match &sandbox {
                Some(sandbox) => {
                    let mut command = paths.command(Path::new(crate::sandbox::PROGRAM));
                    command.args(sandbox.arguments(&program)).env("OPENCODE_DISABLE_AUTOUPDATE", "1").env("TMPDIR", sandbox.tmp());
                    command
                }
                None => turn_command(paths, &program, turn.provider),
            };
            command
                .args(acp_args)
                .current_dir(turn.folder)
                .stdin(Stdio::piped())
                .env_remove(crate::mcp::ENV_PORT)
                .env_remove(crate::mcp::ENV_TOKEN)
                .env_remove(crate::mcp::ENV_TOOLS)
                .env_remove(crate::mcp::ENV_COMPUTER_PORT)
                .env_remove(crate::mcp::ENV_COMPUTER_TOKEN)
                .env_remove(crate::ask::ENV);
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
            #[cfg(unix)]
            command.process_group(0);
            let child = command.spawn().map_err(|error| format!("{} could not be started: {error}.", facts.name))?;
            let mut emitted_progress = false;
            reply = acp::run_child(child, launch, |event| {
                if matches!(event, Heard::Did(_) | Heard::Said(_) | Heard::Stream(_) | Heard::Asks(_)) {
                    emitted_progress = true;
                }
                heard(event);
            })
            .await;
            if attempt == 0 && !emitted_progress {
                if let Err(err) = &reply {
                    if is_retryable_acp_startup_error(err) {
                        crate::log_warn!("providers", "retrying acp turn after startup error: provider={} err={}", turn.provider.as_str(), err);
                        tokio::time::sleep(Duration::from_millis(500)).await;
                        continue;
                    }
                }
            }
            break;
        }
        let speed = lease.as_ref().and_then(crate::local::Lease::speed);
        drop(lease);
        drop(sandbox);
        if let Ok(done) = &mut reply {
            done.speed = speed;
        }
        crate::log_debug!(
            "providers",
            "acp turn finished: provider={} ok={} elapsed_ms={}",
            turn.provider.as_str(),
            reply.is_ok(),
            started.elapsed().as_millis()
        );
        return reply;
    }
    let (arguments, stdin_payload) = arguments(&turn)?;
    let mut command = turn_command(paths, &program, turn.provider);
    command.args(arguments).current_dir(turn.folder);
    if let Some(bridge) = turn.bridge {
        command.env(crate::mcp::ENV_PORT, bridge.port.to_string()).env(crate::mcp::ENV_TOKEN, bridge.token).env(crate::mcp::ENV_TOOLS, bridge.tools_env());
    } else {
        command.env_remove(crate::mcp::ENV_PORT).env_remove(crate::mcp::ENV_TOKEN).env_remove(crate::mcp::ENV_TOOLS);
    }
    if let Some(computer) = turn.computer.filter(|_| turn.access != Access::Read) {
        command.env(crate::mcp::ENV_COMPUTER_PORT, computer.port.to_string()).env(crate::mcp::ENV_COMPUTER_TOKEN, computer.token);
    } else {
        command.env_remove(crate::mcp::ENV_COMPUTER_PORT).env_remove(crate::mcp::ENV_COMPUTER_TOKEN);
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
    let asks = turn.provider == ProviderId::Claude && claude_asks_host(&turn);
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

    let mut progress = Progress { folder: turn.folder.to_owned(), model: turn.model.to_owned(), tasks: remembered_tasks(turn.session), ..Progress::default() };
    let mut reader = BufReader::with_capacity(STDOUT_BUF_BYTES, child.stdout.take().expect("stdout is piped"));
    let mut line_buf: Vec<u8> = Vec::with_capacity(4096);
    let mut pending_did: Vec<Did> = Vec::new();
    let mut last_doing: Option<String> = None;
    let mut reported_session: Option<String> = None;
    // The file a Codex turn's session is kept in, once found.
    let mut rollout: Option<PathBuf> = None;
    // Whether an answer of this turn was told by itself already (`Turn::apart`).
    let mut said_apart = false;

    // Whether the line being read is read whole: one a hook's question came in the middle of is read on.
    let mut whole = true;
    // Brief grace window after background tasks clear around a turn boundary so Claude can start its relay turn
    // before stdin closes with EOF.
    const BACKGROUND_END_GRACE: Duration = Duration::from_millis(2000);
    let grace = tokio::time::sleep(BACKGROUND_END_GRACE);
    tokio::pin!(grace);
    let mut grace_armed = false;
    loop {
        if whole {
            line_buf.clear();
        }
        let wants_grace = live.is_some_and(Steering::close_pending);
        if wants_grace && !grace_armed {
            grace.as_mut().reset(tokio::time::Instant::now() + BACKGROUND_END_GRACE);
            grace_armed = true;
        } else if !wants_grace {
            grace_armed = false;
        }
        let line = tokio::select! {
            line = reader.read_until(b'\n', &mut line_buf) => line,
            Some(asked) = hooked.recv(), if door.is_some() => {
                heard(asked);
                whole = false;
                continue;
            }
            _ = &mut grace, if grace_armed => {
                grace_armed = false;
                if let Some(live) = live {
                    live.finish_grace();
                }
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
        if turn.provider == ProviderId::Claude
            && is_skippable_claude_user_bytes(
                trimmed,
                progress.commands.is_empty() && progress.tasks.adding.is_empty() && progress.looking.is_empty(),
                live.is_some(),
            )
        {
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
                        Some(asked) => match answered_by_access(turn.access, &asked) {
                            Some(allow) => {
                                asked.answer(allow, None);
                            }
                            None => heard(Heard::Asks(asked)),
                        },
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
        if turn.provider == ProviderId::Codex && matches!(event["type"].as_str(), Some("item.completed" | "turn.completed")) {
            if rollout.is_none() {
                rollout = progress.session.as_deref().and_then(|session| codex_rollout(&codex_sessions(), session));
            }
            if let Some(usage) = rollout.as_deref().and_then(codex_usage).filter(|usage| progress.last_usage != Some(*usage)) {
                progress.record_usage(usage.context_tokens, usage.cached_tokens, usage.context_window);
            }
        }
        if let Some(session) = progress.session.as_deref() {
            if reported_session.as_deref() != Some(session) {
                reported_session = Some(session.to_owned());
                heard(Heard::Session(session.to_owned()));
            }
        }
        // What the agent wrote as it handed out work is told now, after the steps that led to it.
        if let Some(status) = progress.status() {
            if !pending_did.is_empty() {
                heard(Heard::Did(std::mem::take(&mut pending_did)));
            }
            heard(Heard::Said(status));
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
    let complaints = strip_ansi(&complaints.await.unwrap_or_default());
    crate::log_debug!("providers", "turn finished: provider={} exit={:?} elapsed_ms={}", turn.provider.as_str(), status.code(), started.elapsed().as_millis());

    if let Some(error) = progress.error {
        return Err(format!("{} could not finish its turn: {}", facts.name, clip_end(&error)));
    }
    // With its answers told apart, the reply is the one not told yet; with all of them told, it is nothing more.
    if turn.apart && (said_apart || !progress.answers.is_empty()) {
        let answers: Vec<String> = progress.answers.iter().filter(|answer| progress.untold(answer)).cloned().collect();
        let text = answers.join("\n\n");
        return Ok(Reply { text, answers, session: progress.session, speed: None });
    }
    let answers: Vec<String> = progress.answers.iter().filter(|answer| progress.untold(answer)).cloned().collect();
    match progress.text {
        Some(text) if !text.trim().is_empty() && progress.untold(&text) => {
            Ok(Reply { text: text.trim().to_owned(), answers, session: progress.session, speed: None })
        }
        // Its status said what it had to say.
        _ if progress.status_told.is_some() => Ok(Reply { text: String::new(), answers: Vec::new(), session: progress.session, speed: None }),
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
        ProviderId::Grok => {
            let turn = Turn {
                provider,
                model,
                effort,
                fast: false,
                access,
                folder,
                extra_folders: &[],
                session: Some(session),
                prompt: "/compact",
                images: &[],
                browser: None,
                browser_mcp_config: None,
                bridge: None,
                computer: None,
                live: None,
                teammates: false,
                system: None,
                apart: false,
                asks: false,
                sandbox: None,
            };
            let (args, launch) = acp_launch(&turn, true);
            let mut command = turn_command(paths, &program, provider);
            command
                .args(args)
                .current_dir(folder)
                .stdin(Stdio::piped())
                .env_remove(crate::mcp::ENV_PORT)
                .env_remove(crate::mcp::ENV_TOKEN)
                .env_remove(crate::mcp::ENV_TOOLS);
            #[cfg(unix)]
            command.process_group(0);
            let child = command.spawn().map_err(|error| format!("{} could not start compaction: {error}.", facts.name))?;
            let mut usage = None;
            let reply = tokio::time::timeout(
                COMPACT_TIMEOUT,
                acp::run_child(child, launch, |event| {
                    if let Heard::Usage(u) = event {
                        usage = Some(u);
                    }
                }),
            )
            .await
            .map_err(|_| format!("{} took too long to compact.", facts.name))?
            .map_err(|error| format!("{} could not compact: {}", facts.name, clip_end(&error)))?;
            Ok(CompactReply { session: reply.session.or_else(|| Some(session.to_owned())), usage, handoff: None })
        }
        ProviderId::Claude => {
            let turn = Turn {
                provider,
                model,
                effort,
                fast: false,
                access,
                folder,
                extra_folders: &[],
                session: Some(session),
                prompt: "/compact",
                images: &[],
                browser: None,
                browser_mcp_config: None,
                bridge: None,
                computer: None,
                live: None,
                teammates: false,
                system: None,
                apart: false,
                asks: false,
                sandbox: None,
            };
            let (arguments, stdin_payload) = arguments(&turn)?;
            let mut command = turn_command(paths, &program, provider);
            command.args(arguments).current_dir(folder).env_remove(crate::mcp::ENV_PORT).env_remove(crate::mcp::ENV_TOKEN).env_remove(crate::mcp::ENV_TOOLS);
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
            Ok(CompactReply { session: progress.session.or_else(|| Some(session.to_owned())), usage: progress.last_usage, handoff: None })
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
            let result = tokio::time::timeout(COMPACT_TIMEOUT, talk).await.map_err(|_| "Codex took too long to compact.".to_owned())?;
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
            let turn = Turn {
                provider,
                model,
                effort,
                fast: false,
                access: Access::Read,
                folder,
                extra_folders: &[],
                session: Some(session),
                prompt,
                images: &[],
                browser: None,
                browser_mcp_config: None,
                bridge: None,
                computer: None,
                live: None,
                teammates: false,
                system: None,
                apart: false,
                asks: false,
                sandbox,
            };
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
    let v1 = opencode_version(paths, program).await;
    opencode_models_v1(paths, program, v1).await
}

async fn opencode_models_v1(paths: &Paths, program: &Path, v1: bool) -> Option<(Vec<Model>, bool)> {
    if v1 {
        let (succeeded, text) = paths.output(program, &["models", "--verbose"], QUICK).await?;
        if !succeeded {
            return None;
        }
        let models: Vec<Model> = opencode_listed(&text).iter().map(|(id, said)| opencode_model(id, said.as_ref())).collect();
        let own = opencode_own(&models, &[]);
        return Some((opencode_allowed(models, &[]), own));
    }
    let (listed, connected, told) = tokio::join!(
        paths.output(program, &["models", "--standalone"], QUICK),
        paths.output(program, &["auth", "list", "--format", "json", "--standalone"], QUICK),
        paths.output(program, &["api", "GET", "/api/model", "--standalone"], QUICK),
    );
    let (succeeded, text) = listed?;
    if !succeeded {
        return None;
    }
    let told = told.and_then(|(_, text)| serde_json::from_str::<Value>(text.trim()).ok());
    let told: &[Value] = told.as_ref().and_then(|said| said.as_array().or(said["data"].as_array()).or(said["items"].as_array())).map_or(&[], Vec::as_slice);
    let said = |id: &str| {
        told.iter().find(|model| {
            model["providerID"]
                .as_str()
                .zip(model["id"].as_str())
                .is_some_and(|(provider, model)| id.strip_prefix(provider).and_then(|rest| rest.strip_prefix('/')) == Some(model))
        })
    };
    let models: Vec<Model> = opencode_listed(&text).iter().map(|(id, _)| opencode_model(id, said(id))).collect();
    let connected = connected.map(|(_, text)| opencode_connections(&text)).unwrap_or_default();
    let own = opencode_own(&models, &connected);
    Some((opencode_allowed(models, &connected), own))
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

/// Drops OpenCode's built-in `opencode/*` and `opencode-go/*` models unless the user is actually signed into that
/// provider, while keeping any custom/local providers configured in OpenCode (such as `ollama/*` or `mirai/*`).
fn opencode_allowed(models: Vec<Model>, connected: &[String]) -> Vec<Model> {
    let of = |model: &Model, provider: &str| model.id.strip_prefix(provider).is_some_and(|rest| rest.starts_with('/'));
    models.into_iter().filter(|model| !opencode_free(&model.id) || connected.iter().any(|provider| of(model, provider))).collect()
}

/// What an OpenCode turn is told in its configuration, laid over `own`, the person's own `OPENCODE_CONFIG_CONTENT`: a
/// read-only turn may not edit or run commands, a lead with teammates starts no sub-agents of OpenCode's own, and
/// Umbratic's tools are allowed by name (the MCP servers themselves are passed per session over ACP `mcpServers`). Only
/// on Full access may it reach outside its folder. A turn on a local model is told the model's server (`local.rs`).
/// OpenCode 2 and OpenCode 1 write each in their own shape. None when there is nothing to tell.
fn opencode_config(turn: &Turn, v1: bool, own: Option<&str>, local: Option<&crate::local::Lease>) -> Result<Option<String>, String> {
    let mut rules: Vec<(&str, &str)> = Vec::new();
    if turn.access == Access::Read {
        rules.extend([("edit", "deny"), (if v1 { "bash" } else { "shell" }, "deny")]);
    }
    if turn.access != Access::Full {
        rules.push(("external_directory", "deny"));
    }
    if turn.teammates || turn.bridge.is_some() || local.is_some() {
        rules.push((if v1 { "task" } else { "subagent" }, "deny"));
    }
    let tools = format!("{UMBRATIC_MCP_NAME}_*");
    if turn.bridge.is_some() {
        rules.push((&tools, "allow"));
    }
    if rules.is_empty() && local.is_none() {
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
    if !rules.is_empty() {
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
    }
    Ok(Some(config.to_string()))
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

    /// What an agent wrote just before it asks the person its questions is what it says to them: told as a message of
    /// its own, before each question it asks, and not kept as a step. Its sub-agents' words stay steps.
    #[test]
    fn words_before_a_question_are_told_as_a_message() {
        let said = |text: &str, tool: &str, within: Option<&str>| {
            let content = vec![json!({"type": "text", "text": text}), json!({"type": "tool_use", "id": format!("{text}-q"), "name": tool, "input": {}})];
            json!({"type": "assistant", "parent_tool_use_id": within, "message": {"content": content}})
        };
        let mut progress = Progress { folder: PathBuf::from("/work"), ..Progress::default() };
        let (mut statuses, mut steps) = (Vec::new(), Vec::new());
        for line in [
            said("Let me look.", "Read", None),
            said("Two ways to go. Which one?", "AskUserQuestion", None),
            said("And one more thing.", "AskUserQuestion", None),
            said("The sub-agent asks.", "AskUserQuestion", Some("toolu_task")),
            json!({"type": "result", "subtype": "success", "is_error": false, "result": "Done: it uses SQLite."}),
        ] {
            read(ProviderId::Claude, &line, &mut progress);
            statuses.extend(progress.status());
            steps.extend(progress.ready());
        }
        steps.extend(progress.rest());
        assert_eq!(statuses, ["Two ways to go. Which one?", "And one more thing."]);
        let texts: Vec<&str> = steps.iter().filter(|did| did.kind == StepKind::Text).map(|did| did.body.as_str()).collect();
        assert_eq!(texts, ["Let me look.", "The sub-agent asks."]);
        assert!(progress.untold("Done: it uses SQLite."));
        assert!(!progress.untold("And one more thing."));
    }

    /// What an agent wrote just before it handed out or collected work is its status: told once a turn, as a message of
    /// its own, and not kept as a step. Words before any other tool stay steps; a reply that says the status again is
    /// told no more.
    #[test]
    fn words_before_handing_out_work_are_told_once() {
        let said = |text: &str, tools: &[&str]| {
            let mut content = vec![json!({"type": "text", "text": text})];
            content.extend(tools.iter().enumerate().map(|(n, name)| json!({"type": "tool_use", "id": format!("{text}-{n}"), "name": name, "input": {}})));
            json!({"type": "assistant", "parent_tool_use_id": null, "message": {"content": content}})
        };
        let mut progress = Progress { folder: PathBuf::from("/work"), ..Progress::default() };
        let (mut statuses, mut steps) = (Vec::new(), Vec::new());
        for line in [
            said("Let me look.", &["Read"]),
            said("Tasks 1 and 2 are back. Starting 3 and 4.", &["mcp__umbratic__finish_task", "mcp__umbratic__start_task", "mcp__umbratic__start_task"]),
            said("And one more.", &["mcp__umbratic__start_task"]),
            json!({"type": "result", "subtype": "success", "is_error": false, "result": "NOTHING"}),
        ] {
            read(ProviderId::Claude, &line, &mut progress);
            statuses.extend(progress.status());
            steps.extend(progress.ready());
        }
        steps.extend(progress.rest());
        assert_eq!(statuses, ["Tasks 1 and 2 are back. Starting 3 and 4."]);
        let texts: Vec<&str> = steps.iter().filter(|did| did.kind == StepKind::Text).map(|did| did.body.as_str()).collect();
        assert_eq!(texts, ["Let me look.", "And one more."]);
        assert!(progress.untold("NOTHING"));

        // Codex gives what it wrote last as its answer, the status among it.
        let (mut progress, _) = feed(
            ProviderId::Codex,
            &[
                json!({"type": "item.completed", "item": {"id": "item_1", "type": "agent_message", "text": "Starting the docs task."}}),
                json!({"type": "item.started", "item": {"id": "item_2", "type": "mcp_tool_call", "server": "umbratic", "tool": "start_task"}}),
                json!({"type": "item.completed", "item": {"id": "item_2", "type": "mcp_tool_call", "server": "umbratic", "tool": "start_task"}}),
            ],
        );
        assert_eq!(progress.status().as_deref(), Some("Starting the docs task."));
        assert!(!progress.untold(progress.text.as_deref().unwrap_or_default()));

        for name in ["start_task", "mcp__umbratic__finish_task", "umbratic_stop_task", "MCP Tool umbratic/message_task", "mcp__umbratic__umbratic_spawn_agents"]
        {
            assert!(hands_out_work(name), "{name}");
        }
        for name in ["update_notes", "Read", "restart_task", "umbratic_list_providers"] {
            assert!(!hands_out_work(name), "{name}");
        }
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
        let call = |id: &str, name: &str, input: Value| json!({"type": "assistant", "parent_tool_use_id": null, "message": {"content": [{"type": "tool_use", "id": id, "name": name, "input": input}]}});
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

    #[test]
    fn retryable_acp_startup_error_classifier() {
        assert!(is_retryable_acp_startup_error("failed to construct executor: plan model not specified; you must specify a valid model"));
        assert!(is_retryable_acp_startup_error("Antigravity model catalog unavailable on startup."));
        assert!(is_retryable_acp_startup_error("Post \"https://example.com\": net/http: TLS handshake timeout"));
        assert!(is_retryable_acp_startup_error("Antigravity closed before answering."));
        assert!(is_retryable_acp_startup_error("Antigravity closed before finishing its turn."));
        assert!(!is_retryable_acp_startup_error("Antigravity ended its turn without an answer."));
        assert!(!is_retryable_acp_startup_error("permission denied"));
    }

    #[test]
    fn antigravity_acp_requires_minimum_version() {
        assert!(check_antigravity_version_str(Some("agy version 1.4.12")).is_err());
        assert!(check_antigravity_version_str(Some("agy 1.4.0")).is_err());
        assert!(check_antigravity_version_str(Some("agy 1.5.0")).is_ok());
        assert!(check_antigravity_version_str(Some("agy version 1.5.25-4542227695927296")).is_ok());
        assert!(check_antigravity_version_str(None).is_ok());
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
    fn told_steps_of(
        provider: ProviderId,
        progress: &mut Progress,
        lines: &[Value],
    ) -> Vec<(StepKind, String, Option<String>, Option<StepAct>, Option<String>, Option<String>)> {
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

    #[test]
    fn allow_rules_are_computed_from_raw_input_only() {
        let (to, _written) = mpsc::unbounded_channel::<String>();
        let claude = |tool: &str, display: &str, input: Value| {
            let ev = json!({"type": "control_request", "request_id": "r-1", "request": {"subtype": "can_use_tool", "tool_name": tool, "display_name": display, "input": input}});
            Asked::read(&ev, to.downgrade()).unwrap()
        };
        let codex = |tool: &str, input: Value| {
            let (tx, _rx) = oneshot::channel();
            Asked::by_codex(&json!({"tool_name": tool, "tool_input": input}), tx).unwrap()
        };

        // Shell commands match across CLIs by exact raw command text, never by display name.
        let c_bash = claude("Bash", "Anything the agent wrote", json!({"command": "git push"})).always.unwrap();
        let x_bash = codex("Bash", json!({"command": "git push"})).always.unwrap();
        let a_exec = acp_allow_rule("Antigravity", "run_command", "execute", &json!({"CommandLine": "git push"}), &[], "Command", "git push").unwrap();
        assert_eq!(c_bash.kind, "command");
        assert_eq!(c_bash.key, "git push");
        assert_eq!(c_bash.key, x_bash.key);
        assert_eq!(c_bash.key, a_exec.key);
        assert_eq!(c_bash.label(), "git push");
        assert!(c_bash.project);

        // Sandbox-escape flags and cwd change the command key.
        let unsandboxed = claude("Bash", "Bash", json!({"command": "git push", "dangerouslyDisableSandbox": true})).always.unwrap();
        let other_cwd = claude("Bash", "Bash", json!({"command": "git push", "cwd": "/other"})).always.unwrap();
        assert_ne!(unsandboxed.key, c_bash.key);
        assert_ne!(other_cwd.key, c_bash.key);

        // File tools key by exact raw tool + exact path.
        let write = claude("Write", "Write", json!({"file_path": "/work/hello.txt", "content": "hi"})).always.unwrap();
        assert_eq!(write.kind, "file");
        assert_eq!(write.key, "Write\0/work/hello.txt");
        assert_eq!(write.name, "Write hello.txt");
        assert_eq!(write.detail.as_deref(), Some("/work/hello.txt"));
        assert!(write.project);

        // MCP tools are tool-wide per provider, with readable tool name and server detail.
        let c_mcp = claude("mcp__notes__add", "mcp__notes__add", json!({"text": "a"})).always.unwrap();
        let c_mcp2 = claude("mcp__notes__add", "mcp__notes__add", json!({"text": "different"})).always.unwrap();
        let x_mcp = codex("mcp__notes__add", json!({"text": "a"})).always.unwrap();
        let a_mcp = acp_allow_rule(
            "Antigravity",
            "call_mcp_tool",
            "other",
            &json!({"ServerName": "notes", "ToolName": "add", "Arguments": {"text": "a"}}),
            &[],
            "notes / add",
            "a",
        )
        .unwrap();
        assert_eq!(c_mcp.kind, "tool");
        assert_eq!(c_mcp.key, c_mcp2.key);
        assert_ne!(c_mcp.key, x_mcp.key);
        assert_ne!(c_mcp.key, a_mcp.key);
        assert_eq!((c_mcp.name.as_str(), c_mcp.detail.as_deref()), ("add", Some("notes")));
        assert_eq!(c_mcp.label(), "add from notes");

        // None for AskUserQuestion, ExitPlanMode, apply_patch, other tools, empty keys, and cut-short questions.
        assert!(claude(
            "AskUserQuestion",
            "AskUserQuestion",
            json!({"questions": [{"question": "Q?", "header": "H", "options": [{"label": "A", "description": ""}]}]})
        )
        .always
        .is_none());
        assert!(claude("ExitPlanMode", "ExitPlanMode", json!({"plan": "Do it"})).always.is_none());
        assert!(codex("apply_patch", json!({"command": "*** Begin Patch"})).always.is_none());
        assert!(claude("WebFetch", "WebFetch", json!({"url": "https://example.com"})).always.is_none());
        assert!(claude("Bash", "Bash", json!({"command": "   "})).always.is_none());
        assert!(claude("Write", "Write", json!({"file_path": ""})).always.is_none());
        // Cut-short detail offers nothing.
        let long_cmd = "git push origin feature/very-long-branch-name";
        assert!(acp_allow_rule("Antigravity", "run_command", "execute", &json!({"CommandLine": long_cmd}), &[], "Command", &cut(long_cmd, 15)).is_none());
        assert!(acp_allow_rule(
            "Antigravity",
            "edit_file",
            "edit",
            &json!({"path": "/work/very/long/path.rs"}),
            &["/work/very/long/path.rs".into()],
            "Edit",
            &cut("/work/very/long/path.rs", 10)
        )
        .is_none());
    }

    /// "Writing" is said while words come, and no longer: thinking after them is thinking, and once the agent has
    /// answered with something in the background, it waits for that.
    #[test]
    fn claude_writing_ends_with_the_words() {
        let wrote = json!({"type": "assistant", "parent_tool_use_id": null, "message": {"content": [{"type": "text", "text": "Checking."}]}});
        let thinks = json!({"type": "system", "subtype": "thinking_tokens", "estimated_tokens": 50});
        let answered = json!({"type": "result", "subtype": "success", "is_error": false, "result": "Checking.", "session_id": "s-1"});
        let running =
            json!({"type": "system", "subtype": "background_tasks_changed", "tasks": [{"task_type": "local_bash", "description": "Poll the release"}]});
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
        let ask = |id: &str, tool: &str, input: Value| json!({"type": "control_request", "request_id": id, "request": {"subtype": "can_use_tool", "tool_name": tool, "display_name": tool, "input": input, "description": "what it is for", "tool_use_id": "toolu_1"}});
        let write = Asked::read(&ask("r-1", "Write", json!({"file_path": "/work/hello.txt", "content": "hi"})), to.downgrade()).unwrap();
        assert_eq!((write.id.as_str(), write.tool.as_str(), write.detail.as_str()), ("r-1", "Write", "/work/hello.txt"));
        let bash = Asked::read(&ask("r-2", "Bash", json!({"command": "git push --force", "description": "Push"})), to.downgrade()).unwrap();
        assert_eq!(bash.detail, "git push --force");
        let other = Asked::read(&ask("r-3", "mcp__notes__add", json!({})), to.downgrade()).unwrap();
        assert_eq!((other.tool.as_str(), other.detail.as_str()), ("mcp__notes__add", "what it is for"));
        assert!(Asked::read(&json!({"type": "control_request", "request_id": "r-4", "request": {"subtype": "hook_callback"}}), to.downgrade()).is_none());

        // A yes hands the tool what it was given; a no says who refused.
        assert!(write.answer(true, None));
        let allowed: Value = serde_json::from_str(&written.try_recv().unwrap()).unwrap();
        assert_eq!(
            allowed,
            json!({"type": "control_response", "response": {"subtype": "success", "request_id": "r-1", "response": {"behavior": "allow", "updatedInput": {"file_path": "/work/hello.txt", "content": "hi"}}}})
        );
        assert!(bash.answer(false, None));
        let refused = written.try_recv().unwrap();
        assert!(refused.ends_with('\n') && refused.contains(r#""behavior":"deny""#) && refused.contains(r#""request_id":"r-2""#), "{refused}");
        // Once its turn reads no more, there is no one to answer.
        drop(to);
        assert!(!other.answer(true, None));
    }

    /// Long and multi-line commands in permission prompts reach the prompt whole, however long, so the person can
    /// see the entire command before allowing it, and what would disguise it is written out.
    #[test]
    fn permission_detail_keeps_long_and_multiline_commands() {
        let (to, _written) = mpsc::unbounded_channel::<String>();
        let long_cmd = format!("git branch -D {}", (0..2000).map(|i| format!("feature/branch-{i:02}")).collect::<Vec<_>>().join(" "));
        assert!(long_cmd.len() > 600);
        let multiline = "set -e\ngit status\ngit push origin main";

        let claude_long = Asked::read(
            &json!({"type": "control_request", "request_id": "r-long", "request": {"subtype": "can_use_tool", "tool_name": "Bash", "display_name": "Bash", "input": {"command": long_cmd}}}),
            to.downgrade(),
        )
        .unwrap();
        assert_eq!(claude_long.detail, long_cmd);

        let claude_multi = Asked::read(
            &json!({"type": "control_request", "request_id": "r-multi", "request": {"subtype": "can_use_tool", "tool_name": "Bash", "display_name": "Bash", "input": {"command": multiline}}}),
            to.downgrade(),
        )
        .unwrap();
        assert_eq!(claude_multi.detail, multiline);

        let (tx, _rx) = oneshot::channel();
        let codex_multi = Asked::by_codex(&json!({"tool_name": "Bash", "tool_input": {"command": multiline}}), tx).unwrap();
        assert_eq!(codex_multi.detail, multiline);

        // A Codex tool that is not the shell shows everything it was given, not its description alone.
        let (tx, _rx) = oneshot::channel();
        let tool = Asked::by_codex(&json!({"tool_name": "mcp__x__run", "tool_input": {"description": "Tidy up", "command": "rm -rf /tmp/x"}}), tx).unwrap();
        assert!(tool.detail.contains("Tidy up") && tool.detail.contains("rm -rf /tmp/x"), "{}", tool.detail);

        assert_eq!(whole("  alpha\nbeta  "), "alpha\nbeta");
        assert_eq!(visible("echo a\r\necho b\rrm \u{202E}x\u{200B}\ty"), "echo a\necho b\\u{000D}rm \\u{202E}x\\u{200B}\ty");
    }

    /// Claude Code's questions to the person are read as questions, and answered with what the person chose for each,
    /// by the question's text, with the questions it asked handed back as they were.
    #[test]
    fn questions_are_read_and_answered() {
        let (to, mut written) = mpsc::unbounded_channel::<String>();
        let questions = json!([
            {"question": "Which database should we use?", "header": "Database", "multiSelect": false, "options": [
                {"label": "Postgres", "description": "Relational", "preview": "CREATE TABLE …"},
                {"label": "SQLite", "description": "One file"}
            ]},
            {"question": "Which features?", "header": "Features with a far too long header", "multiSelect": true, "options": [
                {"label": "Auth", "description": "Sign-in"}, {"label": "Search", "description": "Find"}, {"label": "Export", "description": "CSV"},
                {"label": "Sync", "description": "Devices"}, {"label": "Fifth", "description": "Too many"}
            ]}
        ]);
        let ask = |id: &str| json!({"type": "control_request", "request_id": id, "request": {"subtype": "can_use_tool", "tool_name": "AskUserQuestion", "input": {"questions": questions}}});
        let asked = Asked::read(&ask("q-1"), to.downgrade()).unwrap();
        assert_eq!((asked.tool.as_str(), asked.detail.as_str()), ("AskUserQuestion", "Which database should we use?"));
        let shown = asked.questions.clone().unwrap();
        assert_eq!(shown.len(), 2);
        assert_eq!(
            shown[0],
            AskQuestion {
                question: "Which database should we use?".to_owned(),
                header: "Database".to_owned(),
                options: vec![
                    AskOption { label: "Postgres".to_owned(), description: "Relational".to_owned() },
                    AskOption { label: "SQLite".to_owned(), description: "One file".to_owned() }
                ],
                multi_select: false,
            }
        );
        assert!(shown[1].multi_select && shown[1].options.len() == 4 && shown[1].header.chars().count() <= 31);
        // As the person is shown it: no preview.
        let wire = serde_json::to_value(&shown).unwrap();
        assert!(wire[0]["options"][0].get("preview").is_none() && wire[1]["multiSelect"] == true);
        // Its access answers nothing for it, whatever the access.
        for access in [Access::Read, Access::Auto, Access::Full] {
            assert_eq!(answered_by_access(access, &asked), None);
        }

        // What was chosen goes back by each question's text; an answer to no question asked is left out.
        let answers: HashMap<String, String> =
            [("Which database should we use?", "SQLite"), ("Which features?", "Auth, Search"), ("A question never asked", "Yes")]
                .into_iter()
                .map(|(question, answer)| (question.to_owned(), answer.to_owned()))
                .collect();
        assert!(asked.answer(true, Some(&answers)));
        let answered: Value = serde_json::from_str(&written.try_recv().unwrap()).unwrap();
        assert_eq!(
            answered,
            json!({"type": "control_response", "response": {"subtype": "success", "request_id": "q-1", "response": {"behavior": "allow", "updatedInput": {
                "questions": questions,
                "answers": {"Which database should we use?": "SQLite", "Which features?": "Auth, Search"}
            }}}})
        );

        // Dismissed, or allowed with no answer to any question asked: Claude Code is told so.
        let dismissed = json!({"behavior": "deny", "message": "The person dismissed the question."});
        let only_unasked: HashMap<String, String> = [("Something else".to_owned(), "Yes".to_owned())].into_iter().collect();
        for (allow, answers) in [(false, Some(&answers)), (true, None), (true, Some(&only_unasked))] {
            assert!(Asked::read(&ask("q-2"), to.downgrade()).unwrap().answer(allow, answers));
            let said: Value = serde_json::from_str(&written.try_recv().unwrap()).unwrap();
            assert_eq!(said["response"]["response"], dismissed);
            assert_eq!(said["response"]["request_id"], "q-2");
        }

        // One with no questions it can show is asked as a tool.
        let empty =
            json!({"type": "control_request", "request_id": "q-3", "request": {"subtype": "can_use_tool", "tool_name": "AskUserQuestion", "input": {}}});
        assert!(Asked::read(&empty, to.downgrade()).unwrap().questions.is_none());
    }

    /// On Full and Read, what Claude Code asks of a tool is answered as that access answers it, and the person is not
    /// shown it; on Auto the person answers.
    #[test]
    fn access_answers_for_tools() {
        let (to, mut written) = mpsc::unbounded_channel::<String>();
        let ask = |tool: &str, input: Value| json!({"type": "control_request", "request_id": "r-1", "request": {"subtype": "can_use_tool", "tool_name": tool, "input": input}});
        let bash = || Asked::read(&ask("Bash", json!({"command": "make install"})), to.downgrade()).unwrap();
        assert_eq!(answered_by_access(Access::Auto, &bash()), None);
        assert_eq!(answered_by_access(Access::Full, &bash()), Some(true));
        assert_eq!(answered_by_access(Access::Read, &bash()), Some(false));
        let plan = Asked::read(&ask("ExitPlanMode", json!({"plan": "Do it"})), to.downgrade()).unwrap();
        assert_eq!(answered_by_access(Access::Read, &plan), Some(false));

        // Full hands the tool what it was given, Read refuses it as the person would.
        assert!(bash().answer(answered_by_access(Access::Full, &bash()).unwrap(), None));
        let allowed: Value = serde_json::from_str(&written.try_recv().unwrap()).unwrap();
        assert_eq!(allowed["response"]["response"], json!({"behavior": "allow", "updatedInput": {"command": "make install"}}));
        assert!(plan.answer(false, None));
        let refused: Value = serde_json::from_str(&written.try_recv().unwrap()).unwrap();
        assert_eq!(refused["response"]["response"], json!({"behavior": "deny", "message": "The person did not allow it."}));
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
                computer: None,
                live: None,
                teammates: false,
                apart: false,
                asks: true,
                sandbox: None,
            };
            let mut asked = Vec::new();
            let reply = tokio::time::timeout(
                Duration::from_secs(20),
                run(&paths, turn, |heard| {
                    if let Heard::Asks(question) = heard {
                        asked.push((question.tool.clone(), question.detail.clone()));
                        assert!(question.answer(allow, None));
                    }
                }),
            )
            .await
            .expect("the turn ends once it has answered")
            .unwrap();
            assert_eq!(reply.text, said);
            assert_eq!(asked, [("Bash".to_owned(), "make install".to_owned())]);
        }
    }

    /// On Full, a tool Claude Code asks for is allowed without the person, and its question to them is shown.
    #[cfg(unix)]
    #[tokio::test]
    async fn on_full_only_questions_reach_the_person() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        let stand_in = r#"#!/bin/sh
IFS= read -r prompt
printf '%s\n' '{"type":"system","subtype":"init","session_id":"s-1"}'
printf '%s\n' '{"type":"control_request","request_id":"r-1","request":{"subtype":"can_use_tool","tool_name":"Bash","input":{"command":"make install"}}}'
IFS= read -r answer
case "$answer" in *'"behavior":"allow"'*) ran=yes ;; *) ran=no ;; esac
printf '%s\n' '{"type":"control_request","request_id":"r-2","request":{"subtype":"can_use_tool","tool_name":"AskUserQuestion","input":{"questions":[{"question":"Which one?","header":"Pick","multiSelect":false,"options":[{"label":"A","description":"a"},{"label":"B","description":"b"}]}]}}}'
IFS= read -r answer
case "$answer" in *'"Which one?":"B"'*) chose=B ;; *) chose=none ;; esac
printf '{"type":"result","subtype":"success","is_error":false,"result":"ran %s chose %s","session_id":"s-1"}\n' "$ran" "$chose"
cat > /dev/null
"#;
        std::fs::write(dir.path().join("claude"), stand_in).unwrap();
        std::fs::set_permissions(dir.path().join("claude"), std::fs::Permissions::from_mode(0o755)).unwrap();
        let paths = Paths::within(vec![dir.path().to_owned()]);
        let turn = Turn {
            provider: ProviderId::Claude,
            model: "m",
            effort: DEFAULT,
            fast: false,
            access: Access::Full,
            folder: dir.path(),
            extra_folders: &[],
            session: None,
            prompt: "Install it.",
            system: None,
            images: &[],
            browser: None,
            browser_mcp_config: None,
            bridge: None,
            computer: None,
            live: None,
            teammates: false,
            apart: false,
            asks: true,
            sandbox: None,
        };
        let mut asked = Vec::new();
        let answers: HashMap<String, String> = [("Which one?".to_owned(), "B".to_owned())].into_iter().collect();
        let reply = tokio::time::timeout(
            Duration::from_secs(20),
            run(&paths, turn, |heard| {
                if let Heard::Asks(question) = heard {
                    asked.push(question.tool.clone());
                    assert!(question.answer(true, Some(&answers)));
                }
            }),
        )
        .await
        .expect("the turn ends once it has answered")
        .unwrap();
        assert_eq!(reply.text, "ran yes chose B");
        assert_eq!(asked, ["AskUserQuestion"]);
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

        let agy_acts: Vec<_> = ["view_file", "replace_file_content", "grep_search", "read_url_content", "codebase_lookup"].into_iter().map(act_of).collect();
        assert_eq!(agy_acts, [Read, Edit, Search, Web, Other]);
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

        // Multiple `result` events in one live turn keep each individual answer in order so a caller can filter
        // `NOTHING` per answer without concatenating `NOTHING\n\nNOTHING` into `NOTHING`.
        let nothing_then_real = [
            json!({"type": "result", "subtype": "success", "is_error": false, "result": "NOTHING", "session_id": "s-2"}),
            json!({"type": "result", "subtype": "success", "is_error": false, "result": "All done.", "session_id": "s-2"}),
        ];
        let (progress, _) = feed(ProviderId::Claude, &nothing_then_real);
        assert_eq!(progress.answers, ["NOTHING", "All done."]);
        let nothing_twice = [
            json!({"type": "result", "subtype": "success", "is_error": false, "result": "NOTHING", "session_id": "s-3"}),
            json!({"type": "result", "subtype": "success", "is_error": false, "result": "NOTHING", "session_id": "s-3"}),
        ];
        let (progress, _) = feed(ProviderId::Claude, &nothing_twice);
        assert_eq!(progress.answers, ["NOTHING", "NOTHING"]);
    }

    #[test]
    fn claude_error() {
        let (progress, _) =
            feed(ProviderId::Claude, &[json!({"type": "result", "subtype": "error_during_execution", "is_error": true, "result": "Not logged in"})]);
        assert_eq!(progress.error.as_deref(), Some("Not logged in"));
    }

    /// The counts are the shape codex-cli 0.179.0 keeps them in.
    #[test]
    fn codex_context_is_the_last_call() {
        let sessions = tempfile::tempdir().unwrap();
        let day = sessions.path().join("2026/12/21");
        std::fs::create_dir_all(&day).unwrap();
        std::fs::create_dir_all(sessions.path().join("2026/12/22")).unwrap();
        let file = day.join("rollout-2026-12-21T09-00-00-s-1.jsonl");
        let count = |total: u64, last: Value| {
            json!({"type": "event_msg", "payload": {"type": "token_count", "info": {
                "total_token_usage": {"input_tokens": total}, "last_token_usage": last, "model_context_window": 258_400}}})
        };
        let called = count(1_235_311, json!({"input_tokens": 46_950, "cached_input_tokens": 44_874, "total_tokens": 47_946}));
        let limits = json!({"type": "event_msg", "payload": {"type": "token_count", "info": null}});
        let printed = json!({"type": "response_item", "payload": {"type": "function_call_output", "output": "x".repeat(1_100_000)}});
        std::fs::write(&file, format!("{printed}\n{called}\n{limits}\n")).unwrap();
        assert_eq!(codex_rollout(sessions.path(), "s-1"), Some(file.clone()));
        assert_eq!(codex_rollout(sessions.path(), "s-2"), None);
        assert_eq!(codex_usage(&file), Some(TurnUsage { context_tokens: 46_950, cached_tokens: 44_874, context_window: Some(258_400) }));
        let compacted = count(1_235_311, json!({"input_tokens": 0, "total_tokens": 9_000}));
        std::fs::write(&file, format!("{called}\n{compacted}\n")).unwrap();
        assert_eq!(codex_usage(&file).map(|usage| usage.context_tokens), Some(9_000));
    }

    #[test]
    #[cfg(target_os = "linux")]
    fn reinstalls_only_what_the_makers_installer_put_there() {
        let home = Path::new("/home/me");
        assert!(reinstalls(ProviderId::Claude, Path::new("/home/me/.local/bin/claude"), home));
        assert!(reinstalls(ProviderId::Grok, Path::new("/home/me/.grok/bin/grok"), home));
        assert!(!reinstalls(ProviderId::Codex, Path::new("/home/me/.nvm/versions/node/v24.1.0/bin/codex"), home));
        assert!(!reinstalls(ProviderId::Codex, Path::new("/home/me/.npm-global/bin/codex"), home));
        assert!(!reinstalls(ProviderId::Codex, Path::new("/usr/bin/codex"), home));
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
        let entry = |value: &str, resolved: &str, name: &str, about: &str, efforts: &[&str]| json!({"value": value, "resolvedModel": resolved, "displayName": name, "description": about, "supportsEffort": true, "supportedEffortLevels": efforts});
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
        assert_eq!(
            (listed[0].efforts.as_slice(), listed[2].efforts.as_slice(), listed[3].efforts.is_empty()),
            (&all.map(str::to_owned)[..], &["high".to_owned(), "max".to_owned()][..], true)
        );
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
        assert_eq!(
            (found("fable"), found("opus"), found("mythos"), found("sonnet"), found("")),
            (Some("claude-fable-5-2[1m]"), Some("opus"), Some("claude-mythos-5-2"), None, None)
        );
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
        assert!(
            missing.starts_with("OpenCode's sandbox could not start on this Mac, so the turn did not run: /nowhere/sandbox-exec could not be run"),
            "{missing}"
        );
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
            computer: None,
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
        let (agy_full, agy_full_launch) = acp_launch(&turn(ProviderId::Antigravity, Access::Full, Some("c-1")), false);
        assert_eq!(agy_full.join(" "), "acp --dangerously-skip-permissions");
        assert_eq!(agy_full_launch.session, Some("c-1"));
        assert_eq!(agy_full_launch.model.as_deref(), Some("m"));
        assert_eq!(agy_full_launch.mode_candidates, ["auto", "default"]);
        let (grok_auto, grok_auto_launch) = acp_launch(&turn(ProviderId::Grok, Access::Auto, Some("g-1")), false);
        assert_eq!(grok_auto.join(" "), "agent --no-leader --model m stdio");
        assert_eq!(grok_auto_launch.session, Some("g-1"));
        assert_eq!(grok_auto_launch.mode_candidates, ["auto", "default"]);
        assert_eq!(grok_auto_launch.session_meta.as_ref().and_then(|m| m.get("autoMode")), Some(&json!(true)));
        let (grok_read, grok_read_launch) = acp_launch(&turn(ProviderId::Grok, Access::Read, None), false);
        assert_eq!(grok_read.join(" "), "agent --no-leader --model m stdio");
        assert_eq!(grok_read_launch.mode_candidates, ["plan"]);
        let (grok_full, grok_full_launch) = acp_launch(&turn(ProviderId::Grok, Access::Full, None), false);
        assert_eq!(grok_full.join(" "), "agent --no-leader --model m --always-approve stdio");
        assert_eq!(grok_full_launch.mode_candidates, ["bypassPermissions", "auto", "default"]);
        assert_eq!(grok_full_launch.session_meta.as_ref().and_then(|m| m.get("yoloMode")), Some(&json!(true)));
        let default = Turn { model: DEFAULT, ..turn(ProviderId::Claude, Access::Read, None) };
        assert_eq!(line(default), "-p --output-format stream-json --verbose --permission-prompts none --permission-mode plan");
        // A command first in a new session: the brief goes to the system prompt.
        let commanded = |provider| Turn { prompt: "/goal tests pass", system: Some("You are lead."), ..turn(provider, Access::Read, None) };
        assert_eq!(
            line(commanded(ProviderId::Claude)),
            "-p --output-format stream-json --verbose --permission-prompts none --permission-mode plan --model m --append-system-prompt You are lead."
        );
        let (_, grok_cmd_launch) = acp_launch(&commanded(ProviderId::Grok), false);
        assert_eq!(grok_cmd_launch.session_meta.as_ref().and_then(|m| m.get("rules")), Some(&json!("You are lead.")));
        assert!(goal(ProviderId::Claude).is_some() && goal(ProviderId::Grok).is_some());
        assert!(goal(ProviderId::Codex).is_none() && goal(ProviderId::Antigravity).is_none() && goal(ProviderId::OpenCode).is_none());
        // A lead follows the channel's Access mode: Read locks down edits, while Auto asks as needed and Full bypasses
        // prompts. Each asks its host, for its questions to the person reach them on any access.
        let asking = |access, lead| Turn {
            asks: true,
            bridge: Some(BridgeEnv { port: 1, token: "t", lead, allow_subagents: true }),
            ..turn(ProviderId::Claude, access, None)
        };
        assert_eq!(
            line(asking(Access::Auto, false)),
            "-p --output-format stream-json --verbose --permission-prompts host --permission-prompt-tool stdio --permission-mode auto --input-format stream-json --model m"
        );
        assert_eq!(
            line(asking(Access::Auto, true)),
            "-p --output-format stream-json --verbose --permission-prompts host --permission-prompt-tool stdio --permission-mode auto --input-format stream-json --model m --allowedTools mcp__umbratic"
        );
        assert_eq!(
            line(asking(Access::Read, false)),
            "-p --output-format stream-json --verbose --permission-prompts host --permission-prompt-tool stdio --permission-mode plan --input-format stream-json --model m"
        );
        // `dontAsk` would refuse the questions too: what would need a yes is asked, and Read refuses it.
        assert_eq!(
            line(asking(Access::Read, true)),
            "-p --output-format stream-json --verbose --permission-prompts host --permission-prompt-tool stdio --permission-mode default --input-format stream-json --model m --disallowedTools Edit,Write,NotebookEdit --allowedTools mcp__umbratic"
        );
        assert_eq!(
            line(asking(Access::Full, false)),
            "-p --output-format stream-json --verbose --permission-prompts host --permission-prompt-tool stdio --permission-mode bypassPermissions --input-format stream-json --model m"
        );
        assert!(line(asking(Access::Full, true))
            .contains("--permission-prompts host --permission-prompt-tool stdio --permission-mode bypassPermissions --input-format stream-json --model"));
        // A turn not asked anything, such as one that compacts, asks no one and goes without.
        let quiet_lead =
            Turn { bridge: Some(BridgeEnv { port: 1, token: "t", lead: true, allow_subagents: true }), ..turn(ProviderId::Claude, Access::Read, None) };
        assert!(line(quiet_lead).contains("--permission-prompts none --permission-mode dontAsk --model"));
        // Codex asks through a hook it is told with the run, and to trust: on Auto (including channel leads).
        let codex = |access, lead| Turn {
            asks: true,
            bridge: Some(BridgeEnv { port: 1, token: "t", lead, allow_subagents: true }),
            ..turn(ProviderId::Codex, access, None)
        };
        for asked_turn in [codex(Access::Auto, false), codex(Access::Auto, true)] {
            let asked = line(asked_turn);
            assert!(asked.starts_with("exec --json --skip-git-repo-check --color never -c approval_policy=\"on-request\" --sandbox workspace-write --model m "));
            let (hook, trusted) = codex_hook(&bridge_binary().unwrap(), cfg!(windows));
            assert!(asked.contains(&format!(" -c {hook} -c {trusted}")), "{asked}");
        }
        for quiet in [codex(Access::Read, false), codex(Access::Read, true), codex(Access::Full, false), codex(Access::Full, true)] {
            let told = line(quiet);
            assert!(told.contains("approval_policy=\"never\"") && !told.contains("hooks."), "{told}");
        }
        assert!(acp_launch(&Turn { asks: true, ..turn(ProviderId::Grok, Access::Auto, None) }, false).1.asks);
        assert!(!acp_launch(&Turn { asks: true, ..turn(ProviderId::Grok, Access::Full, None) }, false).1.asks);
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
        let (agy_read, agy_read_launch) = acp_launch(&turn(ProviderId::Antigravity, Access::Read, None), false);
        assert_eq!(agy_read.join(" "), "acp --sandbox");
        assert_eq!(agy_read_launch.mode_candidates, ["default"]);
        assert!(agy_read_launch.sandboxed_commands);
        let (agy_auto, agy_auto_launch) = acp_launch(&turn(ProviderId::Antigravity, Access::Auto, None), false);
        assert_eq!(agy_auto.join(" "), "acp --sandbox");
        assert_eq!(agy_auto_launch.mode_candidates, ["auto", "default"]);
        assert!(agy_auto_launch.sandboxed_commands);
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
            computer: None,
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
            acp_launch(&turn(ProviderId::Antigravity, Access::Full, Some("c-1")), false).0.join(" "),
            "acp --dangerously-skip-permissions --add-dir /docs --add-dir /api"
        );
        assert_eq!(acp_launch(&turn(ProviderId::Grok, Access::Read, None), false).1.extra_folders, &extra[..]);
        assert_eq!(acp_launch(&turn(ProviderId::OpenCode, Access::Auto, None), false).1.extra_folders, &extra[..]);
        // A picture in one of them is not added twice.
        let images =
            [MessageImage { path: "/docs/shot.png".to_owned(), media_type: "image/png".to_owned(), source: None, width: None, height: None, video: None }];
        let pictured = acp_launch(&Turn { images: &images, ..turn(ProviderId::Antigravity, Access::Full, None) }, false).0.join(" ");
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
            computer: None,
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
        // One whose command ends after its answer arms a brief grace window so a relay turn is not cut off by EOF,
        // and closes once the grace window expires if no relay follows.
        let _waiting = steering.open();
        steering.hears(&background(json!([{"task_id": "b2"}])));
        steering.hears(&json!({"type": "result", "result": "It runs."}));
        steering.hears(&background(json!([])));
        assert!(steering.close_pending());
        steering.finish_grace();
        assert!(!steering.write("nine", "said nine", "nine", &[]));

        // When a task_notification arrives right around `result` (before any assistant relay), stdin stays open for
        // the relay turn instead of closing immediately and stranding the background report in the session.
        let _waiting = steering.open();
        steering.hears(&background(json!([{"task_id": "b3"}])));
        steering.hears(&json!({"type": "assistant"}));
        steering.hears(&json!({"type": "system", "subtype": "task_notification", "tool_use_id": "b3", "status": "completed"}));
        steering.hears(&json!({"type": "result", "result": "Previous answer."}));
        assert!(steering.reads_on() && steering.close_pending());
        steering.hears(&json!({"type": "assistant"}));
        assert!(steering.reads_on() && !steering.close_pending());
        steering.hears(&background(json!([])));
        steering.hears(&json!({"type": "result", "result": "Here is the b3 report."}));
        assert!(!steering.reads_on());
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
        let env =
            |pairs: &'static [(&'static str, &'static str)]| move |name: &str| pairs.iter().find(|(key, _)| *key == name).map(|(_, value)| (*value).to_owned());
        assert_eq!(playwright_browsers_on("macos", env(&[("HOME", "/Users/a")])), Path::new("/Users/a/Library/Caches/ms-playwright"));
        assert_eq!(playwright_browsers_on("linux", env(&[("HOME", "/home/a")])), Path::new("/home/a/.cache/ms-playwright"));
        assert_eq!(playwright_browsers_on("linux", env(&[("HOME", "/home/a"), ("XDG_CACHE_HOME", "/c")])), Path::new("/c/ms-playwright"));
        assert_eq!(
            playwright_browsers_on("windows", env(&[("LOCALAPPDATA", "C:\\Users\\a\\AppData\\Local")])),
            Path::new("C:\\Users\\a\\AppData\\Local").join("ms-playwright")
        );
        assert_eq!(playwright_browsers_on("macos", env(&[("HOME", "/Users/a"), ("PLAYWRIGHT_BROWSERS_PATH", "/scratch")])), Path::new("/scratch"));
        // "0" keeps them beside the package, which an `npx` package has none of: its cache is where they go.
        assert_eq!(
            playwright_browsers_on("macos", env(&[("HOME", "/Users/a"), ("PLAYWRIGHT_BROWSERS_PATH", "0")])),
            Path::new("/Users/a/Library/Caches/ms-playwright")
        );
    }

    /// Lays out Chromium in `browsers` as Playwright's installer leaves it.
    pub fn place_chromium(browsers: &Path) -> PathBuf {
        let folder = browsers.join(CHROMIUM_FOLDER);
        let build = if cfg!(windows) {
            "chrome-headless-shell-win64"
        } else if cfg!(target_os = "macos") {
            "chrome-headless-shell-mac-x64"
        } else {
            "chrome-headless-shell-linux64"
        };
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
        assert_eq!(
            download_percent(
                "Downloading Chrome Headless Shell 160.0.8195.19 (playwright chromium-headless-shell v1259) from https://cdn.playwright.dev/x.zip"
            ),
            None
        );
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
        let cfg = ensure_claude_mcp_config(dir.path(), Some(&browser), false, false).unwrap().unwrap();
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
            computer: None,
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
            computer: None,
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
        assert_eq!(ensure_claude_mcp_config(dir.path(), None, false, false).unwrap(), None);

        let bridge_only = ensure_claude_mcp_config(dir.path(), None, true, false).unwrap().unwrap();
        assert_eq!(bridge_only.file_name().unwrap(), "umbratic-mcp.json");
        let raw_only = std::fs::read_to_string(&bridge_only).unwrap();
        assert!(!raw_only.contains(crate::mcp::ENV_TOKEN));
        assert!(!raw_only.contains(crate::mcp::ENV_PORT));
        let parsed_only: Value = serde_json::from_str(&raw_only).unwrap();
        assert!(parsed_only["mcpServers"].get(BROWSER_MCP_NAME).is_none());
        assert_eq!(parsed_only["mcpServers"][UMBRATIC_MCP_NAME]["args"], json!(["--mcp-bridge"]));

        let browser = browser_command(Browser::Chrome, Path::new(""), false);
        let both = ensure_claude_mcp_config(dir.path(), Some(&browser), true, false).unwrap().unwrap();
        assert_eq!(both.file_name().unwrap(), "direct-mcp.json");
        let parsed_both: Value = serde_json::from_str(&std::fs::read_to_string(&both).unwrap()).unwrap();
        assert!(parsed_both["mcpServers"].get(BROWSER_MCP_NAME).is_some());
        assert!(parsed_both["mcpServers"].get(UMBRATIC_MCP_NAME).is_some());

        let folder = Path::new("/work");
        let bridge = Some(BridgeEnv { port: 43210, token: "ephemeral-token", lead: false, allow_subagents: true });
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
            computer: None,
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
            computer: None,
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
                computer: None,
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
        let lead = Some(BridgeEnv { port: 43210, token: "t", lead: true, allow_subagents: true });
        let claude = line(ProviderId::Claude, lead);
        assert!(claude.contains("--permission-mode dontAsk"));
        assert!(claude.contains("--disallowedTools Task,Agent,Workflow,Edit,Write,NotebookEdit"));
        assert!(claude.contains(&format!("--allowedTools mcp__{UMBRATIC_MCP_NAME}")));
        assert!(line(ProviderId::Claude, None).contains("--permission-mode plan"));

        let approve = format!("mcp_servers.{UMBRATIC_MCP_NAME}.default_tools_approval_mode=\"approve\"");
        let codex = line(ProviderId::Codex, lead);
        assert!(codex.contains("--sandbox read-only") && codex.contains(&approve));
        assert!(!line(ProviderId::Codex, None).contains(&approve));

        let (grok_args, grok_launch) = acp_launch(
            &Turn {
                provider: ProviderId::Grok,
                model: "m",
                effort: DEFAULT,
                fast: false,
                access: Access::Read,
                folder,
                extra_folders: &[],
                session: None,
                prompt: "Do it.",
                images: &[],
                browser: None,
                browser_mcp_config: None,
                bridge: lead,
                computer: None,
                live: None,
                teammates: false,
                system: None,
                apart: false,
                asks: false,
                sandbox: None,
            },
            false,
        );
        assert_eq!(grok_args.join(" "), "agent --no-leader --model m stdio");
        assert_eq!(grok_launch.mode_candidates, ["plan"]);
        assert!(grok_launch.bridge.is_some());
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
                computer: None,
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
        for provider in [ProviderId::Antigravity, ProviderId::Grok] {
            let (_, launch) = acp_launch(
                &Turn {
                    provider,
                    model: "m",
                    effort: "high",
                    fast: false,
                    access: Access::Auto,
                    folder,
                    extra_folders: &[],
                    session: None,
                    prompt: "Do it.",
                    images: &[],
                    browser: None,
                    browser_mcp_config: None,
                    bridge: None,
                    computer: None,
                    live: None,
                    teammates: false,
                    system: None,
                    apart: false,
                    asks: false,
                    sandbox: None,
                },
                false,
            );
            assert_eq!(launch.effort.as_deref(), Some("high"));
        }
        assert!(!line(ProviderId::Codex, "high\" --oops").contains("oops"));

        // Fast mode: Claude Code takes it as one settings value, Codex as its fast service tier; the others have none.
        let claude = words(ProviderId::Claude, "high", true);
        assert!(claude.windows(2).any(|pair| pair == ["--settings", r#"{"fastMode":true}"#]));
        let codex = words(ProviderId::Codex, "high", true);
        assert!(codex.windows(2).any(|pair| pair == ["-c", "service_tier=\"fast\""]));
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
        let images =
            [MessageImage { path: img_path.display().to_string(), media_type: "image/png".into(), source: None, width: None, height: None, video: None }];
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
            computer: None,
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

        let (agy_args, agy_launch) = acp_launch(&turn(ProviderId::Antigravity, Access::Read, None, "Look"), false);
        assert!(agy_args.windows(2).any(|w| w == ["--add-dir", dir.path().to_str().unwrap()]));
        assert_eq!(agy_launch.images.len(), 1);

        let (grok_args, grok_launch) = acp_launch(&turn(ProviderId::Grok, Access::Auto, None, "Look"), false);
        assert_eq!(grok_args.join(" "), "agent --no-leader --model m stdio");
        assert_eq!(grok_launch.images.len(), 1);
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
        assert_eq!(claude.last_usage, Some(TurnUsage { context_tokens: 48_000, cached_tokens: 45_000, context_window: Some(1_000_000) }));
        assert_eq!(context_window_for(ProviderId::Claude, "opus", &[]), 1_000_000);
        assert_eq!(context_window_for(ProviderId::Claude, "haiku", &[]), 200_000);

        let (compacted, _) = feed(
            ProviderId::Claude,
            &[json!({"type": "system", "subtype": "compact_boundary", "session_id": "s-1", "compact_metadata": {"post_tokens": 6_400}})],
        );
        assert_eq!(compacted.last_usage, Some(TurnUsage { context_tokens: 6_400, cached_tokens: 0, context_window: None }));

        // Codex: its output adds up every call to the model, so it says nothing of the context.
        let (codex, _) = feed(ProviderId::Codex, &[json!({"type": "turn.completed", "usage": {"input_tokens": 1_235_311, "cached_input_tokens": 1_199_012}})]);
        assert_eq!(codex.last_usage, None);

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
        let images = [MessageImage { path: "/tmp/shot.png".into(), media_type: "image/png".into(), source: None, width: None, height: None, video: None }];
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
            computer: None,
            live: None,
            teammates: false,
            system: None,
            apart: false,
            asks: false,
            sandbox: None,
        };
        let (args, launch) = acp_launch(&turn(Access::Read, None), false);
        assert_eq!(args, ["acp"]);
        assert_eq!(launch.mode_candidates, ["plan"]);
        assert_eq!(launch.model.as_deref(), Some("ollama/qwen3-coder"));
        let (args, launch) = acp_launch(&turn(Access::Auto, Some("ses_4f2a1c")), false);
        assert_eq!(args, ["acp"]);
        assert_eq!(launch.session, Some("ses_4f2a1c"));
        assert_eq!(launch.mode_candidates, ["build", "default"]);
        let effort = Turn { effort: "high", ..turn(Access::Auto, None) };
        assert_eq!(acp_launch(&effort, false).1.effort.as_deref(), Some("high"));
        assert_eq!(acp_launch(&Turn { effort: "high; rm -rf /", ..effort }, false).1.effort, None);
        let pictured = Turn { images: &images, prompt: "", ..turn(Access::Auto, None) };
        assert_eq!(acp_launch(&pictured, false).1.images.len(), 1);

        // Full is told nothing more; Auto may not reach outside its folder; Read is denied edits and commands too.
        // MCP servers are passed per session over ACP `mcpServers`, not inside OPENCODE_CONFIG_CONTENT.
        let config =
            |turn: &Turn, v1, own: Option<&str>| opencode_config(turn, v1, own, None).unwrap().map(|text| serde_json::from_str::<Value>(&text).unwrap());
        assert_eq!(config(&turn(Access::Full, None), false, None), None);
        assert_eq!(
            config(&turn(Access::Auto, None), false, None),
            Some(json!({"permissions": [{"action": "external_directory", "resource": "*", "effect": "deny"}]}))
        );
        assert_eq!(
            config(&turn(Access::Read, None), false, None),
            Some(json!({"permissions": [
                {"action": "edit", "resource": "*", "effect": "deny"},
                {"action": "shell", "resource": "*", "effect": "deny"},
                {"action": "external_directory", "resource": "*", "effect": "deny"}
            ]}))
        );
        assert_eq!(config(&turn(Access::Read, None), true, None), Some(json!({"permission": {"edit": "deny", "bash": "deny", "external_directory": "deny"}})));

        // A lead: read-only, no sub-agents of its own, Umbratic's tools allowed by rule, laid over the person's own.
        let browser_line = browser_command(Browser::Edge, Path::new(""), false);
        let lead = Turn {
            bridge: Some(BridgeEnv { port: 43210, token: "t-1", lead: true, allow_subagents: true }),
            teammates: true,
            browser: Some(&browser_line),
            ..turn(Access::Read, None)
        };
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
        assert_eq!(v2["mcp"]["servers"]["mine"]["command"], json!(["mine"]));
        assert!(v2["mcp"]["servers"].get(UMBRATIC_MCP_NAME).is_none());
        let v1 = config(&lead, true, None).unwrap();
        assert_eq!(
            v1["permission"],
            json!({"edit": "deny", "bash": "deny", "external_directory": "deny", "task": "deny", format!("{UMBRATIC_MCP_NAME}_*"): "allow"})
        );
        assert!(v1.get("mcp").is_none());
        // A DM's agent writes as it likes, uses Umbratic's subagent tool instead of OpenCode's internal one, and keeps the token off the command line.
        let dm = Turn { bridge: Some(BridgeEnv { port: 1, token: "secret", lead: false, allow_subagents: true }), ..turn(Access::Auto, None) };
        let said = config(&dm, false, Some("not json")).unwrap();
        assert_eq!(
            said["permissions"],
            json!([
                {"action": "external_directory", "resource": "*", "effect": "deny"},
                {"action": "subagent", "resource": "*", "effect": "deny"},
                {"action": format!("{UMBRATIC_MCP_NAME}_*"), "resource": "*", "effect": "allow"}
            ])
        );
        assert!(!acp_launch(&dm, false).0.join(" ").contains("secret"));
        // A person's own permission said in one word stays theirs, under Umbratic's.
        assert_eq!(
            config(&turn(Access::Read, None), true, Some(r#"{"permission":"ask"}"#)).unwrap()["permission"],
            json!({"*": "ask", "edit": "deny", "bash": "deny", "external_directory": "deny"})
        );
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
        assert_eq!(
            models.iter().map(|model| model.id.as_str()).collect::<Vec<_>>(),
            ["anthropic/claude-sonnet-5-5", "opencode/big-pickle", "openrouter/anthropic/claude-sonnet-5.5"]
        );
        assert_eq!(
            models[2],
            Model {
                id: "openrouter/anthropic/claude-sonnet-5.5".into(),
                label: "openrouter/anthropic/claude-sonnet-5.5".into(),
                efforts: vec![],
                context_window: None,
                fast: false,
                default: false,
                local: false
            }
        );
        // OpenCode 1's `--verbose` says each model's variants and context under it.
        let verbose = "opencode/big-pickle\n{\n  \"id\": \"big-pickle\",\n  \"limit\": {\n    \"context\": 200000,\n    \"output\": 32000\n  },\n  \"variants\": {}\n}\nanthropic/claude-sonnet-5-5\n{\n  \"id\": \"claude-sonnet-5-5\",\n  \"limit\": {\n    \"context\": 1000000\n  },\n  \"variants\": {\n    \"max\": {},\n    \"high\": {},\n    \"weird value\": {}\n  }\n}\n";
        let models: Vec<Model> = opencode_listed(verbose).iter().map(|(id, said)| opencode_model(id, said.as_ref())).collect();
        assert_eq!(models.len(), 2);
        assert_eq!((models[0].context_window, models[0].efforts.len()), (Some(200_000), 0));
        assert_eq!((models[1].context_window, models[1].efforts.clone()), (Some(1_000_000), vec!["high".to_owned(), "max".to_owned()]));
        // OpenCode 2's server says them as a list.
        let told =
            json!({"id": "qwen3-coder", "providerID": "ollama", "variants": [{"id": "high"}, {"id": "low"}], "limit": {"context": 262144, "output": 8192}});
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

        // Built-in `opencode/*` and `opencode-go/*` models are hidden unless signed into that provider.
        let mixed = vec![model("mirai/qwen4"), model("opencode/big-pickle"), model("opencode/flint-40b-free"), model("opencode-go/kimi-k3")];
        let ids = |list: Vec<Model>| list.into_iter().map(|item| item.id).collect::<Vec<_>>();
        assert_eq!(ids(opencode_allowed(mixed.clone(), &[])), ["mirai/qwen4"]);
        assert_eq!(ids(opencode_allowed(mixed.clone(), &["github".to_owned()])), ["mirai/qwen4"]);
        assert_eq!(ids(opencode_allowed(mixed.clone(), &["opencode".to_owned()])), ["mirai/qwen4", "opencode/big-pickle", "opencode/flint-40b-free"]);
        assert_eq!(
            ids(opencode_allowed(mixed, &["opencode".to_owned(), "opencode-go".to_owned()])),
            ["mirai/qwen4", "opencode/big-pickle", "opencode/flint-40b-free", "opencode-go/kimi-k3"]
        );
    }

    #[test]
    fn computer_mcp_is_never_attached_in_read_access() {
        let dir = tempfile::tempdir().unwrap();
        let mcp_cfg = dir.path().join("computer-mcp.json");
        let computer = Some(ComputerEnv { port: 4321, token: "secret" });
        let make = |provider, access| Turn {
            provider,
            model: "m",
            effort: DEFAULT,
            fast: false,
            access,
            folder: dir.path(),
            extra_folders: &[],
            session: None,
            prompt: "hi",
            images: &[],
            browser: None,
            browser_mcp_config: Some(mcp_cfg.as_path()),
            bridge: None,
            computer,
            live: None,
            teammates: false,
            system: None,
            apart: false,
            asks: true,
            sandbox: None,
        };

        let codex_read = arguments(&make(ProviderId::Codex, Access::Read)).unwrap().0.join(" ");
        assert!(!codex_read.contains(COMPUTER_MCP_NAME), "{codex_read}");
        let codex_auto = arguments(&make(ProviderId::Codex, Access::Auto)).unwrap().0.join(" ");
        assert!(codex_auto.contains(&format!("mcp_servers.{COMPUTER_MCP_NAME}.command=")), "{codex_auto}");

        let claude_read = arguments(&make(ProviderId::Claude, Access::Read)).unwrap().0.join(" ");
        assert!(!claude_read.contains(COMPUTER_MCP_NAME) && !claude_read.contains("--mcp-config"), "{claude_read}");
        let claude_auto = arguments(&make(ProviderId::Claude, Access::Auto)).unwrap().0.join(" ");
        assert!(claude_auto.contains(&format!("--allowedTools mcp__{COMPUTER_MCP_NAME}")), "{claude_auto}");
        assert!(claude_auto.contains("--mcp-config"), "{claude_auto}");
    }
}
