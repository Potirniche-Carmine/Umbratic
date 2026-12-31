//! Process & PATH management, unified command runner, live steering, and turn / compaction execution.

use std::collections::{HashSet, VecDeque};
use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::atomic::Ordering;
use std::sync::{Mutex, RwLock};
use std::time::Duration;

use serde::Deserialize;
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::process::Command;
use tokio::sync::mpsc;

use super::acp;
use super::browser::{McpCommand, BROWSER_MCP_NAME};
use super::cli::{cli, clip_end, gist, goal, later, plain, reinstalls, strip_ansi, tells_limits, version_in, CompactKind, Transport};
use super::events::{codex_rollout, codex_sessions, codex_usage, null_default, read, remember_tasks, remembered_tasks, Did, Heard, Progress, TurnUsage};
use super::limits::{models, opencode_models_v1, opencode_v1_said, OPENCODE_V1};
use super::rules::{answered_by_access, asks_person, claude_asks_host, Asked};
use crate::model::{Access, MessageImage, Provider, ProviderId, DEFAULT};

pub(crate) const QUICK: Duration = Duration::from_secs(15);
/// How long an installer or an update may take.
const SLOW: Duration = Duration::from_secs(900);
const COMPACT_TIMEOUT: Duration = Duration::from_secs(120);
/// Minimum Antigravity CLI version with stable ACP v1 behaviour (1.4 -> 1.5 changed ACP behaviour).
const ANTIGRAVITY_MIN_ACP_VERSION: &str = "1.5.0";
/// How long Codex waits on one of Umbratic's tools: `finish_task` waits for the reviewer.
const TOOL_TIMEOUT_SECS: u64 = 3600;
/// How long Codex waits on its hook for the person's answer: a day.
const ASK_WAITS_SECS: u64 = 86_400;
/// How often Grok Build sends a call again that was answered "too many requests": as often as any other failed call.
const GROK_RATE_LIMIT_ATTEMPTS: u64 = 15;
/// The variable Grok Build reads settings from, laid over its own files.
const GROK_CONFIG: &str = "GROK_CONFIG";
/// The variable OpenCode reads a configuration from, laid over the person's own files for one run.
const OPENCODE_CONFIG_CONTENT: &str = "OPENCODE_CONFIG_CONTENT";
/// Maximum bytes retained from a CLI's stderr stream (only the tail is ever surfaced in error diagnostics).
const STDERR_TAIL_BYTES: usize = 16 * 1024;
/// Maximum ready steps coalesced into one `Heard::Did` batch while additional buffered stdout bytes await reading.
pub(crate) const MAX_STEP_BATCH: usize = 64;
/// Read buffer size for CLI stdout JSONL streams (reduces `read()` syscalls on verbose streams).
pub(crate) const STDOUT_BUF_BYTES: usize = 128 * 1024;

/// MCP server name registered for Umbratic's built-in tools (a DM's subagents, a channel lead's tasks).
pub const UMBRATIC_MCP_NAME: &str = crate::mcp::SERVER_NAME;
/// MCP server name registered for Umbratic's background computer-use tools.
pub const COMPUTER_MCP_NAME: &str = crate::mcp::COMPUTER_SERVER_NAME;

pub fn home() -> PathBuf {
    std::env::var_os(if cfg!(windows) { "USERPROFILE" } else { "HOME" }).map(PathBuf::from).unwrap_or_else(|| PathBuf::from("/"))
}

// ---------------------------------------------------------------------------
// Paths & ONE unified command runner
// ---------------------------------------------------------------------------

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

/// Output from running `git` through `Paths`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct GitOutput {
    pub success: bool,
    pub code: Option<i32>,
    pub stdout: String,
    pub stderr: String,
}

pub(crate) enum RunError {
    Timeout,
    Io(std::io::Error),
}

impl Paths {
    pub async fn resolve(ask_shell: bool) -> Paths {
        Paths { ask_shell, places: RwLock::new(Self::places(ask_shell).await), resolved: RwLock::new(std::collections::HashMap::new()) }
    }

    /// Asks again where commands are: an installer may have added a place to the person's PATH.
    pub async fn look_again(&self) {
        let places = Self::places(self.ask_shell).await;
        *self.places.write().unwrap_or_else(|p| p.into_inner()) = places;
        self.resolved.write().unwrap_or_else(|p| p.into_inner()).clear();
    }

    async fn places(ask_shell: bool) -> Places {
        let mut dirs: Vec<PathBuf> = std::env::split_paths(&std::env::var_os("PATH").unwrap_or_default()).collect();
        if ask_shell {
            dirs.extend(shell_path().await);
        }
        let home = home();
        dirs.extend(
            [".local/bin", ".claude/local", ".grok/bin", ".opencode/bin", ".npm-global/bin", ".bun/bin", ".volta/bin", ".cargo/bin"].map(|p| home.join(p)),
        );
        if cfg!(unix) {
            dirs.extend(["/opt/homebrew/bin", "/usr/local/bin"].map(PathBuf::from));
        }
        if cfg!(windows) {
            if let Some(local) = std::env::var_os("LOCALAPPDATA").map(PathBuf::from) {
                dirs.extend(["Programs\\OpenAI\\Codex\\bin", "agy\\bin", "Microsoft\\WindowsApps"].map(|p| local.join(p)));
            }
            if let Some(roaming) = std::env::var_os("APPDATA").map(PathBuf::from) {
                dirs.push(roaming.join("npm"));
            }
        }
        let mut seen = HashSet::new();
        dirs.retain(|d| !d.as_os_str().is_empty() && seen.insert(d.clone()));
        Places { joined: std::env::join_paths(&dirs).unwrap_or_default(), directories: dirs }
    }

    pub fn find(&self, command: &str) -> Option<PathBuf> {
        if let Some(Some(path)) = self.resolved.read().unwrap_or_else(|p| p.into_inner()).get(command) {
            if path.is_file() {
                return Some(path.clone());
            }
        }
        let names: Vec<String> = if cfg!(windows) { vec![format!("{command}.exe"), format!("{command}.cmd")] } else { vec![command.to_owned()] };
        let found = {
            let places = self.places.read().unwrap_or_else(|p| p.into_inner());
            places.directories.iter().flat_map(|dir| names.iter().map(move |n| dir.join(n))).find(|f| f.is_file())
        };
        if found.is_some() {
            self.resolved.write().unwrap_or_else(|p| p.into_inner()).insert(command.to_owned(), found.clone());
        }
        found
    }

    pub(crate) fn command(&self, program: &Path) -> Command {
        let mut cmd = Command::new(program);
        let places = self.places.read().unwrap_or_else(|p| p.into_inner());
        cmd.env("PATH", &places.joined).stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped()).kill_on_drop(true);
        // OpenCode updates itself as it starts unless told not to: its version changes only when the person updates it.
        if program.file_stem().is_some_and(|s| s == "opencode") {
            cmd.env("OPENCODE_DISABLE_AUTOUPDATE", "1");
        }
        // Prevent console windows from flashing when the Windows desktop app spawns CLIs or helpers.
        #[cfg(windows)]
        cmd.creation_flags(0x0800_0000);
        cmd
    }

    /// ONE command runner with optional working directory, env overrides, stderr capture, process-group cleanup, and timeout.
    pub(crate) async fn run_cmd(
        &self,
        program: &Path,
        args: &[&str],
        dir: Option<&Path>,
        envs: &[(&str, &str)],
        limit: Option<Duration>,
        capture_stderr: bool,
    ) -> Result<GitOutput, RunError> {
        let mut cmd = self.command(program);
        cmd.args(args);
        if let Some(dir) = dir {
            cmd.current_dir(dir);
        }
        for &(k, v) in envs {
            if v == "\0REMOVE" {
                cmd.env_remove(k);
            } else {
                cmd.env(k, v);
            }
        }
        if !capture_stderr {
            cmd.stderr(Stdio::null());
        }
        #[cfg(unix)]
        cmd.process_group(0);
        let child = cmd.spawn().map_err(RunError::Io)?;
        let running = Running::of(&child);
        let out = match limit {
            Some(limit) => tokio::time::timeout(limit, child.wait_with_output()).await.map_err(|_| RunError::Timeout)?.map_err(RunError::Io)?,
            None => child.wait_with_output().await.map_err(RunError::Io)?,
        };
        running.ended();
        Ok(GitOutput {
            success: out.status.success(),
            code: out.status.code(),
            stdout: String::from_utf8_lossy(&out.stdout).into_owned(),
            stderr: String::from_utf8_lossy(&out.stderr).into_owned(),
        })
    }

    /// Runs a short command to its end: whether it succeeded, and what it printed.
    pub(crate) async fn output(&self, program: &Path, arguments: &[&str], limit: Duration) -> Option<(bool, String)> {
        let out = self.run_cmd(program, arguments, None, &[("NO_COLOR", "1")], Some(limit), false).await.ok()?;
        Some((out.success, out.stdout))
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
        const ENV: [(&str, &str); 4] = [("GIT_TERMINAL_PROMPT", "0"), ("GIT_ASKPASS", ""), ("GCM_INTERACTIVE", "never"), ("LC_ALL", "C")];
        self.run_cmd(&program, args, Some(dir), &ENV, Some(limit), true).await.map_err(|err| match err {
            RunError::Timeout => "Git took too long to finish.".to_owned(),
            RunError::Io(e) => format!("Git could not run: {e}."),
        })
    }

    /// Runs GitHub's `gh` inside `dir`, found where the other CLIs are, without ever asking anything. None when it is
    /// not installed, could not run or took longer than `limit`.
    pub async fn gh(&self, dir: &Path, args: &[&str], limit: Duration) -> Option<GitOutput> {
        let program = self.find("gh")?;
        const ENV: [(&str, &str); 5] =
            [("GH_PROMPT_DISABLED", "1"), ("GH_NO_UPDATE_NOTIFIER", "1"), ("GH_SPINNER_DISABLED", "1"), ("NO_COLOR", "1"), ("GIT_TERMINAL_PROMPT", "0")];
        self.run_cmd(&program, args, Some(dir), &ENV, Some(limit), true).await.ok()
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
    let mut cmd = Command::new(shell);
    cmd.args(["-ilc", "printf '\\n__PATH__%s__PATH__\\n' \"$PATH\""]).stdin(Stdio::null()).stderr(Stdio::null()).kill_on_drop(true);
    let Ok(Ok(out)) = tokio::time::timeout(Duration::from_secs(5), cmd.output()).await else { return Vec::new() };
    std::env::split_paths(String::from_utf8_lossy(&out.stdout).split("__PATH__").nth(1).unwrap_or_default()).collect()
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
    let wide = |t: &str| std::ffi::OsStr::new(t).encode_wide().chain(Some(0)).collect::<Vec<u16>>();
    let (subkey, value) = (wide(subkey), wide("Path"));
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
    let units: Vec<u16> = data[..bytes as usize].chunks_exact(2).map(|p| u16::from_le_bytes([p[0], p[1]])).take_while(|&u| u != 0).collect();
    String::from_utf16_lossy(&units)
}

#[cfg(windows)]
async fn shell_path() -> Vec<PathBuf> {
    // Read User and Machine PATH directly from the registry so startup spawns no `reg.exe` or PowerShell consoles.
    const HKCU: isize = 0x8000_0001_u32 as i32 as isize;
    const HKLM: isize = 0x8000_0002_u32 as i32 as isize;
    let combined = [reg_path(HKCU, "Environment"), reg_path(HKLM, r"SYSTEM\CurrentControlSet\Control\Session Manager\Environment")]
        .into_iter()
        .filter(|s| !s.is_empty())
        .collect::<Vec<_>>()
        .join(";");
    std::env::split_paths(&combined).collect()
}

#[cfg(not(any(unix, windows)))]
async fn shell_path() -> Vec<PathBuf> {
    Vec::new()
}

// ---------------------------------------------------------------------------
// Process group tracking & standalone Process helpers
// ---------------------------------------------------------------------------

/// The CLIs running now, each in its own process group, so a stopped turn takes what it started with it.
static RUNNING: Mutex<Vec<u32>> = Mutex::new(Vec::new());

pub(crate) struct Running(Option<u32>);

impl Running {
    pub(crate) fn of(child: &tokio::process::Child) -> Running {
        let id = child.id();
        if let Some(id) = id {
            RUNNING.lock().unwrap_or_else(|p| p.into_inner()).push(id);
        }
        Running(id)
    }

    /// It ended by itself, and what it started with it: nothing is left to stop.
    pub(crate) fn ended(mut self) {
        self.forget();
    }

    fn forget(&mut self) -> Option<u32> {
        let id = self.0.take()?;
        RUNNING.lock().unwrap_or_else(|p| p.into_inner()).retain(|r| *r != id);
        Some(id)
    }
}

// Dropped, it stops the rest of its group and its descendants.
impl Drop for Running {
    fn drop(&mut self) {
        if let Some(id) = self.forget() {
            stop_groups(&[id]);
        }
    }
}

#[cfg(target_os = "linux")]
fn process_parents() -> Vec<(u32, u32)> {
    let Ok(entries) = std::fs::read_dir("/proc") else { return Vec::new() };
    entries
        .flatten()
        .filter_map(|e| {
            let pid = e.file_name().to_str()?.parse::<u32>().ok()?;
            let stat = std::fs::read_to_string(e.path().join("stat")).ok()?;
            let ppid = stat[stat.rfind(')')? + 1..].split_whitespace().nth(1)?.parse::<u32>().ok()?;
            Some((pid, ppid))
        })
        .collect()
}

#[cfg(all(unix, not(target_os = "linux")))]
fn process_parents() -> Vec<(u32, u32)> {
    let bin = if Path::new("/bin/ps").exists() { "/bin/ps" } else { "ps" };
    let Ok(out) = std::process::Command::new(bin).args(["-eo", "pid=,ppid="]).output() else { return Vec::new() };
    String::from_utf8_lossy(&out.stdout)
        .lines()
        .filter_map(|l| {
            let mut p = l.split_whitespace();
            Some((p.next()?.parse().ok()?, p.next()?.parse().ok()?))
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
        let (mut queue, mut descendants) = (roots.to_vec(), Vec::new());
        while let Some(parent) = queue.pop() {
            for &(child, ppid) in &pairs {
                if ppid == parent && seen.insert(child) {
                    descendants.push(child);
                    queue.push(child);
                }
            }
        }
        // SAFETY: `kill` / `killpg` only signal the CLI process groups and their descendants.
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
        let mut cmd = std::process::Command::new("taskkill");
        cmd.args(["/F", "/T"]);
        for &id in roots {
            cmd.arg("/PID").arg(id.to_string());
        }
        let _ = cmd.creation_flags(0x0800_0000).stdout(Stdio::null()).stderr(Stdio::null()).status();
    }
    #[cfg(not(any(unix, windows)))]
    let _ = roots;
}

/// Stops every CLI still running, and the local models' programs (`Process`). Called as the engine exits.
pub fn stop_all() {
    stop_groups(&std::mem::take(&mut *RUNNING.lock().unwrap_or_else(|p| p.into_inner())));
}
/// Stops a process another run of the engine started, with its group and everything it started.
pub fn stop_left(id: u32) {
    stop_groups(&[id]);
}

/// The command line of a process of this computer, to tell whether one a previous run of the engine left behind is
/// a server of its own. None when it is not running or cannot be asked.
pub fn command_line(id: u32) -> Option<String> {
    #[cfg(unix)]
    {
        let bin = if Path::new("/bin/ps").exists() { "/bin/ps" } else { "ps" };
        let out = std::process::Command::new(bin).args(["-o", "command=", "-p", &id.to_string()]).stdin(Stdio::null()).stderr(Stdio::null()).output().ok()?;
        let line = String::from_utf8_lossy(&out.stdout).trim().to_owned();
        (out.status.success() && !line.is_empty()).then_some(line)
    }
    #[cfg(not(unix))]
    {
        let _ = id;
        None
    }
}

/// Builds a quiet headless subprocess command for helper programs outside CLI `Paths`.
pub(crate) fn plain_command(program: &Path) -> Command {
    let mut cmd = Command::from(plain_std_command(program));
    cmd.kill_on_drop(true);
    cmd
}

/// `plain_command` for a program that is waited for outside async code.
pub(crate) fn plain_std_command(program: &Path) -> std::process::Command {
    let mut cmd = std::process::Command::new(program);
    cmd.stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null());
    #[cfg(unix)]
    std::os::unix::process::CommandExt::process_group(&mut cmd, 0);
    #[cfg(windows)]
    std::os::windows::process::CommandExt::creation_flags(&mut cmd, 0x0800_0000);
    cmd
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
    let mut cmd = Command::new(program);
    cmd.args(arguments).env_clear().envs(env.iter().map(|(k, v)| (k, v))).stdin(input).stdout(output).stderr(errors).kill_on_drop(true);
    if let Some(folder) = folder {
        cmd.current_dir(folder);
    }
    #[cfg(unix)]
    cmd.process_group(0);
    #[cfg(windows)]
    cmd.creation_flags(0x0800_0000);
    let child = cmd.spawn()?;
    let running = Running::of(&child);
    Ok(Process { child, running })
}

impl Process {
    pub fn id(&self) -> Option<u32> {
        self.running.0
    }
    /// The CLI ended by itself: nothing is left to stop.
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
            let _ = tokio::time::timeout(grace, self.child.wait()).await;
        }
        #[cfg(not(unix))]
        let _ = (&mut self.child, grace);
    }
}

// ---------------------------------------------------------------------------
// CLI lifecycle: detect, signed_in, install, update, sign_out, converse
// ---------------------------------------------------------------------------

/// Talks to a CLI over its own protocol of one JSON message a line: sends each request and, for one that names
/// itself, waits for the reply that carries its name. Returns what those replies held, in the order they were asked
/// for, as far as the CLI answered in time, and ends the CLI. It runs in the system's temporary folder, so that no
/// project's settings come into it.
pub(crate) async fn converse(paths: &Paths, program: &Path, arguments: &[&str], requests: &[Value]) -> Vec<Option<Value>> {
    let mut cmd = paths.command(program);
    cmd.args(arguments).current_dir(std::env::temp_dir()).stdin(Stdio::piped()).stderr(Stdio::null());
    let mut replies = Vec::new();
    let Ok(mut child) = cmd.spawn() else { return replies };
    let (Some(mut stdin), Some(stdout)) = (child.stdin.take(), child.stdout.take()) else { return replies };
    let mut lines = BufReader::new(stdout).lines();
    let talk = async {
        for req in requests {
            stdin.write_all(format!("{req}\n").as_bytes()).await.ok()?;
            // Claude Code names a request with `request_id`, the others with `id` as JSON-RPC does.
            let name = if req["request_id"].is_null() { &req["id"] } else { &req["request_id"] };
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
pub(crate) fn replied(replies: &[Option<Value>], at: usize) -> Option<&Value> {
    replies.get(at)?.as_ref()
}

/// Runs a command that changes what is installed to its end, in its own process group, so stopping it takes
/// everything it started with it. When it fails, the end of what it printed is why.
async fn tend(paths: &Paths, program: &Path, args: &[&str], envs: &[(&str, &str)]) -> Result<(), String> {
    let out = paths.run_cmd(program, args, None, envs, Some(SLOW), true).await.map_err(|e| match e {
        RunError::Timeout => "it took too long.".to_owned(),
        RunError::Io(e) => format!("it could not be started: {e}."),
    })?;
    if out.success {
        Ok(())
    } else {
        Err(clip_end(&format!("{}\n{}", out.stdout, out.stderr)))
    }
}

/// Installs a CLI with its maker's installer.
pub async fn install(id: ProviderId, paths: &Paths) -> Result<(), String> {
    let row = cli(id);
    let (shell, args): (&str, &[&str]) =
        if cfg!(windows) { ("powershell", &["-NoProfile", "-ExecutionPolicy", "Bypass", "-Command", row.install()]) } else { ("sh", &["-c", row.install()]) };
    let program = paths.find(shell).ok_or_else(|| format!("{} could not be installed: this computer has no `{shell}`.", row.name))?;
    // Nobody is at a keyboard to answer an installer. Codex's asks its questions on the terminal the engine was
    // started from, when there is one, unless it is told not to; the others ask nothing.
    let envs: &[(&str, &str)] = if cfg!(windows) { &[("PSModulePath", "\0REMOVE"), ("CODEX_NON_INTERACTIVE", "1")] } else { &[("CODEX_NON_INTERACTIVE", "1")] };
    tend(paths, &program, args, envs).await.map_err(|why| format!("{} could not be installed: {why}", row.name))
}

/// Brings a CLI up to date: with its maker's installer again (`reinstalls`), else with its own `update` (OpenCode's
/// `upgrade`), which knows how it was installed.
pub async fn update(id: ProviderId, paths: &Paths) -> Result<(), String> {
    let row = cli(id);
    let program = paths.find(row.cli).ok_or_else(|| format!("{} is not installed on this computer.", row.name))?;
    if reinstalls(id, &program, &home()) {
        return install(id, paths).await.map_err(|why| why.replacen("could not be installed", "could not be updated", 1));
    }
    tend(paths, &program, &[row.update_verb], &[]).await.map_err(|why| format!("{} could not be updated: {why}", row.name))
}

/// Signs a CLI out with its own command, which forgets the sign-in the CLI keeps.
pub async fn sign_out(id: ProviderId, paths: &Paths) -> Result<(), String> {
    let row = cli(id);
    let (Some(args), Some(program)) = (row.sign_out_args, paths.find(row.cli)) else {
        return Err(format!("{} signs out only in its own interface: run `{}` in a terminal and sign out there.", row.name, row.cli));
    };
    tend(paths, &program, args, &[]).await.map_err(|why| format!("{} could not be signed out: {why}", row.name))
}

async fn signed_in_program(id: ProviderId, paths: &Paths, program: &Path) -> bool {
    match id {
        // `claude auth status` prints {"loggedIn": true, …}.
        ProviderId::Claude => paths
            .output(program, &["auth", "status"], QUICK)
            .await
            .is_some_and(|(ok, t)| serde_json::from_str::<Value>(&t).ok().and_then(|s| s["loggedIn"].as_bool()).unwrap_or(ok)),
        ProviderId::Codex => paths.output(program, &["login", "status"], QUICK).await.is_some_and(|(ok, _)| ok),
        ProviderId::Antigravity | ProviderId::Grok | ProviderId::OpenCode => models(id, paths, program).await.is_some(),
    }
}

/// Asks a CLI whether it is signed in.
pub async fn signed_in(id: ProviderId, paths: &Paths) -> bool {
    let Some(program) = paths.find(cli(id).cli) else { return false };
    signed_in_program(id, paths, &program).await
}

/// Looks for one CLI: whether it is installed, signed in, and what it can run.
pub async fn detect(id: ProviderId, paths: &Paths) -> Provider {
    let row = cli(id);
    let mut provider = Provider {
        id,
        name: row.name.to_owned(),
        agent: row.agent.to_owned(),
        cli: row.cli.to_owned(),
        installed: false,
        version: None,
        newer: None,
        signed_in: false,
        free_only: false,
        was_connected: false,
        models: Vec::new(),
        install: row.install().to_owned(),
        sign_in: row.sign_in.to_owned(),
        can_sign_in: row.sign_in_spec.supported(),
        can_sign_out: row.sign_out_args.is_some(),
        account: None,
        plan_link: row.plan.map(str::to_owned),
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
    let Some(program) = paths.find(row.cli) else { return provider };
    provider.installed = true;
    // Run version, model catalog, and auth-status probes concurrently so startup waits for one CLI round-trip, not two.
    // For OpenCode, read `--version` once first so `opencode_models` doesn't spawn a duplicate `--version` process.
    let (version, listed, authed) = if id == ProviderId::OpenCode {
        let version = paths.output(&program, &["--version"], QUICK).await;
        let v1 = version.as_ref().is_some_and(|(_, t)| opencode_v1_said(t));
        OPENCODE_V1.store(v1, Ordering::Relaxed);
        let listed = match opencode_models_v1(paths, &program, v1).await {
            None => opencode_models_v1(paths, &program, v1).await,
            some => some,
        };
        (version, listed.map(|(m, own)| (m, !own)), None)
    } else {
        tokio::join!(paths.output(&program, &["--version"], QUICK), async { models(id, paths, &program).await.map(|m| (m, false)) }, async {
            (!matches!(id, ProviderId::Antigravity | ProviderId::Grok)).then(|| signed_in_program(id, paths, &program))
        })
    };
    let authed = match authed {
        Some(fut) => Some(fut.await),
        None => None,
    };
    // "2.1.337 (Claude Code)", "codex-cli 0.174.0": the number is the version.
    provider.version = version.and_then(|(_, t)| t.lines().next().map(|l| l.trim().to_owned())).filter(|l| !l.is_empty()).map(|l| version_in(&l).unwrap_or(l));
    if id == ProviderId::Antigravity {
        remember_antigravity_version(&program, provider.version.clone());
    }
    // Antigravity and Grok Build have no command that says whether they are signed in. Antigravity lists its models
    // only when it is, and Grok Build says so above its list. OpenCode needs no sign-in: installed, it is ready, and
    // until it lists a provider of the person's it is offered one.
    let open = id == ProviderId::OpenCode;
    provider.signed_in = authed.unwrap_or_else(|| open || listed.is_some());
    (provider.models, provider.free_only) = listed.unwrap_or((Vec::new(), open));
    crate::local::list_in(&mut provider);
    provider
}

// ---------------------------------------------------------------------------
// Turn config types & live Steering
// ---------------------------------------------------------------------------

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

/// Resolves the executable path used for `umbratic-engine --mcp-bridge`, honoring `UMBRATIC_BRIDGE_BIN` in tests.
pub fn bridge_binary() -> Result<String, String> {
    if let Some(v) = std::env::var("UMBRATIC_BRIDGE_BIN").ok().filter(|v| !v.trim().is_empty()) {
        return Ok(v);
    }
    let exe = std::env::current_exe().map_err(|e| format!("Could not locate umbratic-engine binary: {e}."))?;
    exe.to_str().map(str::to_owned).ok_or_else(|| "umbratic-engine path is not valid UTF-8.".to_owned())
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

/// A message of the person's written to a running turn: the id of the message it came from, and what the CLI read.
#[derive(Clone, Debug, PartialEq)]
pub struct Written {
    pub id: String,
    pub body: String,
    pub images: Vec<MessageImage>,
}

/// What the person writes to a turn while it runs. Claude Code reads it at the next step of its turn, or as a turn
/// of its own when this one was already ending or waits for a command it left in the background, and says when it has.
/// The second field is told each time it says so.
#[derive(Default)]
pub struct Steering(Mutex<Steered>, Option<Box<dyn Fn() + Send + Sync>>);

#[derive(Default)]
enum StdinState {
    #[default]
    Closed,
    Open {
        to: mpsc::UnboundedSender<String>,
        phase: LivePhase,
    },
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum LivePhase {
    Running { background: bool, unrelayed_task: bool },
    AnsweredWaitingBg,
    GracePending { background: bool },
}

impl LivePhase {
    fn background(self) -> bool {
        match self {
            Self::Running { background, .. } | Self::GracePending { background } => background,
            Self::AnsweredWaitingBg => true,
        }
    }
}

#[derive(Default)]
struct Steered {
    stdin: StdinState,
    /// What was written and the CLI has not said it read, oldest first.
    unread: VecDeque<Written>,
    /// What was written to a CLI that ended without reading it.
    lost: Vec<Written>,
    /// The ids of what the CLI read.
    read: Vec<String>,
    /// How many messages the running CLI said it read. The first is the prompt it was started with.
    heard: usize,
}

#[derive(Deserialize)]
#[serde(tag = "type")]
enum SteeringWire {
    #[serde(rename = "user")]
    User {
        #[serde(default, rename = "isReplay", deserialize_with = "null_default")]
        is_replay: bool,
    },
    #[serde(rename = "assistant")]
    Assistant,
    #[serde(rename = "result")]
    Result,
    #[serde(rename = "system")]
    System {
        #[serde(default)]
        subtype: Option<String>,
        #[serde(default, deserialize_with = "null_default")]
        tasks: Vec<serde::de::IgnoredAny>,
    },
    #[serde(other)]
    Unknown,
}

impl Steering {
    /// Whether a CLI reads what is written to it while its turn runs.
    pub fn takes(provider: ProviderId) -> bool {
        cli(provider).live_steering
    }
    /// Steering that calls `told` each time the running CLI says it read a message written to it.
    pub fn told(told: impl Fn() + Send + Sync + 'static) -> Self {
        Steering(Mutex::default(), Some(Box::new(told)))
    }
    fn state(&self) -> std::sync::MutexGuard<'_, Steered> {
        self.0.lock().unwrap_or_else(|p| p.into_inner())
    }

    /// Writes `said` to the running turn, for the person's message `id` that the lead reads as `body`. False when no
    /// CLI is reading: the message is for the next turn.
    pub fn write(&self, id: &str, said: &str, body: &str, images: &[MessageImage]) -> bool {
        let mut state = self.state();
        let StdinState::Open { to, .. } = &state.stdin else { return false };
        let Ok(line) = claude_message(said, images) else { return false };
        if to.send(line).is_err() {
            return false;
        }
        state.unread.push_back(Written { id: id.to_owned(), body: body.to_owned(), images: images.to_vec() });
        true
    }

    /// The ids of what was written to the turn so far: what no CLI has read yet, and what one read, each oldest first.
    pub fn written(&self) -> (Vec<String>, Vec<String>) {
        let s = self.state();
        (s.lost.iter().chain(&s.unread).map(|w| w.id.clone()).collect(), s.read.clone())
    }

    /// A CLI starts reading. What one before it never read is not this one's to read.
    pub(crate) fn open(&self) -> mpsc::UnboundedReceiver<String> {
        let (to, from) = mpsc::unbounded_channel();
        let mut s = self.state();
        let unread: Vec<_> = s.unread.drain(..).collect();
        s.lost.extend(unread);
        s.stdin = StdinState::Open { to, phase: LivePhase::Running { background: false, unrelayed_task: false } };
        s.heard = 0;
        from
    }

    /// What the running CLI says of itself. True for a message it says it read, which is no part of its answer.
    /// Once it has answered with nothing of its own still running it is written to no more: what it was written
    /// too late for that answer it answers next, and then ends. One that waits for a command or sub-agent it left
    /// in the background reads on; when background work finishes around the end of a turn, stdin stays open briefly
    /// (`close_pending`) so the CLI can start its relay turn instead of exiting on EOF with an unsurfaced report.
    pub(crate) fn hears(&self, event: &Value) -> bool {
        let Ok(wire) = serde_json::from_value::<SteeringWire>(event.clone()) else { return false };
        let mut s = self.state();
        match wire {
            SteeringWire::User { is_replay: true } => {
                s.heard += 1;
                if let Some(w) = (s.heard > 1).then(|| s.unread.pop_front()).flatten() {
                    s.read.push(w.id);
                    drop(s);
                    if let Some(told) = &self.1 {
                        told();
                    }
                }
                return true;
            }
            SteeringWire::Assistant => {
                if let StdinState::Open { phase, .. } = &mut s.stdin {
                    *phase = LivePhase::Running { background: phase.background(), unrelayed_task: false };
                }
            }
            SteeringWire::Result => {
                if let StdinState::Open { phase, .. } = &mut s.stdin {
                    match *phase {
                        // A background result landed right around the end of this turn before any assistant relay:
                        // keep stdin open briefly so the CLI can deliver it rather than exiting on EOF.
                        LivePhase::Running { background, unrelayed_task: true } => *phase = LivePhase::GracePending { background },
                        LivePhase::Running { background: true, unrelayed_task: false } | LivePhase::AnsweredWaitingBg => *phase = LivePhase::AnsweredWaitingBg,
                        LivePhase::Running { background: false, unrelayed_task: false } | LivePhase::GracePending { .. } => s.stdin = StdinState::Closed,
                    }
                }
            }
            SteeringWire::System { subtype, tasks } => {
                if let StdinState::Open { phase, .. } = &mut s.stdin {
                    match subtype.as_deref() {
                        // Background result arrived after the previous turn ended: keep reading for the relay turn.
                        Some("task_notification") => *phase = LivePhase::Running { background: phase.background(), unrelayed_task: true },
                        Some("background_tasks_changed") => {
                            let bg = !tasks.is_empty();
                            *phase = match (*phase, bg) {
                                (LivePhase::Running { unrelayed_task, .. }, bg) => LivePhase::Running { background: bg, unrelayed_task },
                                (LivePhase::AnsweredWaitingBg | LivePhase::GracePending { .. }, true) => LivePhase::AnsweredWaitingBg,
                                // Background task(s) just cleared while the previous turn had already emitted `result`:
                                // arm a brief grace window before closing stdin in case a `task_notification` / relay turn follows.
                                (LivePhase::AnsweredWaitingBg | LivePhase::GracePending { .. }, false) => LivePhase::GracePending { background: false },
                            };
                        }
                        _ => {}
                    }
                }
            }
            SteeringWire::User { is_replay: false } | SteeringWire::Unknown => {}
        }
        false
    }

    /// Whether stdin is waiting through the brief post-background grace window before closing.
    pub(crate) fn close_pending(&self) -> bool {
        matches!(self.state().stdin, StdinState::Open { phase: LivePhase::GracePending { .. }, .. })
    }

    /// Ends the post-background grace window if no relay turn started, closing stdin so the CLI exits cleanly.
    pub(crate) fn finish_grace(&self) {
        let mut s = self.state();
        if matches!(s.stdin, StdinState::Open { phase: LivePhase::GracePending { background: false }, .. }) {
            s.stdin = StdinState::Closed;
        }
    }

    /// Whether the running CLI still reads: it has not answered yet, or waits for a command it left in the background.
    pub(crate) fn reads_on(&self) -> bool {
        matches!(self.state().stdin, StdinState::Open { .. })
    }
    /// The CLI is written to no more: it answers what it was already written, and ends.
    fn close(&self) {
        self.state().stdin = StdinState::Closed;
    }

    /// The turn is over. What the person wrote that no CLI read, and the ids of what one did read.
    pub fn end(&self) -> (Vec<Written>, Vec<String>) {
        let mut s = self.state();
        s.stdin = StdinState::Closed;
        let mut unread = std::mem::take(&mut s.lost);
        unread.extend(s.unread.drain(..));
        (unread, std::mem::take(&mut s.read))
    }
}

// ---------------------------------------------------------------------------
// Command-line & config builders
// ---------------------------------------------------------------------------

pub(crate) fn toml_escape(text: &str) -> String {
    text.replace('\\', "\\\\").replace('"', "\\\"")
}

/// What Codex is told so that it asks the person: the hook it runs where it would ask, which is this program
/// (`binary --ask`), and that the hook is one it may run. Codex runs a hook only once it is told to trust it, and
/// knows the one it was told of by a SHA-256 of what the hook is: `hook_hash` in its `hooks/src/engine/discovery.rs`,
/// which hashes these fields as JSON with its keys in order. The trust is kept nowhere: it is told with the run, as
/// the hook is. Should a later Codex know its hooks another way, it does not run this one, and goes without what it
/// would have asked for.
pub(crate) fn codex_hook(binary: &str, windows: bool) -> (String, String) {
    // Codex hands the line to the person's shell, or to `cmd.exe`.
    let cmd = if windows { format!("\"{binary}\" --ask") } else { format!("'{}' --ask", binary.replace('\'', "'\\''")) };
    let hook = format!("hooks.PermissionRequest=[{{matcher=\".*\",hooks=[{{type=\"command\",command=\"{}\",timeout={ASK_WAITS_SECS}}}]}}]", toml_escape(&cmd));
    let known = format!("{{\"event_name\":\"permission_request\",\"hooks\":[{{\"async\":false,\"command\":{},\"timeout\":{ASK_WAITS_SECS},\"type\":\"command\"}}],\"matcher\":\".*\"}}", Value::String(cmd));
    let hash: String = Sha256::digest(known.as_bytes()).iter().map(|b| format!("{b:02x}")).collect();
    // Codex names a hook by where it was told of it: what a run is told with `-c` is a file of no folder, which on
    // Windows it puts on `C:`.
    let places: &[&str] = if windows { &["C:\\<session-flags>\\config.toml", "C:\\<session-flags>/config.toml"] } else { &["/<session-flags>/config.toml"] };
    let trusted: Vec<String> = places.iter().map(|p| format!("\"{}:permission_request:0:0\"={{trusted_hash=\"sha256:{hash}\"}}", toml_escape(p))).collect();
    (hook, format!("hooks.state={{{}}}", trusted.join(",")))
}

pub(crate) fn encode_image(image: &MessageImage) -> Result<String, String> {
    let bytes = std::fs::read(&image.path).map_err(|e| format!("Could not read attached image {}: {e}.", image.path))?;
    Ok(crate::store::encode_base64(&bytes))
}

/// A message as Claude Code reads one from its streamed input: a line of JSON, its pictures before its words.
fn claude_message(text: &str, images: &[MessageImage]) -> Result<String, String> {
    let mut content = Vec::with_capacity(images.len() + 1);
    for img in images {
        content.push(json!({"type": "image", "source": {"type": "base64", "media_type": img.media_type, "data": encode_image(img)?}}));
    }
    if !text.trim().is_empty() {
        content.push(json!({"type": "text", "text": text}));
    }
    Ok(format!("{}\n", json!({"type": "user", "message": {"role": "user", "content": content}})))
}

/// The command line of a turn, and what (if anything) goes in on stdin.
pub(crate) fn arguments(turn: &Turn) -> Result<(Vec<String>, Option<String>), String> {
    let model = (turn.model != DEFAULT && !turn.model.is_empty()).then_some(turn.model);
    let effort = (turn.effort != DEFAULT && plain(turn.effort)).then_some(turn.effort);
    let computer_allowed = turn.computer.is_some() && turn.access != Access::Read;
    match cli(turn.provider).transport {
        Transport::StreamJson => claude_arguments(turn, model, effort, computer_allowed),
        Transport::CodexExec => codex_arguments(turn, model, effort, computer_allowed),
        Transport::Acp(_) => unreachable!("runs over ACP"),
    }
}

fn claude_arguments(turn: &Turn, model: Option<&str>, effort: Option<&str>, computer_allowed: bool) -> Result<(Vec<String>, Option<String>), String> {
    let mut args: Vec<String> = Vec::new();
    let mut add = |w: &[&str]| args.extend(w.iter().map(|s| (*s).to_owned()));
    // A lead reads and runs only what needs no yes, edits nothing, and uses Umbratic's tools to hand out work:
    // plan mode is not documented to let a tool like those through, and `dontAsk` with an allow rule is.
    // `dontAsk` refuses its questions to the person too, so one that asks its host is in the default mode,
    // where all that would need a yes is asked, and its access refuses it (`answered_by_access`).
    let (lead, asks) = (turn.bridge.is_some_and(|b| b.lead), claude_asks_host(turn));
    let mode = match turn.access {
        Access::Read if lead && asks => "default",
        Access::Read if lead => "dontAsk",
        Access::Read => "plan",
        Access::Auto => "auto",
        Access::Full => "bypassPermissions",
    };
    add(&["-p", "--output-format", "stream-json", "--verbose", "--permission-prompts"]);
    // Asked over its own stream, on which the answer is written back.
    add(if asks { &["host", "--permission-prompt-tool", "stdio"] } else { &["none"] });
    add(&["--permission-mode", mode]);
    // A turn that is written to as it runs reads messages one a line, and says each one it has read.
    let streamed = turn.live.is_some() || !turn.images.is_empty() || asks;
    if streamed {
        add(&["--input-format", "stream-json"]);
    }
    if turn.live.is_some() {
        add(&["--replay-user-messages"]);
    }
    if let Some(m) = model {
        add(&["--model", m]);
    }
    if let Some(e) = effort {
        add(&["--effort", e]);
    }
    if turn.fast {
        add(&["--settings", r#"{"fastMode":true}"#]);
    }
    for dir in turn.extra_folders {
        add(&["--add-dir", dir]);
    }
    // Its tools that start a sub-agent, as it has named them from one version to the next, and a lead's that edit.
    let mut denied: Vec<&str> = Vec::new();
    if turn.teammates {
        denied.extend(["Task", "Agent", "Workflow"]);
    }
    if lead && turn.access == Access::Read {
        denied.extend(["Edit", "Write", "NotebookEdit"]);
    }
    if !denied.is_empty() {
        add(&["--disallowedTools", &denied.join(",")]);
    }
    let mut allowed: Vec<String> = Vec::new();
    if lead {
        allowed.push(format!("mcp__{UMBRATIC_MCP_NAME}"));
    }
    if computer_allowed {
        // `computer_open_app` still requires host approval in `Engine::bridge_computer_call` on Auto.
        allowed.push(format!("mcp__{COMPUTER_MCP_NAME}"));
    }
    if !allowed.is_empty() {
        add(&["--allowedTools", &allowed.join(",")]);
    }
    if turn.browser.is_some() || turn.bridge.is_some() || computer_allowed {
        if let Some(cfg) = turn.browser_mcp_config.and_then(|p| p.to_str()) {
            add(&["--mcp-config", cfg]);
        }
    }
    if let Some(sys) = turn.system {
        add(&["--append-system-prompt", sys]);
    }
    if let Some(ses) = turn.session {
        add(&["--resume", ses]);
    }
    Ok((args, Some(if streamed { claude_message(turn.prompt, turn.images)? } else { turn.prompt.to_owned() })))
}

fn codex_arguments(turn: &Turn, model: Option<&str>, effort: Option<&str>, computer_allowed: bool) -> Result<(Vec<String>, Option<String>), String> {
    let mut args: Vec<String> = Vec::new();
    let mut add = |w: &[&str]| args.extend(w.iter().map(|s| (*s).to_owned()));
    // Where it would ask a person it asks its hook, which asks the person (`ask.rs`); told `never`, it goes
    // without whatever would need a yes.
    let asks = asks_person(turn);
    let (flag, mode) = match turn.access {
        Access::Read => (&["--sandbox", "read-only"][..], "sandbox_mode=\"read-only\""),
        Access::Auto => (&["--sandbox", "workspace-write"][..], "sandbox_mode=\"workspace-write\""),
        Access::Full => (&["--dangerously-bypass-approvals-and-sandbox"][..], "sandbox_mode=\"danger-full-access\""),
    };
    add(&[
        "exec",
        "--json",
        "--skip-git-repo-check",
        "--color",
        "never",
        "-c",
        if asks { "approval_policy=\"on-request\"" } else { "approval_policy=\"never\"" },
    ]);
    add(flag);
    if turn.session.is_some() {
        add(&["-c", mode]);
    }
    if let Some(m) = model {
        add(&["--model", m]);
    }
    if let Some(e) = effort {
        add(&["-c", &format!("model_reasoning_effort=\"{e}\"")]);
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
    if let Some((cmd, sargs)) = turn.browser {
        let toml = sargs.iter().map(|a| format!("\"{}\"", toml_escape(a))).collect::<Vec<_>>().join(",");
        add(&[
            "-c",
            &format!("mcp_servers.{BROWSER_MCP_NAME}.command=\"{}\"", toml_escape(cmd)),
            "-c",
            &format!("mcp_servers.{BROWSER_MCP_NAME}.args=[{toml}]"),
        ]);
    }
    for (enabled, name, flag, envs) in [
        (turn.bridge.is_some(), UMBRATIC_MCP_NAME, "--mcp-bridge", &[crate::mcp::ENV_PORT, crate::mcp::ENV_TOKEN, crate::mcp::ENV_TOOLS][..]),
        (computer_allowed, COMPUTER_MCP_NAME, "--mcp-computer", &[crate::mcp::ENV_COMPUTER_PORT, crate::mcp::ENV_COMPUTER_TOKEN][..]),
    ] {
        if !enabled {
            continue;
        }
        let bin = toml_escape(&bridge_binary()?);
        let env_list = envs.iter().map(|e| format!("\"{e}\"")).collect::<Vec<_>>().join(",");
        for kv in [
            format!("mcp_servers.{name}.command=\"{bin}\""),
            format!("mcp_servers.{name}.args=[\"{flag}\"]"),
            format!("mcp_servers.{name}.env_vars=[{env_list}]"),
            format!("mcp_servers.{name}.tool_timeout_sec={TOOL_TIMEOUT_SECS}"),
            // Without a full-access sandbox, `never` refuses a tool that would need a yes, as Umbratic's would.
            // `computer_open_app` still requires host approval in `Engine::bridge_computer_call` under `Access::Auto`.
            format!("mcp_servers.{name}.default_tools_approval_mode=\"approve\""),
        ] {
            args.extend(["-c".to_owned(), kv]);
        }
    }
    if asks {
        let (hook, trusted) = codex_hook(&bridge_binary()?, cfg!(windows));
        args.extend(["-c".into(), hook, "-c".into(), trusted]);
    }
    // What applies to the whole run goes before `resume`; `-` reads the prompt from stdin.
    if let Some(ses) = turn.session {
        args.extend(["resume".into(), ses.to_owned()]);
    }
    for img in turn.images {
        args.extend(["-i".into(), img.path.clone()]);
    }
    args.push("-".into());
    let prompt = if turn.prompt.trim().is_empty() && !turn.images.is_empty() { "See attached image(s)." } else { turn.prompt };
    Ok((args, Some(prompt.to_owned())))
}

/// Builds the thin per-CLI ACP command arguments and session options for a turn.
pub(crate) fn acp_launch<'a>(turn: &Turn<'a>, allow_empty_reply: bool) -> (Vec<String>, acp::Launch<'a>) {
    let row = cli(turn.provider);
    let Transport::Acp(modes) = row.transport else { unreachable!("non-ACP provider passed to acp_launch") };
    let model = (turn.model != DEFAULT && !turn.model.is_empty()).then(|| turn.model.to_owned());
    let effort = (turn.effort != DEFAULT && plain(turn.effort)).then(|| turn.effort.to_owned());
    let (mut args, mut session_meta) = (Vec::<String>::new(), None);
    match turn.provider {
        ProviderId::Antigravity => {
            args.extend(["acp".into(), (if turn.access == Access::Full { "--dangerously-skip-permissions" } else { "--sandbox" }).into()]);
            let mut dirs = Vec::new();
            for dir in
                turn.extra_folders.iter().map(String::as_str).chain(turn.images.iter().filter_map(|i| Path::new(&i.path).parent().and_then(|p| p.to_str())))
            {
                if !dirs.contains(&dir) {
                    dirs.push(dir);
                    args.extend(["--add-dir".into(), dir.to_owned()]);
                }
            }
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
            if let Some(sys) = turn.system.filter(|s| !s.trim().is_empty()) {
                meta.insert("rules".into(), json!(sys));
            }
            if !meta.is_empty() {
                session_meta = Some(meta);
            }
        }
        ProviderId::OpenCode => args.push("acp".into()),
        ProviderId::Claude | ProviderId::Codex => unreachable!(),
    }
    (
        args,
        acp::Launch {
            name: row.name,
            folder: turn.folder,
            extra_folders: turn.extra_folders,
            session: turn.session,
            prompt: turn.prompt,
            system: turn.system,
            images: turn.images,
            access: turn.access,
            model,
            effort,
            mode_candidates: modes.for_access(turn.access).to_vec(),
            session_meta,
            browser: turn.browser,
            computer: turn.computer.filter(|_| turn.access != Access::Read),
            bridge: turn.bridge,
            asks: asks_person(turn),
            sandboxed_commands: turn.provider == ProviderId::Antigravity && matches!(turn.access, Access::Read | Access::Auto),
            allow_empty_reply,
            local: None,
        },
    )
}

/// What Grok Build is told to lay over its settings. By itself it ends a turn at the second "too many requests" in
/// a row, and an account is allowed few calls a second: agents started together get that answer at once, and lose
/// their turns to it. Told how often to try, it waits and goes on. `own` is what the person's environment already
/// lays over, which stays as they set it.
pub(crate) fn grok_config(own: Option<&str>) -> String {
    let mut cfg = own.and_then(|s| serde_json::from_str::<Value>(s).ok()).filter(Value::is_object).unwrap_or_else(|| json!({}));
    if !cfg["models"].is_object() {
        cfg["models"] = json!({});
    }
    if cfg["models"].get("rate_limit_retry_threshold").is_none() {
        cfg["models"]["rate_limit_retry_threshold"] = json!(GROK_RATE_LIMIT_ATTEMPTS);
    }
    cfg.to_string()
}

/// What an OpenCode turn is told in its configuration, laid over `own`, the person's own `OPENCODE_CONFIG_CONTENT`: a
/// read-only turn may not edit or run commands, a lead with teammates starts no sub-agents of OpenCode's own, and
/// Umbratic's tools are allowed by name (the MCP servers themselves are passed per session over ACP `mcpServers`). Only
/// on Full access may it reach outside its folder. A turn on a local model is told the model's server (`local.rs`).
/// OpenCode 2 and OpenCode 1 write each in their own shape. None when there is nothing to tell.
pub(crate) fn opencode_config(turn: &Turn, v1: bool, own: Option<&str>, local: Option<&crate::local::Lease>) -> Result<Option<String>, String> {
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
    let mut cfg = own.and_then(|s| serde_json::from_str::<Value>(s).ok()).filter(Value::is_object).unwrap_or_else(|| json!({}));
    if let Some(local) = local {
        let key = if v1 { "provider" } else { "providers" };
        if !cfg[key].is_object() {
            cfg[key] = json!({});
        }
        cfg[key][crate::local::PROVIDER] = local.provider(v1);
    }
    if !rules.is_empty() {
        if v1 {
            if !cfg["permission"].is_object() {
                cfg["permission"] = match cfg["permission"].take() {
                    Value::String(e) => json!({"*": e}),
                    Value::Null | Value::Bool(_) | Value::Number(_) | Value::Array(_) | Value::Object(_) => json!({}),
                };
            }
            for (a, e) in rules {
                cfg["permission"][a] = json!(e);
            }
        } else {
            // Its rules are read in order and the last that matches holds, so these come after the person's own.
            if !cfg["permissions"].is_array() {
                cfg["permissions"] = json!([]);
            }
            if let Some(list) = cfg["permissions"].as_array_mut() {
                list.extend(rules.iter().map(|(a, e)| json!({"action": a, "resource": "*", "effect": e})));
            }
        }
    }
    Ok(Some(cfg.to_string()))
}

// ---------------------------------------------------------------------------
// Antigravity version check, byte helpers, stderr reader
// ---------------------------------------------------------------------------

/// Validates an Antigravity CLI version string against `ANTIGRAVITY_MIN_ACP_VERSION`.
pub(crate) fn check_antigravity_version_str(raw: Option<&str>) -> Result<(), String> {
    if let Some(v) = raw.and_then(version_in).filter(|v| later(ANTIGRAVITY_MIN_ACP_VERSION, v)) {
        return Err(format!(
            "Antigravity {v} is too old for Umbratic ({ANTIGRAVITY_MIN_ACP_VERSION} or newer is needed). Update Antigravity in Settings › Coding agents."
        ));
    }
    Ok(())
}

type VersionCache = (PathBuf, Option<std::time::SystemTime>, Option<String>);
static ANTIGRAVITY_VERSION_CACHE: Mutex<Option<VersionCache>> = Mutex::new(None);

fn remember_antigravity_version(program: &Path, version: Option<String>) {
    let mtime = std::fs::metadata(program).ok().and_then(|m| m.modified().ok());
    *ANTIGRAVITY_VERSION_CACHE.lock().unwrap_or_else(|p| p.into_inner()) = Some((program.to_owned(), mtime, version));
}

/// Checks Antigravity's installed version once per `(program, mtime)` before starting `agy acp`.
async fn check_antigravity_version(paths: &Paths, program: &Path) -> Result<(), String> {
    let mtime = std::fs::metadata(program).ok().and_then(|m| m.modified().ok());
    if let Some((path, cm, ver)) = ANTIGRAVITY_VERSION_CACHE.lock().unwrap_or_else(|p| p.into_inner()).as_ref() {
        if path == program && *cm == mtime {
            return check_antigravity_version_str(ver.as_deref());
        }
    }
    let said = paths.output(program, &["--version"], QUICK).await.and_then(|(_, t)| t.lines().next().map(|l| l.trim().to_owned())).filter(|l| !l.is_empty());
    let res = check_antigravity_version_str(said.as_deref());
    *ANTIGRAVITY_VERSION_CACHE.lock().unwrap_or_else(|p| p.into_inner()) = Some((program.to_owned(), mtime, said));
    res
}

/// Whether the sandbox starts a program, with `arguments` as a turn's sandbox gives them. A Mac without it, or one that
/// does not know a rule of its profile, gets a plain error naming the sandbox, and the turn does not run at all.
pub(crate) async fn sandbox_starts(program: &Path, arguments: Vec<OsString>) -> Result<(), String> {
    let lead = "OpenCode's sandbox could not start on this Mac, so the turn did not run";
    match Command::new(program).args(arguments).stdin(Stdio::null()).stdout(Stdio::null()).output().await {
        Ok(out) if out.status.success() => Ok(()),
        Ok(out) => {
            let said = String::from_utf8_lossy(&out.stderr);
            let said = said.lines().next().unwrap_or("").trim().trim_start_matches("sandbox-exec:").trim();
            Err(if said.is_empty() { format!("{lead}.") } else { format!("{lead}: {said}.") })
        }
        Err(e) => Err(format!("{lead}: {} could not be run ({e}).", program.display())),
    }
}

fn turn_command(paths: &Paths, program: &Path, provider: ProviderId) -> Command {
    let mut cmd = paths.command(program);
    if provider == ProviderId::Grok {
        cmd.env(GROK_CONFIG, grok_config(std::env::var(GROK_CONFIG).ok().as_deref()));
    }
    cmd
}

pub(crate) async fn read_stderr_tail<R: tokio::io::AsyncRead + Unpin>(mut reader: R) -> String {
    let (mut ring, mut chunk) = (Vec::with_capacity(4096), [0u8; 4096]);
    while let Ok(n @ 1..) = reader.read(&mut chunk).await {
        if n >= STDERR_TAIL_BYTES {
            ring.clear();
            ring.extend_from_slice(&chunk[n - STDERR_TAIL_BYTES..n]);
        } else {
            let drop_n = (ring.len() + n).saturating_sub(STDERR_TAIL_BYTES);
            ring.drain(..drop_n);
            ring.extend_from_slice(&chunk[..n]);
        }
    }
    String::from_utf8_lossy(&ring).into_owned()
}

#[inline]
pub(crate) fn trim_ascii_bytes(bytes: &[u8]) -> &[u8] {
    bytes.trim_ascii()
}

#[inline]
pub(crate) fn contains_bytes(haystack: &[u8], needle: &[u8]) -> bool {
    !needle.is_empty() && haystack.windows(needle.len()).any(|w| w == needle)
}

/// Fast-skips Claude Code `user` lines (often 20–500 KiB file-read `tool_result` JSON) directly on raw bytes before
/// UTF-8 validation or `serde_json::Value` DOM construction when no Bash/PowerShell command output, no number of
/// a task just added, and no picture a tool may have looked at (`Progress::looking`) is pending.
/// Handles both `"type":"user"` at the start of the object and at the end (e.g. alphabetically sorted JSON).
#[inline]
fn is_skippable_claude_user_bytes(trimmed: &[u8], check_replay: bool) -> bool {
    if trimmed.len() < 16 || trimmed[0] != b'{' || *trimmed.last().unwrap_or(&0) != b'}' {
        return false;
    }
    let head = trim_ascii_bytes(&trimmed[1..trimmed.len().min(96)]);
    let is_head = head.starts_with(br#""type":"user""#) || head.starts_with(br#""type": "user""#);
    let is_tail = !is_head && {
        let tail = &trimmed[trimmed.len().saturating_sub(32)..];
        (tail.ends_with(br#","type":"user"}"#) || tail.ends_with(br#", "type": "user"}"#))
            && !head.starts_with(br#""type":"assistant""#)
            && !head.starts_with(br#""type":"result""#)
            && !head.starts_with(br#""type":"system""#)
    };
    (is_head || is_tail) && !(check_replay && contains_bytes(trimmed, br#""isReplay":true"#))
}

/// Whether an ACP failure that occurred before any progress was emitted is a transient startup/catalog error
/// worth retrying once with a fresh child process.
pub(crate) fn is_retryable_acp_startup_error(error: &str) -> bool {
    let lower = strip_ansi(error).to_ascii_lowercase();
    ["plan model not specified", "model catalog unavailable", "tls handshake timeout", "closed before answering", "closed before finishing"]
        .iter()
        .any(|n| lower.contains(n))
}

// ---------------------------------------------------------------------------
// run() & compact()
// ---------------------------------------------------------------------------

/// Runs one turn to its end. `heard` gets what the agent is doing as it goes, batched things it did, and what its CLI
/// says of its limits.
pub async fn run(paths: &Paths, turn: Turn<'_>, heard: impl FnMut(Heard)) -> Result<Reply, String> {
    run_inner(paths, turn, false, heard).await
}

async fn run_inner(paths: &Paths, turn: Turn<'_>, allow_empty_reply: bool, mut heard: impl FnMut(Heard)) -> Result<Reply, String> {
    let started = std::time::Instant::now();
    let row = cli(turn.provider);
    let program = paths.find(row.cli).ok_or_else(|| format!("{} is not installed on this computer.", row.name))?;
    if !turn.folder.is_dir() {
        return Err(format!("The folder {} is not there.", turn.folder.display()));
    }
    if row.uses_acp() {
        return Box::pin(run_acp_turn(paths, &program, turn, allow_empty_reply, heard, started)).await;
    }
    let (args, stdin_payload) = arguments(&turn)?;
    let mut cmd = turn_command(paths, &program, turn.provider);
    cmd.args(args).current_dir(turn.folder);
    if let Some(b) = turn.bridge {
        cmd.env(crate::mcp::ENV_PORT, b.port.to_string()).env(crate::mcp::ENV_TOKEN, b.token).env(crate::mcp::ENV_TOOLS, b.tools_env());
    } else {
        cmd.env_remove(crate::mcp::ENV_PORT).env_remove(crate::mcp::ENV_TOKEN).env_remove(crate::mcp::ENV_TOOLS);
    }
    if let Some(c) = turn.computer.filter(|_| turn.access != Access::Read) {
        cmd.env(crate::mcp::ENV_COMPUTER_PORT, c.port.to_string()).env(crate::mcp::ENV_COMPUTER_TOKEN, c.token);
    } else {
        cmd.env_remove(crate::mcp::ENV_COMPUTER_PORT).env_remove(crate::mcp::ENV_COMPUTER_TOKEN);
    }
    let (hooked_to, mut hooked) = mpsc::unbounded_channel::<Heard>();
    // A CLI that asks the person through a hook is told the turn's door, where the hook asks (`ask.rs`).
    let door = if asks_person(&turn) && turn.provider == ProviderId::Codex { Some(crate::ask::Door::open(hooked_to).await?) } else { None };
    match &door {
        Some(d) => cmd.env(crate::ask::ENV, d.told()),
        None => cmd.env_remove(crate::ask::ENV),
    };
    if stdin_payload.is_some() {
        cmd.stdin(Stdio::piped());
    }
    #[cfg(unix)]
    cmd.process_group(0);
    let mut child = cmd.spawn().map_err(|e| format!("{} could not be started: {e}.", row.name))?;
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
            let (mut ok, mut answered) = (stdin.write_all(payload.as_bytes()).await.is_ok(), true);
            while ok {
                let line = tokio::select! {
                    line = async { written.as_mut().expect("checked").recv().await }, if written.is_some() => line,
                    // No more answers: one that is written to still reads what the person writes.
                    line = answers.recv(), if answered => { if line.is_none() && written.is_some() { answered = false; continue; } line }
                    else => None,
                };
                let Some(line) = line else { break };
                ok = stdin.write_all(line.as_bytes()).await.is_ok() && stdin.flush().await.is_ok();
            }
            let _ = stdin.shutdown().await;
        })),
        _ => None,
    };
    let complaints = tokio::spawn(read_stderr_tail(child.stderr.take().expect("stderr is piped")));
    let mut progress = Progress { folder: turn.folder.to_owned(), model: turn.model.to_owned(), tasks: remembered_tasks(turn.session), ..Progress::default() };
    let mut reader = BufReader::with_capacity(STDOUT_BUF_BYTES, child.stdout.take().expect("stdout is piped"));
    let (mut line_buf, mut pending_did) = (Vec::with_capacity(4096), Vec::<Did>::new());
    // `rollout` is the file a Codex turn's session is kept in, once found.
    let (mut last_doing, mut reported_session, mut rollout) = (None::<String>, None::<String>, None::<PathBuf>);
    // `said_apart`: an answer of this turn was told by itself already (`Turn::apart`).
    // `whole_line`: false when a hook question or grace timer interrupted mid-line.
    let (mut said_apart, mut whole_line, mut grace_armed) = (false, true, false);
    // Brief grace window after background tasks clear around a turn boundary so Claude can start its relay turn
    // before stdin closes with EOF.
    const GRACE: Duration = Duration::from_millis(2000);
    let grace = tokio::time::sleep(GRACE);
    tokio::pin!(grace);

    loop {
        if whole_line {
            line_buf.clear();
        }
        let wants_grace = live.is_some_and(Steering::close_pending);
        if wants_grace && !grace_armed {
            grace.as_mut().reset(tokio::time::Instant::now() + GRACE);
            grace_armed = true;
        } else if !wants_grace {
            grace_armed = false;
        }
        let line = tokio::select! {
            line = reader.read_until(b'\n', &mut line_buf) => line,
            Some(asked) = hooked.recv(), if door.is_some() => { heard(asked); whole_line = false; continue; }
            _ = &mut grace, if grace_armed => { grace_armed = false; if let Some(l) = live { l.finish_grace(); } whole_line = false; continue; }
        };
        whole_line = true;
        if matches!(line, Ok(0) | Err(_)) {
            break;
        }
        let trimmed = trim_ascii_bytes(&line_buf);
        if trimmed.first() != Some(&b'{') {
            continue;
        }
        if turn.provider == ProviderId::Claude
            && progress.commands.is_empty()
            && progress.tasks.adding.is_empty()
            && progress.looking.is_empty()
            && is_skippable_claude_user_bytes(trimmed, live.is_some())
        {
            continue;
        }
        let Ok(event) = serde_json::from_slice::<Value>(trimmed) else { continue };
        if live.is_some_and(|l| l.hears(&event)) {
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
                            let _ = to.send(format!("{}\n", json!({"type": "control_response", "response": {"subtype": "error", "request_id": event["request_id"], "error": "Umbratic does not answer this."}})));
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
                rollout = progress.session.as_deref().and_then(|s| codex_rollout(&codex_sessions(), s));
            }
            if let Some(u) = rollout.as_deref().and_then(codex_usage).filter(|u| progress.last_usage != Some(*u)) {
                progress.record_usage(u.context_tokens, u.cached_tokens, u.context_window);
            }
        }
        if let Some(s) = progress.session.as_deref().filter(|s| reported_session.as_deref() != Some(*s)) {
            reported_session = Some(s.to_owned());
            heard(Heard::Session(s.to_owned()));
        }
        // What the agent wrote as it handed out work is told now, after the steps that led to it.
        if let Some(status) = progress.status() {
            if !pending_did.is_empty() {
                heard(Heard::Did(std::mem::take(&mut pending_did)));
            }
            heard(Heard::Said(status));
        }
        pending_did.extend(progress.ready());
        // An answer the turn goes on after is told now, after the steps that led to it. The newest one is kept for
        // the reply unless the CLI reads on, for a command it left in the background: then nothing may follow it
        // for a long while, and the person reads it meanwhile.
        if turn.apart {
            let said = progress.apart(live.is_some_and(Steering::reads_on));
            if !said.is_empty() {
                if !pending_did.is_empty() {
                    heard(Heard::Did(std::mem::take(&mut pending_did)));
                }
                said.into_iter().for_each(|a| heard(Heard::Said(a)));
                said_apart = true;
            }
        }
        // Flush immediately when no additional bytes are already buffered (0ms live latency) or when batch hits cap.
        if !pending_did.is_empty() && (reader.buffer().is_empty() || pending_did.len() >= MAX_STEP_BATCH) {
            heard(Heard::Did(std::mem::take(&mut pending_did)));
        }
        if let Some(l) = progress.limits.take() {
            heard(Heard::Limits(l));
        }
        if let Some(u) = progress.usage.take() {
            heard(Heard::Usage(u));
        }
    }
    pending_did.extend(progress.rest());
    remember_tasks(progress.session.as_deref().or(turn.session), std::mem::take(&mut progress.tasks));
    if !pending_did.is_empty() {
        heard(Heard::Did(pending_did));
    }
    if let Some(l) = live {
        l.close();
    }
    drop((answers_to, door));
    if let Some(t) = stdin_task {
        let _ = t.await;
    }
    let status = child.wait().await.map_err(|e| format!("{} stopped unexpectedly: {e}.", row.name))?;
    running.ended();
    let complaints = strip_ansi(&complaints.await.unwrap_or_default());
    crate::log_debug!("providers", "turn finished: provider={} exit={:?} elapsed_ms={}", turn.provider.as_str(), status.code(), started.elapsed().as_millis());
    if let Some(err) = progress.error {
        return Err(format!("{} could not finish its turn: {}", row.name, clip_end(&err)));
    }
    let answers: Vec<String> = progress.answers.iter().filter(|a| progress.untold(a)).cloned().collect();
    // With its answers told apart, the reply is the one not told yet; with all of them told, it is nothing more.
    if turn.apart && (said_apart || !progress.answers.is_empty()) {
        return Ok(Reply { text: answers.join("\n\n"), answers, session: progress.session, speed: None });
    }
    match progress.text {
        Some(text) if !text.trim().is_empty() && progress.untold(&text) => {
            Ok(Reply { text: text.trim().to_owned(), answers, session: progress.session, speed: None })
        }
        // Its status said what it had to say.
        _ if progress.status_was_told() || (allow_empty_reply && status.success()) => {
            Ok(Reply { text: String::new(), answers: Vec::new(), session: progress.session, speed: None })
        }
        _ if status.success() => Err(format!("{} ended its turn without an answer.", row.name)),
        _ => Err(format!("{} could not run: {}", row.name, clip_end(&complaints))),
    }
}

async fn run_acp_turn(
    paths: &Paths,
    program: &Path,
    turn: Turn<'_>,
    allow_empty_reply: bool,
    mut heard: impl FnMut(Heard),
    started: std::time::Instant,
) -> Result<Reply, String> {
    let row = cli(turn.provider);
    if turn.provider == ProviderId::Antigravity {
        check_antigravity_version(paths, program).await?;
    }
    // A model of this computer's is served for the turn, and kept running until it ends (`local.rs`).
    let lease = match crate::local::named(turn.model).filter(|_| turn.provider == ProviderId::OpenCode) {
        Some(id) => Some(crate::local::shared().ok_or("Local models are not set up.")?.lease(id, |n: &str| heard(Heard::Doing(n.to_owned()))).await?),
        None => None,
    };
    // An OpenCode turn on a Mac that is not on Full access runs in a sandbox made for it, which lasts as long as the turn.
    let sandbox = match turn.sandbox.filter(|_| crate::sandbox::applies(turn.provider, turn.access)) {
        Some(bounds) => {
            let confined = crate::sandbox::Turn {
                program,
                access: turn.access,
                folder: turn.folder,
                extra_folders: turn.extra_folders,
                model_port: lease.as_ref().map(|l| l.port),
                bridge_port: turn.bridge.map(|b| b.port),
            };
            let sb = crate::sandbox::Sandbox::new(bounds, &confined, &home())?;
            sandbox_starts(Path::new(crate::sandbox::PROGRAM), sb.arguments(Path::new("/usr/bin/true"))).await?;
            Some(sb)
        }
        None => None,
    };
    let mut reply = Err(String::new());
    for attempt in 0..2 {
        let (acp_args, mut launch) = acp_launch(&turn, allow_empty_reply);
        launch.local = lease.as_ref();
        let mut cmd = match &sandbox {
            Some(sb) => {
                let mut c = paths.command(Path::new(crate::sandbox::PROGRAM));
                c.args(sb.arguments(program)).env("OPENCODE_DISABLE_AUTOUPDATE", "1").env("TMPDIR", sb.tmp());
                c
            }
            None => turn_command(paths, program, turn.provider),
        };
        cmd.args(acp_args)
            .current_dir(turn.folder)
            .stdin(Stdio::piped())
            .env_remove(crate::mcp::ENV_PORT)
            .env_remove(crate::mcp::ENV_TOKEN)
            .env_remove(crate::mcp::ENV_TOOLS)
            .env_remove(crate::mcp::ENV_COMPUTER_PORT)
            .env_remove(crate::mcp::ENV_COMPUTER_TOKEN)
            .env_remove(crate::ask::ENV);
        if let Some(bounds) = turn.sandbox.filter(|_| crate::sandbox::private(turn.provider, turn.model)) {
            cmd.envs(crate::sandbox::private_folders(bounds.data, &home())?);
        }
        // A sandboxed turn on a local model is handed no keys or tokens from the engine's environment: it signs in nowhere.
        if sandbox.is_some() && lease.is_some() {
            for name in crate::sandbox::secret_variables() {
                cmd.env_remove(name);
            }
        }
        if turn.provider == ProviderId::OpenCode {
            let own = std::env::var(OPENCODE_CONFIG_CONTENT).ok();
            if let Some(cfg) = opencode_config(&turn, OPENCODE_V1.load(Ordering::Relaxed), own.as_deref(), lease.as_ref())? {
                cmd.env(OPENCODE_CONFIG_CONTENT, cfg);
            }
            // On a local model OpenCode asks nothing of anyone: not even the list of models it would otherwise fetch.
            if lease.is_some() {
                cmd.env("OPENCODE_DISABLE_MODELS_FETCH", "1");
            }
        }
        #[cfg(unix)]
        cmd.process_group(0);
        let child = cmd.spawn().map_err(|e| format!("{} could not be started: {e}.", row.name))?;
        let mut emitted = false;
        reply = acp::run_child(child, launch, |ev| {
            if matches!(ev, Heard::Did(_) | Heard::Said(_) | Heard::Stream(_) | Heard::Asks(_)) {
                emitted = true;
            }
            heard(ev);
        })
        .await;
        if attempt == 0 && !emitted && reply.as_ref().is_err_and(|e| is_retryable_acp_startup_error(e)) {
            tokio::time::sleep(Duration::from_millis(500)).await;
            continue;
        }
        break;
    }
    // What the model's server said of its speed is read before the server is let go.
    let speed = lease.as_ref().and_then(crate::local::Lease::speed);
    drop((lease, sandbox));
    if let Ok(done) = &mut reply {
        done.speed = speed;
    }
    crate::log_debug!("providers", "acp turn finished: provider={} ok={} elapsed_ms={}", turn.provider.as_str(), reply.is_ok(), started.elapsed().as_millis());
    reply
}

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
    let row = cli(provider);
    let program = paths.find(row.cli).ok_or_else(|| format!("{} is not installed on this computer.", row.name))?;
    if !folder.is_dir() {
        return Err(format!("The folder {} is not there.", folder.display()));
    }
    let base = |prompt, access, sandbox| Turn {
        provider,
        model,
        effort,
        fast: false,
        access,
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
    match row.compact {
        CompactKind::SlashCompact => {
            let mut usage = None;
            let reply = tokio::time::timeout(
                COMPACT_TIMEOUT,
                Box::pin(run_inner(paths, base("/compact", access, None), true, |ev| {
                    if let Heard::Usage(u) = ev {
                        usage = Some(u);
                    }
                })),
            )
            .await
            .map_err(|_| format!("{} took too long to compact.", row.name))?
            .map_err(|e| format!("{} could not compact: {}", row.name, clip_end(&e)))?;
            Ok(CompactReply { session: reply.session.or_else(|| Some(session.to_owned())), usage, handoff: None })
        }
        CompactKind::CodexAppServer => compact_codex(paths, &program, folder, session).await,
        CompactKind::Summarize => {
            // Neither Antigravity nor OpenCode takes `/compact` in a headless turn: summarize the current session
            // read-only and start a clean session carrying that summary forward on the next turn.
            let prompt = "Summarize this conversation compactly so a fresh session can continue seamlessly: list the goal, key decisions, files changed, and any open work. Be concise and factual. Do not edit files or run commands.";
            let reply = Box::pin(run(paths, base(prompt, Access::Read, sandbox), |_| {})).await?;
            Ok(CompactReply {
                session: None,
                usage: Some(TurnUsage { context_tokens: (reply.text.chars().count() as u64 / 4).max(1), cached_tokens: 0, context_window: None }),
                handoff: Some(reply.text),
            })
        }
    }
}

async fn compact_codex(paths: &Paths, program: &Path, folder: &Path, session: &str) -> Result<CompactReply, String> {
    let client = json!({"name": "umbratic", "title": "Umbratic", "version": env!("CARGO_PKG_VERSION")});
    let mut cmd = paths.command(program);
    cmd.args(["app-server"]).current_dir(folder).stdin(Stdio::piped()).stderr(Stdio::null());
    #[cfg(unix)]
    cmd.process_group(0);
    let mut child = cmd.spawn().map_err(|e| format!("Codex could not start compaction: {e}."))?;
    let running = Running::of(&child);
    let (Some(mut stdin), Some(stdout)) = (child.stdin.take(), child.stdout.take()) else { return Err("Codex could not open compaction channel.".to_owned()) };
    let mut lines = BufReader::new(stdout).lines();
    let reqs = [
        json!({"method": "initialize", "id": 0, "params": {"clientInfo": client}}),
        json!({"method": "initialized", "params": {}}),
        json!({"method": "thread/resume", "id": 1, "params": {"threadId": session}}),
        json!({"method": "thread/compact/start", "id": 2, "params": {"threadId": session}}),
    ];
    let talk = async {
        for req in &reqs {
            stdin.write_all(format!("{req}\n").as_bytes()).await.map_err(|e| e.to_string())?;
            if let Some(id) = req.get("id").filter(|v| !v.is_null()) {
                loop {
                    let line = lines.next_line().await.map_err(|e| e.to_string())?.ok_or_else(|| "Codex closed before compacting.".to_owned())?;
                    let Ok(reply) = serde_json::from_str::<Value>(&line) else { continue };
                    if reply.get("id") == Some(id) {
                        if let Some(err) = reply.get("error").filter(|v| !v.is_null()) {
                            return Err(format!("Codex could not compact: {}", err["message"].as_str().unwrap_or("compaction failed")));
                        }
                        break;
                    }
                }
            }
        }
        // Wait for compaction turn completion notification.
        while let Some(line) = lines.next_line().await.map_err(|e| e.to_string())? {
            let Ok(msg) = serde_json::from_str::<Value>(&line) else { continue };
            match msg["method"].as_str().unwrap_or_default() {
                "turn/completed" => break,
                "item/completed" if msg["params"]["item"]["type"] == "contextCompaction" => break,
                "error" | "turn/failed" => {
                    let t = msg["params"]["error"]["message"].as_str().or(msg["params"]["message"].as_str()).unwrap_or("compaction failed");
                    return Err(format!("Codex could not compact: {t}"));
                }
                _ => {}
            }
        }
        Ok::<(), String>(())
    };
    let res = tokio::time::timeout(COMPACT_TIMEOUT, talk).await.map_err(|_| "Codex took too long to compact.".to_owned())?;
    drop((stdin, running));
    res?;
    Ok(CompactReply { session: Some(session.to_owned()), usage: None, handoff: None })
}
