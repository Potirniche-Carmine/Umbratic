//! Runs a shell command from a fenced code block in a channel's folder, streaming its output and accepting input on
//! stdin until it exits or is stopped. Not a terminal emulator: ANSI codes are stripped before output is emitted.

use std::collections::HashMap;
use std::path::Path;
use std::process::Stdio;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use serde_json::{json, Value};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWriteExt};
use tokio::process::Command;
use tokio::sync::{mpsc, oneshot};

use crate::providers::strip_ansi;

/// Maximum bytes read per stdout/stderr chunk before stripping ANSI codes and emitting.
const CHUNK_BYTES: usize = 8 * 1024;
/// Maximum output bytes kept per running shell in the engine's book-keeping.
pub const MAX_OUTPUT_BYTES: usize = 200 * 1024;

struct Running {
    pid: Option<u32>,
    stdin: mpsc::UnboundedSender<String>,
    kill: Option<oneshot::Sender<()>>,
}

#[derive(Default)]
struct State {
    next_id: u64,
    running: HashMap<String, Running>,
}

#[derive(Clone, Default)]
pub struct Shells {
    state: Arc<Mutex<State>>,
}

impl Shells {
    /// Starts `command` in `cwd` using the user's shell (`$SHELL -lc`, fallback `/bin/sh` on Unix; PowerShell or
    /// `cmd /C` on Windows). Calls `emit` with `{"id", "output"}` chunks and a final `{"id", "exit"}` value.
    pub fn run<F>(&self, cwd: &Path, command: &str, lang: Option<&str>, emit: F) -> Result<String, String>
    where
        F: Fn(Value) + Send + Sync + 'static,
    {
        if !cwd.is_dir() {
            return Err(format!("Folder does not exist: {}", cwd.display()));
        }
        let mut cmd = build_command(cwd, command, lang);
        cmd.stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped()).kill_on_drop(true);
        #[cfg(unix)]
        cmd.process_group(0);

        let mut child = cmd.spawn().map_err(|err| format!("Could not start command: {err}"))?;
        let pid = child.id();
        let stdin_pipe = child.stdin.take();
        let stdout_pipe = child.stdout.take();
        let stderr_pipe = child.stderr.take();

        let (stdin_tx, mut stdin_rx) = mpsc::unbounded_channel::<String>();
        let (kill_tx, mut kill_rx) = oneshot::channel::<()>();

        let id = {
            let mut state = self.state.lock().unwrap_or_else(|p| p.into_inner());
            state.next_id += 1;
            let id = format!("sh-{}", state.next_id);
            state.running.insert(id.clone(), Running { pid, stdin: stdin_tx, kill: Some(kill_tx) });
            id
        };

        let emit = Arc::new(emit);
        let state_ref = Arc::clone(&self.state);
        let run_id = id.clone();

        tokio::spawn(async move {
            if let Some(mut pipe) = stdin_pipe {
                tokio::spawn(async move {
                    while let Some(chunk) = stdin_rx.recv().await {
                        if pipe.write_all(chunk.as_bytes()).await.is_err() {
                            break;
                        }
                        if pipe.flush().await.is_err() {
                            break;
                        }
                    }
                });
            }

            let out_task = stdout_pipe.map(|pipe| {
                let emit = Arc::clone(&emit);
                let id = run_id.clone();
                tokio::spawn(async move { pump(pipe, id, emit).await })
            });
            let err_task = stderr_pipe.map(|pipe| {
                let emit = Arc::clone(&emit);
                let id = run_id.clone();
                tokio::spawn(async move { pump(pipe, id, emit).await })
            });

            let (exit_code, forced) = tokio::select! {
                status = child.wait() => (status.ok().and_then(|s| s.code()), false),
                _ = &mut kill_rx => {
                    terminate_process_group(pid, false);
                    match tokio::time::timeout(Duration::from_millis(300), child.wait()).await {
                        Ok(status) => (status.ok().and_then(|s| s.code()), false),
                        Err(_) => {
                            terminate_process_group(pid, true);
                            let _ = child.start_kill();
                            let code = tokio::time::timeout(Duration::from_millis(500), child.wait())
                                .await
                                .ok()
                                .and_then(Result::ok)
                                .and_then(|s| s.code());
                            (code, true)
                        }
                    }
                }
            };

            // Kill any leftover processes in the group before removing the run so nothing started by the
            // command outlives it, and so inherited stdout/stderr pipes close before draining below.
            if !forced {
                cleanup_process_group(pid, Duration::from_millis(300)).await;
            }

            // Drain stdout/stderr concurrently, aborting and awaiting any reader whose pipe stays open
            // (e.g. a process that escaped the group with setsid), so `exit` is always the final event.
            tokio::join!(drain_reader(out_task), drain_reader(err_task));

            state_ref.lock().unwrap_or_else(|p| p.into_inner()).running.remove(&run_id);
            emit(json!({"id": run_id, "exit": exit_code}));
        });

        Ok(id)
    }

    /// Writes `text` to the stdin of a running shell command.
    pub fn write(&self, id: &str, text: &str) -> Result<(), String> {
        let sender = {
            let state = self.state.lock().unwrap_or_else(|p| p.into_inner());
            state.running.get(id).map(|entry| entry.stdin.clone())
        };
        let Some(sender) = sender else {
            return Err("That command is no longer running.".to_owned());
        };
        sender.send(text.to_owned()).map_err(|_| "That command is no longer running.".to_owned())
    }

    /// Stops a running shell command and its child process group. No-op if it already exited.
    pub fn stop(&self, id: &str) {
        let (pid, kill) = {
            let mut state = self.state.lock().unwrap_or_else(|p| p.into_inner());
            let Some(entry) = state.running.get_mut(id) else {
                return;
            };
            (entry.pid, entry.kill.take())
        };
        if let Some(tx) = kill {
            // If the shell already exited and kill_rx was dropped during post-exit cleanup,
            // escalate to SIGKILL immediately so Stop still cuts off lingering children.
            if tx.send(()).is_err() {
                terminate_process_group(pid, true);
            }
        } else {
            terminate_process_group(pid, true);
        }
    }

    /// Kills all running shell commands immediately on engine shutdown.
    pub fn shutdown(&self) {
        let entries: Vec<Running> = {
            let mut state = self.state.lock().unwrap_or_else(|p| p.into_inner());
            state.running.drain().map(|(_, entry)| entry).collect()
        };
        for entry in entries {
            terminate_process_group(entry.pid, true);
            if let Some(tx) = entry.kill {
                let _ = tx.send(());
            }
        }
    }
}

fn build_command(cwd: &Path, command: &str, lang: Option<&str>) -> Command {
    #[cfg(unix)]
    {
        let _ = lang;
        let shell = std::env::var("SHELL").ok().filter(|s| !s.trim().is_empty()).unwrap_or_else(|| "/bin/sh".to_owned());
        let mut cmd = Command::new(shell);
        cmd.arg("-lc").arg(command).current_dir(cwd);
        cmd
    }
    #[cfg(windows)]
    {
        let is_cmd = matches!(lang.map(|l| l.to_ascii_lowercase()).as_deref(), Some("cmd" | "bat"));
        if is_cmd {
            let mut cmd = Command::new("cmd");
            cmd.arg("/C").arg(command).current_dir(cwd);
            cmd
        } else {
            let mut cmd = Command::new("powershell");
            cmd.args(["-NoProfile", "-Command", command]).current_dir(cwd);
            cmd
        }
    }
}

async fn cleanup_process_group(pid: Option<u32>, wait: Duration) {
    #[cfg(unix)]
    {
        if !process_group_alive(pid) {
            return;
        }
        terminate_process_group(pid, false);
        let deadline = tokio::time::Instant::now() + wait;
        while process_group_alive(pid) && tokio::time::Instant::now() < deadline {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        if process_group_alive(pid) {
            terminate_process_group(pid, true);
        }
    }
    #[cfg(windows)]
    {
        let _ = wait;
        terminate_process_group(pid, true);
    }
}

async fn drain_reader(task: Option<tokio::task::JoinHandle<()>>) {
    let Some(mut task) = task else { return };
    if tokio::time::timeout(Duration::from_millis(250), &mut task).await.is_err() {
        task.abort();
        let _ = task.await;
    }
}

fn process_group_alive(pid: Option<u32>) -> bool {
    let Some(pid) = pid else { return false };
    #[cfg(unix)]
    {
        // SAFETY: kill(-pgid, 0) checks whether any process remains in the group without sending a signal.
        unsafe { libc::kill(-(pid as i32), 0) == 0 }
    }
    #[cfg(not(unix))]
    {
        let _ = pid;
        false
    }
}

fn terminate_process_group(pid: Option<u32>, force: bool) {
    let Some(pid) = pid else { return };
    #[cfg(unix)]
    {
        let signal = if force { libc::SIGKILL } else { libc::SIGTERM };
        // SAFETY: kill(-pgid, sig) targets the process group created via process_group(0).
        unsafe {
            libc::kill(-(pid as i32), signal);
        }
    }
    #[cfg(windows)]
    {
        let _ = force;
        let _ = std::process::Command::new("taskkill")
            .args(["/F", "/T", "/PID", &pid.to_string()])
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn();
    }
}

async fn pump<R: AsyncRead + Unpin>(mut reader: R, id: String, emit: Arc<dyn Fn(Value) + Send + Sync + 'static>) {
    let mut buf = [0u8; CHUNK_BYTES];
    let mut pending = Vec::<u8>::new();
    loop {
        match reader.read(&mut buf).await {
            Ok(0) | Err(_) => break,
            Ok(n) => {
                pending.extend_from_slice(&buf[..n]);
                let valid_len = match std::str::from_utf8(&pending) {
                    Ok(_) => pending.len(),
                    Err(err) => err.valid_up_to(),
                };
                if valid_len == 0 {
                    // Wait for more bytes to complete a multi-byte UTF-8 sequence unless buffer is too large.
                    if pending.len() > 64 {
                        let lossy = String::from_utf8_lossy(&pending).into_owned();
                        pending.clear();
                        let clean = normalize_output(&lossy);
                        if !clean.is_empty() {
                            emit(json!({"id": id, "output": clean}));
                        }
                    }
                    continue;
                }
                let text = std::str::from_utf8(&pending[..valid_len]).unwrap_or_default().to_owned();
                pending.drain(..valid_len);
                let clean = normalize_output(&text);
                if !clean.is_empty() {
                    emit(json!({"id": id, "output": clean}));
                }
            }
        }
    }
    if !pending.is_empty() {
        let lossy = String::from_utf8_lossy(&pending).into_owned();
        let clean = normalize_output(&lossy);
        if !clean.is_empty() {
            emit(json!({"id": id, "output": clean}));
        }
    }
}

fn normalize_output(text: &str) -> String {
    let stripped = strip_ansi(text);
    if stripped.contains('\r') {
        stripped.replace("\r\n", "\n").replace('\r', "\n")
    } else {
        stripped
    }
}

/// Keeps the trailing `max_bytes` of `text`, aligned on a UTF-8 char boundary.
pub fn cap_tail(text: &str, max_bytes: usize) -> &str {
    if text.len() <= max_bytes {
        return text;
    }
    let mut start = text.len() - max_bytes;
    while !text.is_char_boundary(start) {
        start += 1;
    }
    &text[start..]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(unix)]
    #[tokio::test]
    async fn run_write_and_exit() {
        let dir = tempfile::tempdir().unwrap();
        let shells = Shells::default();
        let (tx, mut rx) = mpsc::unbounded_channel::<Value>();
        let id = shells
            .run(dir.path(), "read x; echo got:$x", Some("sh"), move |val| {
                let _ = tx.send(val);
            })
            .unwrap();

        shells.write(&id, "hello\n").unwrap();

        let mut output = String::new();
        let mut exit = None;
        let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
        while tokio::time::Instant::now() < deadline {
            match tokio::time::timeout(Duration::from_millis(200), rx.recv()).await {
                Ok(Some(val)) => {
                    assert_eq!(val["id"].as_str(), Some(id.as_str()));
                    if let Some(chunk) = val["output"].as_str() {
                        output.push_str(chunk);
                    }
                    if val.get("exit").is_some() {
                        exit = val["exit"].as_i64();
                        break;
                    }
                }
                Ok(None) => break,
                Err(_) => continue,
            }
        }
        assert!(output.contains("got:hello"), "unexpected output: {output:?}");
        assert_eq!(exit, Some(0));
    }

    #[tokio::test]
    async fn stop_terminates_running_shell() {
        let dir = tempfile::tempdir().unwrap();
        let shells = Shells::default();
        let (tx, mut rx) = mpsc::unbounded_channel::<Value>();
        let id = shells
            .run(dir.path(), "sleep 30", Some("sh"), move |val| {
                let _ = tx.send(val);
            })
            .unwrap();

        tokio::time::sleep(Duration::from_millis(100)).await;
        shells.stop(&id);

        let mut got_exit = false;
        let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
        while tokio::time::Instant::now() < deadline {
            match tokio::time::timeout(Duration::from_millis(200), rx.recv()).await {
                Ok(Some(val)) => {
                    if val.get("exit").is_some() {
                        got_exit = true;
                        break;
                    }
                }
                Ok(None) => break,
                Err(_) => continue,
            }
        }
        assert!(got_exit, "expected exit event after stop");
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn stop_kills_background_grandchild() {
        let dir = tempfile::tempdir().unwrap();
        let shells = Shells::default();
        let (tx, mut rx) = mpsc::unbounded_channel::<Value>();
        let id = shells
            .run(dir.path(), "sleep 100 & echo GC:$!; wait", Some("sh"), move |val| {
                let _ = tx.send(val);
            })
            .unwrap();

        let mut output = String::new();
        let mut grandchild_pid: Option<i32> = None;
        let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
        while tokio::time::Instant::now() < deadline && grandchild_pid.is_none() {
            if let Ok(Some(val)) = tokio::time::timeout(Duration::from_millis(200), rx.recv()).await {
                if let Some(chunk) = val["output"].as_str() {
                    output.push_str(chunk);
                    if let Some(rest) = output.split("GC:").nth(1) {
                        let digits: String = rest.chars().take_while(|c| c.is_ascii_digit()).collect();
                        if !digits.is_empty() && rest.len() > digits.len() {
                            grandchild_pid = digits.parse::<i32>().ok();
                        }
                    }
                }
            }
        }
        let gc = grandchild_pid.expect("expected grandchild pid in output");
        shells.stop(&id);

        let mut got_exit = false;
        let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
        while tokio::time::Instant::now() < deadline {
            if let Ok(Some(val)) = tokio::time::timeout(Duration::from_millis(200), rx.recv()).await {
                if val.get("exit").is_some() {
                    got_exit = true;
                    break;
                }
            }
        }
        assert!(got_exit, "expected exit event after stop");

        // Wait briefly for the kernel to reap (or mark zombie) the killed grandchild.
        assert_process_gone(gc).await;
    }

    #[cfg(unix)]
    fn is_process_alive(pid: i32) -> bool {
        // SAFETY: kill(pid, 0) probes existence only.
        if unsafe { libc::kill(pid, 0) } != 0 {
            return false;
        }
        // In containers/sandboxes where PID 1 does not promptly reap reparented children,
        // a killed process sits in state 'Z' (zombie) even though it is no longer running.
        #[cfg(target_os = "linux")]
        if let Ok(stat) = std::fs::read_to_string(format!("/proc/{pid}/stat")) {
            if let Some(after) = stat.rsplit_once(')') {
                let state = after.1.trim_start().chars().next();
                if matches!(state, Some('Z' | 'X' | 'x')) {
                    return false;
                }
            }
        }
        true
    }

    #[cfg(unix)]
    async fn assert_process_gone(pid: i32) {
        let mut alive = true;
        let reap_deadline = tokio::time::Instant::now() + Duration::from_secs(2);
        while tokio::time::Instant::now() < reap_deadline {
            if !is_process_alive(pid) {
                alive = false;
                break;
            }
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
        assert!(!alive, "expected background process {pid} to be gone");
    }

    #[cfg(unix)]
    async fn collect_events(rx: &mut mpsc::UnboundedReceiver<Value>, timeout: Duration) -> Vec<Value> {
        let mut events = Vec::new();
        let deadline = tokio::time::Instant::now() + timeout;
        while tokio::time::Instant::now() < deadline {
            match tokio::time::timeout(Duration::from_millis(150), rx.recv()).await {
                Ok(Some(val)) => {
                    let is_exit = val.get("exit").is_some();
                    events.push(val);
                    if is_exit {
                        break;
                    }
                }
                Ok(None) => break,
                Err(_) => continue,
            }
        }
        // Keep draining briefly after exit to catch any stray post-exit output event.
        while let Ok(Some(val)) = tokio::time::timeout(Duration::from_millis(300), rx.recv()).await {
            events.push(val);
        }
        events
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn exit_kills_background_child_and_exit_is_last() {
        let dir = tempfile::tempdir().unwrap();
        let pid_file = dir.path().join("bg.pid");
        let cmd = format!(
            "(sleep 30; echo late) & echo $! > {}; echo first",
            pid_file.display()
        );
        let shells = Shells::default();
        let (tx, mut rx) = mpsc::unbounded_channel::<Value>();
        let id = shells
            .run(dir.path(), &cmd, Some("sh"), move |val| {
                let _ = tx.send(val);
            })
            .unwrap();

        let events = collect_events(&mut rx, Duration::from_secs(5)).await;
        assert!(!events.is_empty(), "expected events");
        for ev in &events {
            assert_eq!(ev["id"].as_str(), Some(id.as_str()));
        }
        assert!(
            events.last().unwrap().get("exit").is_some(),
            "expected exit to be the last event, got: {events:?}"
        );
        let exit_count = events.iter().filter(|e| e.get("exit").is_some()).count();
        assert_eq!(exit_count, 1, "expected exactly one exit event, got: {events:?}");

        let output: String = events.iter().filter_map(|e| e["output"].as_str()).collect();
        assert!(output.contains("first"), "expected 'first' in output: {output:?}");
        assert!(!output.contains("late"), "unexpected 'late' in output: {output:?}");

        let bg_pid: i32 = std::fs::read_to_string(&pid_file)
            .expect("expected bg.pid file")
            .trim()
            .parse()
            .expect("expected numeric pid in bg.pid");
        assert_process_gone(bg_pid).await;
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn no_output_after_exit() {
        let dir = tempfile::tempdir().unwrap();
        let shells = Shells::default();
        let (tx, mut rx) = mpsc::unbounded_channel::<Value>();
        let id = shells
            .run(
                dir.path(),
                "echo one; echo two >&2; (sleep 30; echo late) & echo three",
                Some("sh"),
                move |val| {
                    let _ = tx.send(val);
                },
            )
            .unwrap();

        let events = collect_events(&mut rx, Duration::from_secs(5)).await;
        let exit_pos = events
            .iter()
            .position(|e| e.get("exit").is_some())
            .expect("expected exit event");
        assert_eq!(exit_pos, events.len() - 1, "output arrived after exit: {events:?}");
        for ev in &events {
            assert_eq!(ev["id"].as_str(), Some(id.as_str()));
        }
        let output: String = events.iter().filter_map(|e| e["output"].as_str()).collect();
        assert!(output.contains("one") && output.contains("two") && output.contains("three"), "missing output: {output:?}");
        assert!(!output.contains("late"), "unexpected 'late' in output: {output:?}");
    }
}
