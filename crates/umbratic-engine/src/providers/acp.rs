//! Shared Agent Client Protocol (ACP v1) client for CLIs that speak JSON-RPC 2.0 over stdio
//! (`agy acp`, `grok agent --no-leader stdio`, `opencode acp`).
//!
//! One process runs per turn: `initialize`, then `session/new` or `session/resume` (or `session/load`, ignoring
//! replayed history), then optional `session/set_mode` / `session/set_config_option`, then `session/prompt`.
//! Streamed `session/update` notifications and `session/request_permission` requests are translated into the same
//! `Heard` events and `Reply` that every turn already uses, so nothing above `providers::run` changes.

use std::collections::HashMap;
use std::future::Future;
use std::path::Path;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use serde_json::{json, Map, Value};
use tokio::io::{AsyncBufReadExt, AsyncRead, AsyncWriteExt, BufReader};
use tokio::sync::{mpsc, oneshot};

use crate::model::{Access, MessageImage, StepAct};
use crate::providers::{
    act_of, additive_usage, bridge_binary, clip, clip_end, encode_image, gist, given, hands_out_work, may_show, named_act, picture_path, pictures_in,
    read_stderr_tail, remember_tasks, remembered_tasks, strip_ansi, text_of, todos, u64_of, whole, Asked, BridgeEnv, ComputerEnv, Did, Doing, Heard, McpCommand,
    Progress, Reply, Running, Seen, BROWSER_MCP_NAME, COMPUTER_MCP_NAME, MAX_STEP_BATCH, STDOUT_BUF_BYTES, UMBRATIC_MCP_NAME,
};

/// How long `initialize`, `session/new`, `session/resume`, `session/load` and config calls may take.
const SETUP_TIMEOUT: Duration = Duration::from_secs(60);
/// How long a dropped turn lets `session/cancel` flush and the CLI exit cleanly before killing its process group.
const CANCEL_GRACE: Duration = Duration::from_millis(200);
/// How often one turn is told to go on after something it was not allowed ended it.
const MAX_GO_ON: usize = 20;

/// What differs between CLIs when running a turn over ACP.
pub(super) struct Launch<'a> {
    pub name: &'static str,
    pub folder: &'a Path,
    pub extra_folders: &'a [String],
    pub session: Option<&'a str>,
    pub prompt: &'a str,
    pub system: Option<&'a str>,
    pub images: &'a [MessageImage],
    pub access: Access,
    pub model: Option<String>,
    pub effort: Option<String>,
    /// Ordered preference of ACP mode IDs to select when the CLI advertises modes (e.g. `["auto", "default"]`).
    pub mode_candidates: Vec<&'static str>,
    /// Vendor `_meta` fields merged into `session/new` / `session/resume` / `session/load`.
    pub session_meta: Option<Map<String, Value>>,
    pub browser: Option<&'a McpCommand>,
    pub computer: Option<ComputerEnv<'a>>,
    pub bridge: Option<BridgeEnv<'a>>,
    pub asks: bool,
    /// Whether the CLI runs terminal commands inside an OS sandbox (`agy acp --sandbox`), so routine non-escalated
    /// commands in `Access::Auto` can be approved without prompting on every shell invocation.
    pub sandboxed_commands: bool,
    /// Allows an empty reply text (used for `/compact`).
    pub allow_empty_reply: bool,
    /// Optional local model lease for live generation speed telemetry.
    pub local: Option<&'a crate::local::Lease>,
}

#[derive(Default, Debug)]
struct Capabilities {
    load_session: bool,
    resume_session: bool,
    additional_directories: bool,
    system_prompt_append: bool,
    prompt_image: bool,
}

impl Capabilities {
    fn from_init(result: &Value) -> Self {
        let caps = &result["agentCapabilities"];
        let sess = &caps["sessionCapabilities"];
        let prompt = &caps["promptCapabilities"];
        Self {
            load_session: caps["loadSession"].as_bool().unwrap_or(false),
            resume_session: sess.get("resume").is_some_and(|v| !v.is_null() && v.as_bool() != Some(false)),
            additional_directories: sess.get("additionalDirectories").is_some_and(|v| !v.is_null() && v.as_bool() != Some(false)),
            system_prompt_append: sess.get("systemPrompt").is_some_and(|v| !v.is_null() && v.as_bool() != Some(false)),
            prompt_image: prompt["image"].as_bool().unwrap_or(false),
        }
    }
}

/// Shared cancellation state so dropping an in-flight turn future immediately sends `session/cancel` and
/// `cancelled` outcomes for any pending permission requests before terminating the child process.
#[derive(Default)]
struct CancelState {
    session_id: Option<String>,
    pending_permissions: Vec<Value>,
    finished: bool,
}

struct CancelGuard {
    state: Arc<Mutex<CancelState>>,
    write_tx: mpsc::UnboundedSender<String>,
    child: Option<tokio::process::Child>,
    running: Option<Running>,
}

impl CancelGuard {
    fn new(
        state: Arc<Mutex<CancelState>>,
        write_tx: mpsc::UnboundedSender<String>,
        child: tokio::process::Child,
        running: Running,
    ) -> Self {
        Self { state, write_tx, child: Some(child), running: Some(running) }
    }

    fn finish(mut self) -> (tokio::process::Child, Running) {
        self.state.lock().unwrap_or_else(|p| p.into_inner()).finished = true;
        (self.child.take().expect("child present"), self.running.take().expect("running present"))
    }
}

impl Drop for CancelGuard {
    fn drop(&mut self) {
        let mut state = self.state.lock().unwrap_or_else(|p| p.into_inner());
        if state.finished {
            return;
        }
        state.finished = true;
        for id in state.pending_permissions.drain(..) {
            let reply = json!({
                "jsonrpc": "2.0",
                "id": id,
                "result": {"outcome": {"outcome": "cancelled"}}
            });
            let _ = self.write_tx.send(format!("{reply}\n"));
        }
        if let Some(sid) = state.session_id.take() {
            let cancel = json!({
                "jsonrpc": "2.0",
                "method": "session/cancel",
                "params": {"sessionId": sid}
            });
            let _ = self.write_tx.send(format!("{cancel}\n"));
        }
        drop(state);
        let child = self.child.take();
        let running = self.running.take();
        if child.is_some() || running.is_some() {
            // Give the writer task and CLI a brief window to receive `session/cancel` and cancelled permission
            // outcomes before `kill_on_drop` / `Running::drop` kills the process group.
            if let Ok(handle) = tokio::runtime::Handle::try_current() {
                handle.spawn(async move {
                    tokio::time::sleep(CANCEL_GRACE).await;
                    drop(running);
                    drop(child);
                });
            }
        }
    }
}

/// Tracks metadata for an active ACP tool call across `tool_call`, `session/request_permission`, and `tool_call_update`.
#[derive(Default, Clone)]
struct ToolState {
    title: String,
    name: String,
    kind: String,
    raw_input: Value,
    locations: Vec<String>,
    logged: bool,
    is_command: bool,
    is_background: bool,
    within: Option<String>,
    act: Option<StepAct>,
}

/// One pending permission request waiting on the person's Allow / Don't allow click.
struct PendingPermission {
    rpc_id: Value,
    options: Vec<Value>,
    rx: oneshot::Receiver<bool>,
    /// What it is for, should the answer be no.
    what: String,
}

/// Runs one ACP turn against an already-spawned child process (`providers.rs` owns `Command::new`).
pub(super) async fn run_child(
    mut child: tokio::process::Child,
    launch: Launch<'_>,
    heard: impl FnMut(Heard),
) -> Result<Reply, String> {
    let running = Running::of(&child);
    let stdin = child.stdin.take().ok_or_else(|| format!("{} stdin was not piped.", launch.name))?;
    let stdout = child.stdout.take().ok_or_else(|| format!("{} stdout was not piped.", launch.name))?;
    let complaints = tokio::spawn(read_stderr_tail(child.stderr.take().expect("stderr is piped")));

    let state = Arc::new(Mutex::new(CancelState::default()));
    let (write_tx, mut write_rx) = mpsc::unbounded_channel::<String>();
    let stdin_task = tokio::spawn(async move {
        let mut stdin = stdin;
        while let Some(line) = write_rx.recv().await {
            if stdin.write_all(line.as_bytes()).await.is_err() || stdin.flush().await.is_err() {
                break;
            }
        }
        let _ = stdin.shutdown().await;
    });

    let guard = CancelGuard::new(Arc::clone(&state), write_tx.clone(), child, running);
    let outcome = run_io(stdout, write_tx, state, &launch, heard).await;
    let (mut child, running) = guard.finish();
    let _ = stdin_task.await;

    // Close stdin cleanly and give the ACP server a short moment to exit on EOF before stopping its process group.
    let status = match tokio::time::timeout(Duration::from_secs(2), child.wait()).await {
        Ok(Ok(status)) => Some(status),
        _ => {
            drop(running);
            child.wait().await.ok()
        }
    };
    let complaints = strip_ansi(&complaints.await.unwrap_or_default());

    match outcome {
        Ok(reply) => Ok(reply),
        Err(error) => {
            if !complaints.trim().is_empty() && error.contains("closed before") {
                Err(format!("{} could not run: {}", launch.name, clip_end(&complaints)))
            } else if status.is_some_and(|s| !s.success()) && !complaints.trim().is_empty() && !error.contains(&complaints) {
                Err(error)
            } else {
                Err(error)
            }
        }
    }
}

/// Core ACP JSON-RPC driver over arbitrary async read/write streams (tested directly with `tokio::io::duplex`).
async fn run_io<R>(
    stdout: R,
    write_tx: mpsc::UnboundedSender<String>,
    cancel_state: Arc<Mutex<CancelState>>,
    launch: &Launch<'_>,
    mut heard: impl FnMut(Heard),
) -> Result<Reply, String>
where
    R: AsyncRead + Unpin,
{
    let mut reader = BufReader::with_capacity(STDOUT_BUF_BYTES, stdout);
    let mut line_buf = Vec::with_capacity(4096);
    let mut next_id: u64 = 1;
    let mut alloc_id = || {
        let id = next_id;
        next_id += 1;
        id
    };

    let send = |tx: &mpsc::UnboundedSender<String>, msg: &Value| -> Result<(), String> {
        tx.send(format!("{msg}\n")).map_err(|_| format!("{} closed its input.", launch.name))
    };

    // 1. initialize
    let init_id = alloc_id();
    send(
        &write_tx,
        &json!({
            "jsonrpc": "2.0",
            "id": init_id,
            "method": "initialize",
            "params": {
                "protocolVersion": 1,
                "clientCapabilities": {},
                "clientInfo": {
                    "name": "umbratic",
                    "title": "Umbratic",
                    "version": env!("CARGO_PKG_VERSION"),
                }
            }
        }),
    )?;
    let init_res = wait_response(&mut reader, &mut line_buf, &write_tx, init_id, launch.name, SETUP_TIMEOUT).await?;
    let caps = Capabilities::from_init(&init_res);

    // 2. session/new or session/resume or session/load
    let cwd = absolute_path(launch.folder);
    let mcp_servers = build_mcp_servers(launch)?;
    let extra_dirs: Vec<String> = launch
        .extra_folders
        .iter()
        .map(|dir| absolute_path(Path::new(dir)))
        .collect();

    let (session_id, session_res) = if let Some(existing) = launch.session {
        let method = if caps.resume_session {
            "session/resume"
        } else if caps.load_session {
            "session/load"
        } else {
            return Err(format!("{} does not support resuming sessions.", launch.name));
        };
        let req_id = alloc_id();
        let mut params = Map::new();
        params.insert("sessionId".into(), json!(existing));
        params.insert("cwd".into(), json!(cwd));
        params.insert("mcpServers".into(), Value::Array(mcp_servers));
        if caps.additional_directories && !extra_dirs.is_empty() {
            params.insert("additionalDirectories".into(), json!(extra_dirs));
        }
        if caps.system_prompt_append {
            if let Some(system) = launch.system.filter(|s| !s.trim().is_empty()) {
                params.insert(
                    "systemPrompt".into(),
                    json!({"mode": "append", "content": [{"type": "text", "text": system}]}),
                );
            }
        }
        if let Some(meta) = &launch.session_meta {
            if !meta.is_empty() {
                params.insert("_meta".into(), Value::Object(meta.clone()));
            }
        }
        send(
            &write_tx,
            &json!({"jsonrpc": "2.0", "id": req_id, "method": method, "params": Value::Object(params)}),
        )?;
        // Note: `wait_response` ignores `session/update` notifications while waiting for `session/load`,
        // preventing replayed conversation history from duplicating messages or steps.
        let res = wait_response(&mut reader, &mut line_buf, &write_tx, req_id, launch.name, SETUP_TIMEOUT).await?;
        let sid = text_of(&res["sessionId"]).unwrap_or_else(|| existing.to_owned());
        (sid, res)
    } else {
        let req_id = alloc_id();
        let mut params = Map::new();
        params.insert("cwd".into(), json!(cwd));
        params.insert("mcpServers".into(), Value::Array(mcp_servers));
        if caps.additional_directories && !extra_dirs.is_empty() {
            params.insert("additionalDirectories".into(), json!(extra_dirs));
        }
        if caps.system_prompt_append {
            if let Some(system) = launch.system.filter(|s| !s.trim().is_empty()) {
                params.insert(
                    "systemPrompt".into(),
                    json!({"mode": "append", "content": [{"type": "text", "text": system}]}),
                );
            }
        }
        if let Some(meta) = &launch.session_meta {
            if !meta.is_empty() {
                params.insert("_meta".into(), Value::Object(meta.clone()));
            }
        }
        send(
            &write_tx,
            &json!({"jsonrpc": "2.0", "id": req_id, "method": "session/new", "params": Value::Object(params)}),
        )?;
        let res = wait_response(&mut reader, &mut line_buf, &write_tx, req_id, launch.name, SETUP_TIMEOUT).await?;
        let sid = text_of(&res["sessionId"])
            .ok_or_else(|| format!("{} did not return a session ID.", launch.name))?;
        (sid, res)
    };

    cancel_state.lock().unwrap_or_else(|p| p.into_inner()).session_id = Some(session_id.clone());
    heard(Heard::Session(session_id.clone()));

    // 3. Configure mode, model, and effort via ACP session methods when advertised.
    let mut config_options = session_res["configOptions"].as_array().cloned().unwrap_or_default();
    if let Some(mode_id) = pick_mode(&session_res, &config_options, &launch.mode_candidates) {
        let current = current_mode(&session_res, &config_options);
        if current.as_deref() != Some(mode_id.as_str()) {
            let req_id = alloc_id();
            send(
                &write_tx,
                &json!({
                    "jsonrpc": "2.0",
                    "id": req_id,
                    "method": "session/set_mode",
                    "params": {"sessionId": &session_id, "modeId": mode_id}
                }),
            )?;
            let _ = wait_response(&mut reader, &mut line_buf, &write_tx, req_id, launch.name, SETUP_TIMEOUT).await;
        }
    }

    if let Some(wanted_model) = launch.model.as_deref() {
        if let Some((config_id, value_id)) = find_config_choice(&config_options, "model", &["model"], wanted_model, true) {
            let current = config_current_value(&config_options, &config_id);
            if current.as_deref() != Some(value_id.as_str()) {
                let req_id = alloc_id();
                send(
                    &write_tx,
                    &json!({
                        "jsonrpc": "2.0",
                        "id": req_id,
                        "method": "session/set_config_option",
                        "params": {"sessionId": &session_id, "configId": config_id, "value": value_id}
                    }),
                )?;
                match wait_response(&mut reader, &mut line_buf, &write_tx, req_id, launch.name, SETUP_TIMEOUT).await {
                    Ok(res) => {
                        crate::log_info!("acp", "{}: set model config `{}` -> `{}`", launch.name, config_id, value_id);
                        if let Some(updated) = res["configOptions"].as_array() {
                            config_options = updated.clone();
                        }
                    }
                    Err(err) => crate::log_warn!("acp", "{}: failed to set model `{}`: {err}", launch.name, value_id),
                }
            }
        } else if let Some(models) = session_res.get("models").filter(|v| v.is_object()) {
            let Some(resolved_model) = pick_available_model(models, wanted_model, launch.effort.as_deref()) else {
                return Err(format!("{} model catalog unavailable on startup.", launch.name));
            };
            let current = text_of(&models["currentModelId"]);
            if current.as_deref() != Some(resolved_model.as_str()) {
                let req_id = alloc_id();
                send(
                    &write_tx,
                    &json!({
                        "jsonrpc": "2.0",
                        "id": req_id,
                        "method": "session/set_model",
                        "params": {"sessionId": &session_id, "modelId": &resolved_model}
                    }),
                )?;
                match wait_response(&mut reader, &mut line_buf, &write_tx, req_id, launch.name, SETUP_TIMEOUT).await {
                    Ok(_) => crate::log_info!("acp", "{}: set model -> `{}`", launch.name, resolved_model),
                    Err(err) => crate::log_warn!("acp", "{}: failed to set model `{}`: {err}", launch.name, resolved_model),
                }
            }
        } else if launch.name == "Antigravity" && (launch.session.is_none() || caps.resume_session) {
            return Err(format!("{} model catalog unavailable on startup.", launch.name));
        }
    }

    if let Some(wanted_effort) = launch.effort.as_deref() {
        if let Some((config_id, value_id)) = find_config_choice(&config_options, "thought_level", &["thought_level", "effort", "variant"], wanted_effort, false) {
            let current = config_current_value(&config_options, &config_id);
            if current.as_deref() != Some(value_id.as_str()) {
                let req_id = alloc_id();
                send(
                    &write_tx,
                    &json!({
                        "jsonrpc": "2.0",
                        "id": req_id,
                        "method": "session/set_config_option",
                        "params": {"sessionId": &session_id, "configId": config_id, "value": value_id}
                    }),
                )?;
                match wait_response(&mut reader, &mut line_buf, &write_tx, req_id, launch.name, SETUP_TIMEOUT).await {
                    Ok(_) => crate::log_info!("acp", "{}: set effort `{}` (`{}`) = `{}`", launch.name, config_id, wanted_effort, value_id),
                    Err(err) => crate::log_warn!("acp", "{}: rejected effort `{}` (`{}`): {err}", launch.name, wanted_effort, value_id),
                }
            } else {
                crate::log_info!("acp", "{}: effort `{}` already `{}`", launch.name, config_id, value_id);
            }
        } else {
            crate::log_warn!("acp", "{}: requested effort `{}` not found in session configOptions", launch.name, wanted_effort);
        }
    }

    // 4. Send session/prompt
    let prompt_blocks = build_prompt_blocks(launch, caps.prompt_image)?;
    let mut prompt_id = alloc_id();
    send(
        &write_tx,
        &json!({
            "jsonrpc": "2.0",
            "id": prompt_id,
            "method": "session/prompt",
            "params": {
                "sessionId": &session_id,
                "prompt": prompt_blocks,
            }
        }),
    )?;

    // 5. Stream session/update notifications and handle session/request_permission until prompt response arrives.
    let mut progress = Progress {
        session: Some(session_id.clone()),
        folder: launch.folder.to_owned(),
        model: launch.model.clone().unwrap_or_default(),
        tasks: remembered_tasks(launch.session),
        ..Progress::default()
    };
    if let Some(window) = session_model_window(&session_res, launch.model.as_deref()) {
        progress.record_window(window);
    }
    let mut tool_calls: HashMap<String, ToolState> = HashMap::new();
    let mut pending_perms: Vec<PendingPermission> = Vec::new();
    let mut pending_did: Vec<Did> = Vec::new();
    let mut last_doing: Option<String> = None;
    let mut last_stream_at: Option<std::time::Instant> = None;
    let mut last_stream_len: usize = 0;
    let mut last_speed: Option<f64> = None;
    let mut prompt_done = false;
    // What it was not allowed since it last wrote anything, and how often it was told to go on after that.
    let mut refused: Vec<String> = Vec::new();
    let mut went_on = 0;
    const STREAM_INTERVAL: Duration = Duration::from_millis(50);
    // Only lead/DM turns (which carry the MCP bridge) display live streamed text; skip cloning cumulative text for workers/subagents.
    let emit_streams = launch.bridge.is_some();
    let mut speed_tick = if launch.local.is_some() {
        let mut tick = tokio::time::interval(Duration::from_secs(1));
        tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        tick.tick().await;
        Some(tick)
    } else {
        None
    };

    loop {
        if prompt_done {
            break;
        }
        line_buf.clear();

        let next_event = tokio::select! {
            read = reader.read_until(b'\n', &mut line_buf) => match read {
                Ok(0) | Err(_) => break,
                Ok(_) => LoopEvent::Line,
            },
            (idx, answer) = wait_any_permission(&mut pending_perms), if !pending_perms.is_empty() => LoopEvent::Answered(idx, answer),
            _ = async {
                if let Some(tick) = speed_tick.as_mut() {
                    tick.tick().await;
                } else {
                    std::future::pending::<()>().await;
                }
            }, if speed_tick.is_some() => LoopEvent::SpeedTick,
        };

        match next_event {
            LoopEvent::Answered(idx, answer) => {
                let perm = pending_perms.remove(idx);
                remove_pending_cancel(&cancel_state, &perm.rpc_id);
                if answer == Ok(false) {
                    refused.push(perm.what);
                }
                let reply = permission_response(&perm.rpc_id, &perm.options, answer);
                let _ = send(&write_tx, &reply);
                continue;
            }
            LoopEvent::SpeedTick => {
                if let Some(rate) = launch.local.and_then(crate::local::Lease::live_speed) {
                    if last_speed.is_none_or(|prev| (prev - rate).abs() >= 0.1) {
                        last_speed = Some(rate);
                        heard(Heard::Speed(rate));
                    }
                }
                continue;
            }
            LoopEvent::Line => {}
        }

        let trimmed = super::trim_ascii_bytes(&line_buf);
        if trimmed.first() != Some(&b'{') {
            continue;
        }
        // Skip parsing high-rate thinking chunks (whose content is discarded) once we already reported "Thinking".
        if last_doing.as_deref() == Some("Thinking")
            && (super::contains_bytes(trimmed, br#""method":"session/update""#)
                || super::contains_bytes(trimmed, br#""method": "session/update""#))
            && super::contains_bytes(trimmed, br#""agent_thought_chunk""#)
            && !super::contains_bytes(trimmed, br#""stopReason""#)
        {
            progress.idle = false;
            continue;
        }
        let Ok(msg) = serde_json::from_slice::<Value>(trimmed) else { continue };

        // Check if this is the response to our `session/prompt` request.
        if msg.get("method").is_none() && msg.get("id").and_then(Value::as_u64) == Some(prompt_id) {
            if let Some(error) = msg.get("error").filter(|v| !v.is_null()) {
                progress.error = Some(format_rpc_error(error));
            } else if let Some(result) = msg.get("result") {
                record_prompt_usage(result, &mut progress);
                let stop = result["stopReason"].as_str();
                // Antigravity ends the whole turn, as if it were done, at the first thing it is not allowed. It keeps
                // the session, so it is told what happened and goes on.
                if !refused.is_empty() && matches!(stop, Some("end_turn" | "cancelled")) {
                    if went_on < MAX_GO_ON {
                        went_on += 1;
                        crate::log_info!("acp", "{}: its turn ended at something not allowed; going on ({went_on})", launch.name);
                        prompt_id = alloc_id();
                        let text = go_on_without(&std::mem::take(&mut refused), launch.access);
                        send(
                            &write_tx,
                            &json!({
                                "jsonrpc": "2.0",
                                "id": prompt_id,
                                "method": "session/prompt",
                                "params": {"sessionId": &session_id, "prompt": [{"type": "text", "text": text}]}
                            }),
                        )?;
                        continue;
                    }
                    progress.error = Some(format!("It kept asking for what it is not allowed. The last was {}", refused.join(", ")));
                }
                match stop {
                    Some("cancelled") => {
                        if progress.error.is_none() {
                            progress.error = Some("Stopped before finishing.".to_owned());
                        }
                    }
                    Some("refusal") => {
                        if progress.text.as_deref().unwrap_or_default().trim().is_empty() && progress.error.is_none() {
                            progress.error = Some("The agent refused the request.".to_owned());
                        }
                    }
                    _ => {}
                }
            }
            prompt_done = true;
            break;
        }

        // Agent -> Client request (has both `id` and `method`).
        if let (Some(rpc_id), Some(method)) = (msg.get("id").filter(|v| !v.is_null()), msg["method"].as_str()) {
            if method == "session/request_permission" {
                let no = handle_permission_request(
                    rpc_id.clone(),
                    &msg["params"],
                    launch,
                    &tool_calls,
                    &write_tx,
                    &cancel_state,
                    &mut pending_perms,
                    &mut heard,
                )?;
                refused.extend(no);
            } else {
                // Unknown client method: reply with Method not found so the agent never blocks indefinitely.
                let err = json!({
                    "jsonrpc": "2.0",
                    "id": rpc_id,
                    "error": {"code": -32601, "message": format!("Method not supported by Umbratic: {method}")}
                });
                let _ = send(&write_tx, &err);
            }
            continue;
        }

        // Agent -> Client notification (`session/update` or Grok's `_x.ai/session_notification`).
        let method = msg["method"].as_str();
        if method == Some("session/update") {
            let update = &msg["params"]["update"];
            let update_kind = update["sessionUpdate"].as_str();
            // It answers after a refusal: its turn did not end there.
            if update_kind == Some("agent_message_chunk") && update["content"]["text"].as_str().is_some_and(|text| !text.trim().is_empty()) {
                refused.clear();
            }
            if let Some(doing) = apply_session_update(update, &mut tool_calls, &mut progress).map(gist) {
                if last_doing.as_deref() != Some(doing.as_str()) {
                    last_doing = Some(doing.clone());
                    heard(Heard::Doing(doing));
                }
            }
            if emit_streams && update_kind == Some("agent_message_chunk") {
                if let Some(text) = progress.text.as_deref() {
                    let trimmed = text.trim();
                    if !trimmed.is_empty() && text.len() != last_stream_len {
                        let due = last_stream_at.is_none_or(|at| at.elapsed() >= STREAM_INTERVAL);
                        if due {
                            last_stream_at = Some(std::time::Instant::now());
                            last_stream_len = text.len();
                            heard(Heard::Stream(trimmed.to_owned()));
                        }
                    }
                }
            } else if emit_streams && update_kind == Some("tool_call") && last_stream_len > 0 {
                last_stream_len = 0;
                last_stream_at = None;
                heard(Heard::Stream(String::new()));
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
            if !pending_did.is_empty() && (reader.buffer().is_empty() || pending_did.len() >= MAX_STEP_BATCH) {
                heard(Heard::Did(std::mem::take(&mut pending_did)));
            }
            if let Some(usage) = progress.usage.take() {
                heard(Heard::Usage(usage));
            }
        } else if method == Some("_x.ai/session_notification") {
            let update = &msg["params"]["update"];
            if update["sessionUpdate"].as_str() == Some("response_completed") {
                if let Some((total, cached)) = additive_usage(&update["usage"]) {
                    progress.record_usage(total, cached, None);
                    if let Some(usage) = progress.usage.take() {
                        heard(Heard::Usage(usage));
                    }
                }
            }
        }
    }

    // Cancel any leftover permission requests if the stream closed unexpectedly.
    for perm in pending_perms.drain(..) {
        remove_pending_cancel(&cancel_state, &perm.rpc_id);
    }

    if let Some(usage) = progress.usage.take() {
        heard(Heard::Usage(usage));
    }

    if last_stream_len > 0 {
        heard(Heard::Stream(String::new()));
    }
    let rest = progress.rest();
    remember_tasks(progress.session.as_deref().or(launch.session), std::mem::take(&mut progress.tasks));
    if !rest.is_empty() {
        pending_did.extend(rest);
    }
    if !pending_did.is_empty() {
        heard(Heard::Did(pending_did));
    }

    if let Some(error) = progress.error {
        return Err(format!("{} could not finish its turn: {}", launch.name, clip_end(&strip_ansi(&error))));
    }
    if !prompt_done {
        return Err(format!("{} closed before finishing its turn.", launch.name));
    }
    match progress.text {
        Some(text) if !text.trim().is_empty() && progress.untold(&text) => Ok(Reply {
            text: text.trim().to_owned(),
            answers: Vec::new(),
            session: progress.session,
            speed: None,
        }),
        // Its status said what it had to say.
        _ if launch.allow_empty_reply || progress.status_told.is_some() => Ok(Reply {
            text: String::new(),
            answers: Vec::new(),
            session: progress.session,
            speed: None,
        }),
        _ => Err(format!("{} ended its turn without an answer.", launch.name)),
    }
}

enum LoopEvent {
    Line,
    Answered(usize, Result<bool, oneshot::error::RecvError>),
    SpeedTick,
}

/// Polls all pending permission oneshot channels and returns the first one that resolves.
async fn wait_any_permission(pending: &mut [PendingPermission]) -> (usize, Result<bool, oneshot::error::RecvError>) {
    std::future::poll_fn(|cx| {
        for (idx, item) in pending.iter_mut().enumerate() {
            if let std::task::Poll::Ready(res) = std::pin::Pin::new(&mut item.rx).poll(cx) {
                return std::task::Poll::Ready((idx, res));
            }
        }
        std::task::Poll::Pending
    })
    .await
}

fn remove_pending_cancel(state: &Arc<Mutex<CancelState>>, rpc_id: &Value) {
    let mut locked = state.lock().unwrap_or_else(|p| p.into_inner());
    if let Some(pos) = locked.pending_permissions.iter().position(|id| id == rpc_id) {
        locked.pending_permissions.remove(pos);
    }
}

/// Reads JSON-RPC lines until the response with `expected_id` arrives, replying `-32601` to any unsolicited
/// agent->client requests and discarding notifications (including `session/load` history replay).
async fn wait_response<R: AsyncRead + Unpin>(
    reader: &mut BufReader<R>,
    line_buf: &mut Vec<u8>,
    write_tx: &mpsc::UnboundedSender<String>,
    expected_id: u64,
    name: &str,
    limit: Duration,
) -> Result<Value, String> {
    let wait = async {
        loop {
            line_buf.clear();
            let read = reader
                .read_until(b'\n', line_buf)
                .await
                .map_err(|error| format!("{name} stopped unexpectedly: {error}."))?;
            if read == 0 {
                return Err(format!("{name} closed before answering."));
            }
            let trimmed = super::trim_ascii_bytes(line_buf);
            if trimmed.first() != Some(&b'{') {
                continue;
            }
            // During `session/load`, CLIs replay historical `session/update` notifications; skip full DOM parsing.
            if (super::contains_bytes(trimmed, br#""method":"session/update""#)
                || super::contains_bytes(trimmed, br#""method": "session/update""#))
                && !super::contains_bytes(trimmed, br#""result""#)
                && !super::contains_bytes(trimmed, br#""error""#)
            {
                continue;
            }
            let Ok(msg) = serde_json::from_slice::<Value>(trimmed) else { continue };
            if msg.get("method").is_none() && msg.get("id").and_then(Value::as_u64) == Some(expected_id) {
                if let Some(error) = msg.get("error").filter(|v| !v.is_null()) {
                    return Err(format!("{name} failed: {}", format_rpc_error(error)));
                }
                return Ok(msg.get("result").cloned().unwrap_or(Value::Null));
            }
            // Reply to any unexpected request during setup so the CLI doesn't deadlock.
            if let (Some(id), Some(method)) = (msg.get("id").filter(|v| !v.is_null()), msg["method"].as_str()) {
                let err = json!({
                    "jsonrpc": "2.0",
                    "id": id,
                    "error": {"code": -32601, "message": format!("Method not supported during setup: {method}")}
                });
                let _ = write_tx.send(format!("{err}\n"));
            }
        }
    };
    tokio::time::timeout(limit, wait)
        .await
        .map_err(|_| format!("{name} took too long to start its session."))?
}

fn format_rpc_error(error: &Value) -> String {
    let message = text_of(&error["message"]).unwrap_or_else(|| "ACP request failed.".to_owned());
    let detail = error.get("data").and_then(|data| {
        text_of(data)
            .or_else(|| text_of(&data["message"]))
            .or_else(|| text_of(&data["details"]))
    });
    match detail {
        Some(detail) if !message.contains(&detail) => format!("{message}: {detail}"),
        _ => message,
    }
}

fn absolute_path(path: &Path) -> String {
    if path.is_absolute() {
        path.to_string_lossy().into_owned()
    } else {
        std::env::current_dir()
            .map(|cwd| cwd.join(path))
            .unwrap_or_else(|_| path.to_path_buf())
            .to_string_lossy()
            .into_owned()
    }
}

/// Builds the per-session ACP `mcpServers` list: Umbratic's bridge tools and/or Playwright browser.
pub(super) fn build_mcp_servers(launch: &Launch<'_>) -> Result<Vec<Value>, String> {
    let mut servers = Vec::new();
    if let Some((command, args)) = launch.browser {
        servers.push(json!({
            "name": BROWSER_MCP_NAME,
            "command": command,
            "args": args,
            "env": [],
        }));
    }
    if let Some(computer) = launch.computer.filter(|_| launch.access != Access::Read) {
        let binary = bridge_binary()?;
        servers.push(json!({
            "name": COMPUTER_MCP_NAME,
            "command": binary,
            "args": ["--mcp-computer"],
            "env": [
                {"name": crate::mcp::ENV_COMPUTER_PORT, "value": computer.port.to_string()},
                {"name": crate::mcp::ENV_COMPUTER_TOKEN, "value": computer.token},
            ],
        }));
    }
    if let Some(bridge) = launch.bridge {
        let binary = bridge_binary()?;
        servers.push(json!({
            "name": UMBRATIC_MCP_NAME,
            "command": binary,
            "args": ["--mcp-bridge"],
            "env": [
                {"name": crate::mcp::ENV_PORT, "value": bridge.port.to_string()},
                {"name": crate::mcp::ENV_TOKEN, "value": bridge.token},
                {"name": crate::mcp::ENV_TOOLS, "value": bridge.tools_env()},
            ],
        }));
    }
    Ok(servers)
}

fn build_prompt_blocks(launch: &Launch<'_>, supports_image: bool) -> Result<Vec<Value>, String> {
    let mut blocks = Vec::new();
    let mut fallback_paths = Vec::new();
    for image in launch.images {
        if supports_image {
            let data = encode_image(image)?;
            blocks.push(json!({
                "type": "image",
                "mimeType": image.media_type,
                "data": data,
            }));
        } else {
            let path = absolute_path(Path::new(&image.path));
            let name = Path::new(&image.path)
                .file_name()
                .and_then(|n| n.to_str())
                .unwrap_or("image");
            blocks.push(json!({
                "type": "resource_link",
                "uri": format!("file://{path}"),
                "name": name,
                "mimeType": image.media_type,
            }));
            fallback_paths.push(image.path.clone());
        }
    }
    let text = if fallback_paths.is_empty() {
        if launch.prompt.trim().is_empty() && !launch.images.is_empty() {
            "See attached image(s).".to_owned()
        } else {
            launch.prompt.to_owned()
        }
    } else {
        let list = fallback_paths.iter().map(|p| format!("- {p}")).collect::<Vec<_>>().join("\n");
        if launch.prompt.trim().is_empty() {
            format!("Attached image(s):\n{list}")
        } else {
            format!("{}\n\nAttached image(s):\n{list}", launch.prompt)
        }
    };
    if !text.is_empty() || blocks.is_empty() {
        blocks.push(json!({"type": "text", "text": text}));
    }
    Ok(blocks)
}

fn current_mode(session_res: &Value, config_options: &[Value]) -> Option<String> {
    text_of(&session_res["modes"]["currentModeId"]).or_else(|| {
        config_options
            .iter()
            .find(|opt| opt["category"].as_str() == Some("mode") || opt["id"].as_str() == Some("mode"))
            .and_then(|opt| text_of(&opt["currentValue"]))
    })
}

fn pick_mode(session_res: &Value, config_options: &[Value], candidates: &[&str]) -> Option<String> {
    if candidates.is_empty() {
        return None;
    }
    let mut available: Vec<String> = session_res["modes"]["availableModes"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|m| text_of(&m["id"]))
        .collect();
    if available.is_empty() {
        if let Some(opt) = config_options
            .iter()
            .find(|opt| opt["category"].as_str() == Some("mode") || opt["id"].as_str() == Some("mode"))
        {
            available = option_values(opt);
        }
    }
    for wanted in candidates {
        if let Some(found) = available.iter().find(|id| id.eq_ignore_ascii_case(wanted)) {
            return Some(found.clone());
        }
    }
    None
}

fn option_values(opt: &Value) -> Vec<String> {
    let mut values = Vec::new();
    if let Some(list) = opt["options"].as_array() {
        for item in list {
            if let Some(v) = text_of(&item["value"]).or_else(|| text_of(item)) {
                values.push(v);
            } else if let Some(group) = item["options"].as_array() {
                for nested in group {
                    if let Some(v) = text_of(&nested["value"]).or_else(|| text_of(nested)) {
                        values.push(v);
                    }
                }
            }
        }
    }
    values
}

fn config_current_value(config_options: &[Value], config_id: &str) -> Option<String> {
    config_options
        .iter()
        .find(|opt| opt["id"].as_str() == Some(config_id))
        .and_then(|opt| text_of(&opt["currentValue"]))
}

/// Picks the best matching model ID from `session_res["models"]["availableModels"]`.
/// Returns `None` if `availableModels` is an empty array (`[]`), signaling a missing/failed catalog on startup.
fn pick_available_model(models: &Value, wanted_model: &str, wanted_effort: Option<&str>) -> Option<String> {
    let Some(list) = models["availableModels"].as_array() else {
        return Some(wanted_model.to_owned());
    };
    if list.is_empty() {
        return None;
    }
    let ids: Vec<String> = list.iter().filter_map(|m| text_of(&m["modelId"])).collect();
    if let Some(eff) = wanted_effort.filter(|e| !e.trim().is_empty()) {
        let with_effort = format!("{wanted_model}-{eff}");
        if let Some(found) = ids.iter().find(|id| id.eq_ignore_ascii_case(&with_effort)) {
            return Some(found.clone());
        }
    }
    if let Some(found) = ids.iter().find(|id| id.eq_ignore_ascii_case(wanted_model)) {
        return Some(found.clone());
    }
    let prefix = format!("{wanted_model}-");
    let prefix_lower = prefix.to_ascii_lowercase();
    if let Some(found) = ids.iter().find(|id| id.to_ascii_lowercase().starts_with(&prefix_lower)) {
        return Some(found.clone());
    }
    Some(wanted_model.to_owned())
}

fn find_config_choice(
    config_options: &[Value],
    category: &str,
    ids: &[&str],
    wanted: &str,
    allow_direct: bool,
) -> Option<(String, String)> {
    let opt = config_options.iter().find(|opt| {
        opt["category"].as_str() == Some(category)
            || opt["id"].as_str().is_some_and(|id| ids.iter().any(|c| id.eq_ignore_ascii_case(c)))
    })?;
    let config_id = text_of(&opt["id"])?;
    let values = option_values(opt);
    if let Some(exact) = values.iter().find(|v| v.as_str() == wanted) {
        return Some((config_id, exact.clone()));
    }
    if let Some(ci) = values.iter().find(|v| v.eq_ignore_ascii_case(wanted)) {
        return Some((config_id, ci.clone()));
    }
    // Effort aliases between CLIs (e.g., `xhigh` <-> `extra`, `minimal` <-> `low`).
    if category == "thought_level" {
        let aliases: &[&str] = match wanted.to_ascii_lowercase().as_str() {
            "xhigh" | "extra" | "extra_high" => &["xhigh", "extra", "extra_high", "extra-high"],
            "none" | "off" => &["none", "off"],
            _ => &[],
        };
        for alias in aliases {
            if let Some(found) = values.iter().find(|v| v.eq_ignore_ascii_case(alias)) {
                return Some((config_id, found.clone()));
            }
        }
    }
    if allow_direct {
        return Some((config_id, wanted.to_owned()));
    }
    None
}

/// Decides whether a permission request is auto-resolved or sent to the person (`Heard::Asks`).
#[allow(clippy::too_many_arguments)]
fn handle_permission_request(
    rpc_id: Value,
    params: &Value,
    launch: &Launch<'_>,
    tool_calls: &HashMap<String, ToolState>,
    write_tx: &mpsc::UnboundedSender<String>,
    cancel_state: &Arc<Mutex<CancelState>>,
    pending_perms: &mut Vec<PendingPermission>,
    heard: &mut impl FnMut(Heard),
) -> Result<Option<String>, String> {
    let tc = &params["toolCall"];
    let call_id = text_of(&tc["toolCallId"]).unwrap_or_default();
    let prior = tool_calls.get(&call_id);
    let options = params["options"].as_array().cloned().unwrap_or_default();

    let name = text_of(&tc["name"])
        .or_else(|| prior.map(|p| p.name.clone()).filter(|s| !s.is_empty()))
        .unwrap_or_default();
    let title = text_of(&tc["title"])
        .or_else(|| prior.map(|p| p.title.clone()).filter(|s| !s.is_empty()))
        .unwrap_or_default();
    let kind = text_of(&tc["kind"])
        .or_else(|| prior.map(|p| p.kind.clone()).filter(|s| !s.is_empty()))
        .unwrap_or_default();
    let raw_input = if !tc["rawInput"].is_null() {
        &tc["rawInput"]
    } else if let Some(p) = prior {
        &p.raw_input
    } else {
        &Value::Null
    };

    let lead = launch.bridge.is_some_and(|b| b.lead);
    let naming = naming_title(&kind, &title, raw_input);
    let is_bridge_tool = launch.bridge.is_some() && is_umbratic_tool(&name, naming, raw_input);
    let is_browser_tool = launch.browser.is_some() && is_umbratic_browser_tool(&name, naming, raw_input);
    // `computer_open_app` still requires host approval in `Engine::bridge_computer_call` under `Access::Auto`.
    let is_computer_tool = launch.computer.is_some()
        && launch.access != Access::Read
        && is_umbratic_computer_tool(&name, naming, raw_input);
    let is_read_only = matches!(kind.as_str(), "read" | "search" | "think")
        || (lead && kind == "fetch");

    let (auto_decision, prefer_always) = if is_bridge_tool || launch.access == Access::Full {
        (Some(true), true)
    } else if launch.access == Access::Read {
        let allow = is_read_only
            || (launch.sandboxed_commands && kind == "execute" && is_read_only_command(raw_input));
        (Some(allow), false)
    } else if launch.access == Access::Auto {
        let auto_allow = is_browser_tool
            || is_computer_tool
            || matches!(kind.as_str(), "read" | "search" | "think" | "fetch")
            || is_workspace_edit(&kind, raw_input, tc, prior, launch)
            || (launch.sandboxed_commands && kind == "execute" && is_safe_auto_command(raw_input));
        if auto_allow {
            (Some(true), is_browser_tool || is_computer_tool)
        } else if !launch.asks {
            (Some(false), false)
        } else {
            (None, false)
        }
    } else if !launch.asks {
        (Some(false), false)
    } else {
        (None, false)
    };

    let tool_label = permission_tool_label(&name, &kind, &title, raw_input);
    let detail = permission_detail(&name, &kind, raw_input, tc, prior, &title);
    if let Some(allow) = auto_decision {
        let reply = permission_response_with_preference(&rpc_id, &options, Ok(allow), prefer_always);
        write_tx.send(format!("{reply}\n")).map_err(|_| format!("{} closed its input.", launch.name))?;
        return Ok((!allow).then(|| refusal(&tool_label, &detail)));
    }

    // Ask the person in the Allow / Don't allow row.
    let ask_id = crate::link::fresh_token();
    let (tx, rx) = oneshot::channel();
    cancel_state
        .lock()
        .unwrap_or_else(|p| p.into_inner())
        .pending_permissions
        .push(rpc_id.clone());
    pending_perms.push(PendingPermission { rpc_id, options, rx, what: refusal(&tool_label, &detail) });
    let mut locations: Vec<String> = tc["locations"].as_array().into_iter().flatten().filter_map(|l| text_of(&l["path"])).collect();
    if locations.is_empty() {
        locations = prior.map(|p| p.locations.clone()).unwrap_or_default();
    }
    let shown_detail = whole(&detail);
    let always = super::acp_allow_rule(launch.name, &name, &kind, raw_input, &locations, &tool_label, &shown_detail);
    heard(Heard::Asks(Asked::by_acp(ask_id, tool_label, shown_detail, always, tx)));
    Ok(None)
}

/// What was asked for, as the agent is told of it when it was not allowed.
fn refusal(tool: &str, detail: &str) -> String {
    format!("{tool}: {}", clip(detail, 400))
}

/// What an agent whose turn ended at something it was not allowed is told, to go on in the same session.
fn go_on_without(refused: &[String], access: Access) -> String {
    let list: Vec<String> = refused.iter().map(|what| format!("- {what}")).collect();
    let reading = if access == Access::Read { " You can only read here: one plain command at a time, such as rg, ls, sed -n or git log, writes nothing and is allowed." } else { "" };
    format!(
        "This was not allowed, so it did not run:\n{}\n\nDo not try to do the same another way.{reading} Carry on with what you were asked without it, and say in your answer what it left undone, if anything.",
        list.join("\n")
    )
}

/// Whether a tool call targets Umbratic's own Playwright browser MCP server (`umbratic_browser`), which is only
/// attached when the person explicitly enabled Browser access in Settings.
fn is_umbratic_browser_tool(name: &str, title: &str, raw_input: &Value) -> bool {
    let is_browser_server = |s: &str| {
        let lower = s.trim().to_ascii_lowercase();
        lower == BROWSER_MCP_NAME || lower.starts_with("umbratic_browser_")
    };
    let check = |s: &str| {
        let lower = s.trim().to_ascii_lowercase();
        lower == BROWSER_MCP_NAME
            || lower.starts_with("umbratic_browser_")
            || lower.starts_with("umbratic_browser/")
            || lower.starts_with("mcp__umbratic_browser__")
            || lower.starts_with("mcp_umbratic_browser_")
    };
    if (!name.is_empty() && check(name)) || (!title.is_empty() && check(title)) {
        return true;
    }
    if let Some(obj) = raw_input.as_object() {
        let server = obj.get("ServerName").or_else(|| obj.get("serverName")).and_then(Value::as_str);
        if server.is_some_and(is_browser_server) {
            return true;
        }
    }
    false
}

fn is_umbratic_computer_tool(name: &str, title: &str, raw_input: &Value) -> bool {
    let is_computer_server = |s: &str| {
        let lower = s.trim().to_ascii_lowercase();
        lower == COMPUTER_MCP_NAME || lower.starts_with("umbratic_computer_")
    };
    let check = |s: &str| {
        let lower = s.trim().to_ascii_lowercase();
        lower == COMPUTER_MCP_NAME
            || lower.starts_with("umbratic_computer_")
            || lower.starts_with("umbratic_computer/")
            || lower.starts_with("mcp__umbratic_computer__")
            || lower.starts_with("mcp_umbratic_computer_")
    };
    if (!name.is_empty() && check(name)) || (!title.is_empty() && check(title)) {
        return true;
    }
    if let Some(obj) = raw_input.as_object() {
        let server = obj.get("ServerName").or_else(|| obj.get("serverName")).and_then(Value::as_str);
        if server.is_some_and(is_computer_server) {
            return true;
        }
    }
    false
}

/// Lexically normalizes a path (resolving `.` and `..` without touching the filesystem) for workspace containment checks.
fn normalize_lexical(path: &Path) -> std::path::PathBuf {
    use std::path::Component;
    let mut out = std::path::PathBuf::new();
    for comp in path.components() {
        match comp {
            Component::CurDir => {}
            Component::ParentDir => {
                if !out.pop() {
                    out.push(comp);
                }
            }
            other => out.push(other),
        }
    }
    out
}

fn canonicalize_nearest(path: &Path) -> std::path::PathBuf {
    let normalized = normalize_lexical(path);
    if let Ok(exact) = std::fs::canonicalize(&normalized) {
        return exact;
    }
    let mut tail = Vec::new();
    let mut cur = normalized.as_path();
    while let Some(parent) = cur.parent() {
        if let Some(name) = cur.file_name() {
            tail.push(name.to_os_string());
        }
        if let Ok(mut base) = std::fs::canonicalize(parent) {
            for part in tail.into_iter().rev() {
                base.push(part);
            }
            return base;
        }
        cur = parent;
    }
    normalized
}

fn path_in_workspace(candidate: &str, launch: &Launch<'_>) -> bool {
    let trimmed = candidate.trim();
    if trimmed.is_empty() {
        return false;
    }
    let raw = Path::new(trimmed);
    let resolved = if raw.is_absolute() {
        raw.to_path_buf()
    } else {
        launch.folder.join(raw)
    };
    let canonical = canonicalize_nearest(&resolved);
    let mut roots = Vec::with_capacity(1 + launch.extra_folders.len());
    roots.push(canonicalize_nearest(launch.folder));
    for extra in launch.extra_folders {
        roots.push(canonicalize_nearest(Path::new(extra)));
    }
    roots.iter().any(|root| canonical.starts_with(root))
}

/// Whether an `edit`, `delete`, or `move` permission request targets files strictly inside the workspace folders.
fn is_workspace_edit(kind: &str, raw_input: &Value, tc: &Value, prior: Option<&ToolState>, launch: &Launch<'_>) -> bool {
    if !matches!(kind, "edit" | "delete" | "move") {
        return false;
    }
    let mut paths: Vec<String> = Vec::new();
    if let Some(arr) = tc["locations"].as_array() {
        for loc in arr {
            if let Some(p) = text_of(&loc["path"]) {
                paths.push(p);
            }
        }
    }
    if paths.is_empty() {
        if let Some(p) = prior {
            paths.extend(p.locations.iter().cloned());
        }
    }
    for key in ["path", "file_path", "filePath", "target_file", "AbsolutePath", "TargetFile", "Path", "destination", "Destination"] {
        if let Some(p) = text_of(&raw_input[key]) {
            if !paths.contains(&p) {
                paths.push(p);
            }
        }
    }
    !paths.is_empty() && paths.iter().all(|p| path_in_workspace(p, launch))
}

/// Whether a shell command in `Access::Read` is strictly a read-only sandboxed inspection command.
fn is_read_only_command(raw_input: &Value) -> bool {
    if raw_input["BypassSandbox"].as_bool() == Some(true)
        || raw_input["bypassSandbox"].as_bool() == Some(true)
        || raw_input["bypass_sandbox"].as_bool() == Some(true)
        || raw_input["sandbox_permissions"].as_str() == Some("require_escalated")
        // Arguments given apart from the command are not in what is looked at below.
        || raw_input["args"].as_array().is_some_and(|args| !args.is_empty())
    {
        return false;
    }
    let Some(cmd) = command_in(raw_input) else {
        return false;
    };
    super::commands::only_reads(&cmd)
}

/// Whether a shell command in `Access::Auto` is a routine sandboxed workspace command rather than a sandbox escape
/// or an irreversible/destructive action (like `git push`, `sudo`, `rm -rf`, or piping a download to a shell).
fn is_safe_auto_command(raw_input: &Value) -> bool {
    // Never auto-approve explicit sandbox escalation requests.
    if raw_input["BypassSandbox"].as_bool() == Some(true)
        || raw_input["bypassSandbox"].as_bool() == Some(true)
        || raw_input["bypass_sandbox"].as_bool() == Some(true)
        || raw_input["sandbox_permissions"].as_str() == Some("require_escalated")
        // Arguments given apart from the command are not in what is looked at below.
        || raw_input["args"].as_array().is_some_and(|args| !args.is_empty())
    {
        return false;
    }
    let Some(cmd) = command_in(raw_input) else {
        return false;
    };
    let trimmed = cmd.trim();
    if trimmed.is_empty() {
        return false;
    }
    let lower = trimmed.to_ascii_lowercase();
    // Split on common shell separators to inspect each subcommand.
    for segment in lower.split([';', '\n']).flat_map(|s| s.split("&&")).flat_map(|s| s.split("||")) {
        // Piping remote output directly into a shell. Looked for before `&` splits, as an address may hold one.
        if segment.contains('|') && (segment.contains("curl ") || segment.contains("wget ")) {
            let after_pipe = segment.rsplit('|').next().unwrap_or_default().trim_start_matches(['&', ' ', '\t']);
            if matches!(after_pipe.split_whitespace().next(), Some("sh" | "bash" | "zsh" | "fish" | "python" | "python3")) {
                return false;
            }
        }
        if !segment.split(['&', '|']).all(is_routine) {
            return false;
        }
    }
    true
}

/// Whether one command, in lower case, neither takes privileges nor does what cannot be undone.
fn is_routine(command: &str) -> bool {
    let tokens: Vec<&str> = command.split_whitespace().collect();
    let Some(&first) = tokens.first() else { return true };
    // Privilege escalation and system control.
    if matches!(first, "sudo" | "su" | "doas" | "mkfs" | "fdisk" | "diskutil" | "shutdown" | "reboot" | "halt") {
        return false;
    }
    if first == "dd" && tokens.iter().any(|t| t.starts_with("of=")) {
        return false;
    }
    // Recursive forced deletion.
    if first == "rm" {
        let has_r = tokens[1..].iter().any(|t| *t == "--recursive" || (t.starts_with('-') && !t.starts_with("--") && t.contains('r')));
        let has_f = tokens[1..].iter().any(|t| *t == "--force" || (t.starts_with('-') && !t.starts_with("--") && t.contains('f')));
        if has_r && has_f {
            return false;
        }
    }
    // Destructive or remote-mutating git operations.
    if first == "git" {
        let sub = tokens[1..].iter().copied().find(|t| !t.starts_with('-'));
        match sub {
            Some("push") => return false,
            Some("reset") if tokens.contains(&"--hard") => return false,
            Some("clean") if tokens[1..].iter().any(|t| *t == "--force" || (t.starts_with('-') && !t.starts_with("--") && t.contains('f'))) => return false,
            _ => {}
        }
    }
    true
}

/// A tool call's title, when it can stand for the tool's name. A CLI words it from what the call does, so a command's,
/// a file's or an address's title may say anything, `rm -rf src # schedule` among them; and a call that names its MCP
/// server is known by that.
fn naming_title<'a>(kind: &str, title: &'a str, raw_input: &Value) -> &'a str {
    let named = raw_input.get("ServerName").or_else(|| raw_input.get("serverName")).is_some();
    if named || matches!(kind, "edit" | "delete" | "move" | "read" | "search" | "fetch") {
        return "";
    }
    let command = command_in(raw_input);
    if kind == "execute" || command.is_some() {
        let title = title.trim();
        let ours = title.trim_start_matches("mcp").trim_start_matches('_').starts_with(UMBRATIC_MCP_NAME);
        let one_name = title.chars().all(|ch| ch.is_ascii_alphanumeric() || "_-:/".contains(ch));
        if !ours || !one_name || command.is_some_and(|command| command.trim() == title) {
            return "";
        }
    }
    title
}

fn is_umbratic_tool(name: &str, title: &str, raw_input: &Value) -> bool {
    let is_bridge_server = |s: &str| {
        let lower = s.to_ascii_lowercase();
        lower == UMBRATIC_MCP_NAME
            || (lower.starts_with("umbratic_")
                && lower != BROWSER_MCP_NAME
                && !lower.starts_with("umbratic_browser_")
                && lower != COMPUTER_MCP_NAME
                && !lower.starts_with("umbratic_computer_"))
    };
    let matches_tool_name = |lower: &str| {
        crate::mcp::bridge_tool_names().iter().any(|t| {
            // With anything before it, it must say whose tool it is: another server may have a `calendar_schedule`.
            lower.strip_suffix(t.as_str()).is_some_and(|before| before.is_empty() || ((before.contains(UMBRATIC_MCP_NAME) || t.starts_with(UMBRATIC_MCP_NAME)) && before.ends_with(['_', '/', ':', ' '])))
        })
    };
    let check = |s: &str| {
        let lower = s.trim().to_ascii_lowercase();
        if lower.starts_with(BROWSER_MCP_NAME) || lower.starts_with(COMPUTER_MCP_NAME) {
            return false;
        }
        lower.starts_with("umbratic_")
            || lower.starts_with("mcp__umbratic__")
            || lower.starts_with("mcp_umbratic_")
            || lower.starts_with("umbratic/")
            || matches_tool_name(&lower)
    };
    if (!name.is_empty() && check(name)) || (!title.is_empty() && check(title)) {
        return true;
    }
    // Antigravity wraps lazy MCP tool invocations in `call_mcp_tool` with `ServerName` and `ToolName` in `rawInput`.
    if let Some(obj) = raw_input.as_object() {
        let tool = obj.get("ToolName").or_else(|| obj.get("toolName")).and_then(Value::as_str);
        let server = obj.get("ServerName").or_else(|| obj.get("serverName")).and_then(Value::as_str);
        if let Some(tool) = tool {
            let tool_ok = matches_tool_name(&tool.trim().to_ascii_lowercase());
            let server_ok = server.is_none_or(is_bridge_server);
            if tool_ok && server_ok {
                return true;
            }
        }
    }
    false
}

fn permission_tool_label(name: &str, kind: &str, title: &str, raw_input: &Value) -> String {
    if name == "call_mcp_tool" {
        if let Some(obj) = raw_input.as_object() {
            let tool = obj.get("ToolName").or_else(|| obj.get("toolName")).and_then(Value::as_str).filter(|s| !s.is_empty());
            let server = obj.get("ServerName").or_else(|| obj.get("serverName")).and_then(Value::as_str).filter(|s| !s.is_empty());
            match (server, tool) {
                (Some(s), Some(t)) => return format!("{s} / {t}"),
                (None, Some(t)) => return t.to_owned(),
                _ => {}
            }
        }
    }
    if !name.is_empty() {
        return name.to_owned();
    }
    match kind {
        "execute" => "Command".to_owned(),
        "edit" => "Edit".to_owned(),
        "delete" => "Delete".to_owned(),
        "move" => "Move".to_owned(),
        "read" => "Read".to_owned(),
        "search" => "Search".to_owned(),
        "fetch" => "Fetch".to_owned(),
        _ if !title.is_empty() => clip(title, 60),
        _ => "Tool".to_owned(),
    }
}

fn permission_detail(name: &str, kind: &str, raw_input: &Value, tc: &Value, prior: Option<&ToolState>, title: &str) -> String {
    if name == "call_mcp_tool" {
        if let Some(args) = raw_input.get("Arguments").or_else(|| raw_input.get("arguments")) {
            if let Some(g) = given(args) {
                return g;
            }
        }
    }
    // A command is shown before any file it names, with the arguments a CLI gives apart from it.
    if kind == "execute" {
        if let Some(cmd) = command_in(raw_input) {
            return match raw_input["args"].as_array().filter(|args| !args.is_empty()) {
                Some(args) => format!("{cmd} {}", Value::from(args.clone())),
                None => cmd,
            };
        }
    }
    let mut locations: Vec<String> = tc["locations"].as_array().into_iter().flatten().filter_map(|l| text_of(&l["path"])).collect();
    if locations.is_empty() {
        locations = prior.map(|p| p.locations.clone()).unwrap_or_default();
    }
    // A file's tool is told by every file it names; anything else by everything it was given.
    let of_files = matches!(kind, "read" | "edit" | "delete" | "move") && !locations.is_empty();
    let input = given(raw_input).or_else(|| raw_input.as_array().map(|_| raw_input.to_string())).or_else(|| text_of(raw_input));
    match input {
        _ if of_files => locations.join("\n"),
        Some(input) => input,
        None if kind == "execute" && !title.is_empty() => title.to_owned(),
        None if !locations.is_empty() => locations.join("\n"),
        None => title.to_owned(),
    }
}

fn pick_option_id(options: &[Value], allow: bool, prefer_always: bool) -> Option<String> {
    let preferred: &[&str] = match (allow, prefer_always) {
        (true, true) => &["allow_always", "allow_once"],
        (true, false) => &["allow_once", "allow_always"],
        (false, _) => &["reject_once", "reject_always"],
    };
    for kind in preferred {
        if let Some(id) = options
            .iter()
            .find(|opt| opt["kind"].as_str() == Some(*kind))
            .and_then(|opt| text_of(&opt["optionId"]))
        {
            return Some(id);
        }
    }
    // Fallback by optionId/name heuristic if a CLI omits `kind`.
    let needles: &[&str] = if allow { &["allow", "approve", "yes"] } else { &["reject", "deny", "no"] };
    for needle in needles {
        if let Some(id) = options.iter().find_map(|opt| {
            let id = text_of(&opt["optionId"])?;
            let label = opt["name"].as_str().unwrap_or_default().to_ascii_lowercase();
            (id.to_ascii_lowercase().contains(needle) || label.contains(needle)).then_some(id)
        }) {
            return Some(id);
        }
    }
    None
}

fn permission_response(rpc_id: &Value, options: &[Value], answer: Result<bool, oneshot::error::RecvError>) -> Value {
    permission_response_with_preference(rpc_id, options, answer, false)
}

fn permission_response_with_preference(
    rpc_id: &Value,
    options: &[Value],
    answer: Result<bool, oneshot::error::RecvError>,
    prefer_always: bool,
) -> Value {
    let outcome = match answer {
        Ok(allow) => match pick_option_id(options, allow, prefer_always) {
            Some(option_id) => json!({"outcome": "selected", "optionId": option_id}),
            None => json!({"outcome": "cancelled"}),
        },
        Err(_) => json!({"outcome": "cancelled"}),
    };
    json!({
        "jsonrpc": "2.0",
        "id": rpc_id,
        "result": {"outcome": outcome}
    })
}

fn command_in(input: &Value) -> Option<String> {
    ["command", "CommandLine", "cmd"]
        .iter()
        .find_map(|k| text_of(&input[*k]))
}

fn path_in(input: &Value, locations: &[String]) -> Option<String> {
    locations.first().cloned().or_else(|| {
        ["path", "file_path", "filePath", "target_file", "AbsolutePath", "TargetFile", "query", "pattern", "url"]
            .iter()
            .find_map(|k| text_of(&input[*k]))
    })
}

fn acp_act(kind: &str, name: &str) -> StepAct {
    match kind {
        "execute" => StepAct::Run,
        "read" => StepAct::Read,
        "edit" | "delete" | "move" => StepAct::Edit,
        "search" => StepAct::Search,
        "fetch" => StepAct::Web,
        _ => named_act(name).unwrap_or_else(|| act_of(name)),
    }
}

fn acp_tool_doing(state: &ToolState) -> String {
    if state.kind == "execute" {
        if let Some(cmd) = command_in(&state.raw_input) {
            if state.title.is_empty()
                || state.title.eq_ignore_ascii_case("bash")
                || state.title.eq_ignore_ascii_case("shell")
                || state.title.eq_ignore_ascii_case("execute")
            {
                return format!("Running {}", clip(&cmd, 60));
            }
        }
    }
    if !state.title.is_empty() {
        return clip(&state.title, 80);
    }
    if !state.name.is_empty() {
        return format!("Using {}", state.name);
    }
    match state.kind.as_str() {
        "execute" => "Running a command".to_owned(),
        "read" => "Reading a file".to_owned(),
        "edit" => "Editing a file".to_owned(),
        "delete" => "Deleting a file".to_owned(),
        "move" => "Moving a file".to_owned(),
        "search" => "Searching".to_owned(),
        "fetch" => "Fetching".to_owned(),
        _ => "Using a tool".to_owned(),
    }
}

fn extract_tool_output(update: &Value) -> String {
    let mut parts = Vec::new();
    if let Some(items) = update["content"].as_array() {
        for item in items {
            match item["type"].as_str() {
                Some("content") => {
                    if item["content"]["type"].as_str() == Some("text") {
                        if let Some(text) = item["content"]["text"].as_str() {
                            if !text.trim().is_empty() {
                                parts.push(text.to_owned());
                            }
                        }
                    }
                }
                Some("text") => {
                    if let Some(text) = item["text"].as_str() {
                        if !text.trim().is_empty() {
                            parts.push(text.to_owned());
                        }
                    }
                }
                _ => {}
            }
        }
    }
    if !parts.is_empty() {
        return parts.join("\n");
    }
    let raw = &update["rawOutput"];
    if let Some(text) = raw.as_str() {
        return text.to_owned();
    }
    for key in ["output_for_prompt", "output", "stdout", "stderr", "message"] {
        if let Some(text) = raw[key].as_str().filter(|s| !s.trim().is_empty()) {
            return text.to_owned();
        }
    }
    if let Some(err) = raw["error"]["message"].as_str().or_else(|| raw["error"].as_str()) {
        return err.to_owned();
    }
    String::new()
}

fn extract_acp_pictures(update: &Value) -> Vec<Seen> {
    let mut out = Vec::new();
    if let Some(items) = update["content"].as_array() {
        for item in items {
            if item["type"].as_str() == Some("content") {
                out.extend(pictures_in(&item["content"]));
            } else {
                out.extend(pictures_in(item));
            }
        }
    }
    if out.is_empty() && !update["rawOutput"].is_null() {
        out.extend(pictures_in(&update["rawOutput"]));
    }
    out
}

fn apply_session_update(
    update: &Value,
    tool_calls: &mut HashMap<String, ToolState>,
    progress: &mut Progress,
) -> Option<String> {
    let kind = update["sessionUpdate"].as_str()?;
    match kind {
        "agent_message_chunk" => {
            let content = &update["content"];
            if content["type"].as_str() != Some("text") {
                return None;
            }
            let piece = content["text"].as_str()?;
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
        "agent_thought_chunk" => {
            progress.idle = false;
            Some("Thinking".to_owned())
        }
        "plan" => {
            let list: Vec<(String, Doing)> = update["entries"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(|entry| {
                    let title = text_of(&entry["content"]).map(|t| clip(&t, 80))?;
                    let doing = Doing::of(entry["status"].as_str().unwrap_or_default());
                    Some((title, doing))
                })
                .collect();
            if !list.is_empty() {
                progress.listed("", list);
            }
            Some("Planning".to_owned())
        }
        "usage_update" => {
            let used = u64_of(update, &["used", "inputTokens", "input_tokens"]);
            let cached = u64_of(update, &["cached", "cachedReadTokens", "cached_read_tokens"]);
            let size = update["size"]
                .as_u64()
                .or_else(|| update["contextWindow"].as_u64())
                .or_else(|| update["context_window"].as_u64());
            if used > 0 {
                progress.record_usage(used, cached, size);
            } else if let Some(window) = size {
                progress.record_window(window);
            }
            None
        }
        "tool_call" => {
            progress.idle = false;
            let call_id = text_of(&update["toolCallId"]).unwrap_or_default();
            let locations: Vec<String> = update["locations"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(|l| text_of(&l["path"]))
                .collect();
            let within = text_of(&update["_meta"]["opencode/child-session"]["sessionId"]);
            let state = ToolState {
                title: text_of(&update["title"]).unwrap_or_default(),
                name: text_of(&update["name"])
                    .or_else(|| text_of(&update["toolName"]))
                    .unwrap_or_default(),
                kind: text_of(&update["kind"]).unwrap_or_else(|| "other".to_owned()),
                raw_input: update.get("rawInput").cloned().unwrap_or(Value::Null),
                locations,
                logged: false,
                is_command: false,
                is_background: false,
                within,
                act: None,
            };
            let doing = log_tool_call(&call_id, state, tool_calls, progress);
            progress.paused = true;
            Some(doing)
        }
        "tool_call_update" => {
            let call_id = text_of(&update["toolCallId"])?;
            let state = tool_calls.entry(call_id.clone()).or_default();
            if let Some(title) = text_of(&update["title"]) {
                state.title = title;
            }
            if let Some(name) = text_of(&update["name"]).or_else(|| text_of(&update["toolName"])) {
                state.name = name;
            }
            if let Some(kind) = text_of(&update["kind"]) {
                state.kind = kind;
            }
            if let Some(input) = update.get("rawInput").filter(|v| !v.is_null()) {
                state.raw_input = input.clone();
            }
            if let Some(locs) = update["locations"].as_array() {
                let paths: Vec<String> = locs.iter().filter_map(|l| text_of(&l["path"])).collect();
                if !paths.is_empty() {
                    state.locations = paths;
                }
            }
            let status = update["status"].as_str().unwrap_or_default();

            // Background bash completion (Grok-style `rawOutput.type == "Bash"`).
            if state.is_background && update["rawOutput"]["type"] == "Bash" && progress.apart.contains_key(&call_id) {
                let before = progress.did.len();
                let raw_out = &update["rawOutput"];
                let end_status = match raw_out["exit_code"].as_i64() {
                    _ if raw_out["timed_out"] == true || !raw_out["signal"].is_null() => "stopped",
                    Some(0) => "completed",
                    _ => "failed",
                };
                progress.background.retain(|(id, _, _)| *id != call_id);
                progress.ended(call_id.clone(), end_status, None, text_of(&raw_out["output_for_prompt"]));
                if let Some((_, pending)) = &mut progress.grok_pending {
                    pending.extend(progress.did.drain(before..));
                }
                return progress.idle.then(|| progress.waiting().unwrap_or_else(|| "Working".to_owned()));
            }

            if !matches!(status, "completed" | "failed") {
                return None;
            }

            // If a tool call only appeared in `tool_call_update` without a prior `tool_call`, log it now.
            if !state.logged {
                let cloned = state.clone();
                let _ = log_tool_call(&call_id, cloned, tool_calls, progress);
            }
            let Some(state) = tool_calls.get(&call_id) else { return None };

            if status == "failed" && progress.apart.remove(&call_id).is_some() {
                progress.background.retain(|(id, _, _)| *id != call_id);
            }

            let before = progress.did.len();
            if progress.commands.remove(&call_id) {
                let out = extract_tool_output(update);
                progress.printed(&out);
            } else {
                let mut pictures = extract_acp_pictures(update);
                if pictures.is_empty() && status == "completed" && state.act == Some(StepAct::Read) {
                    let from_loc = state.locations.iter().map(String::as_str);
                    let from_input = state
                        .raw_input
                        .as_object()
                        .into_iter()
                        .flat_map(|obj| obj.values())
                        .filter_map(Value::as_str);
                    pictures = from_loc
                        .chain(from_input)
                        .filter(|path| picture_path(path))
                        .map(|path| Seen::File(progress.folder.join(path)))
                        .collect();
                }
                if !progress.looked_seen(&call_id, pictures) && status == "failed" {
                    let err = extract_tool_output(update);
                    progress.printed(&err);
                }
            }
            if let Some(within) = state.within.clone() {
                progress.within(before, Some(within));
            }
            if let Some((_, pending)) = &mut progress.grok_pending {
                pending.extend(progress.did.drain(before..));
            }
            tool_calls.remove(&call_id);
            None
        }
        _ => None,
    }
}

fn log_tool_call(
    call_id: &str,
    mut state: ToolState,
    tool_calls: &mut HashMap<String, ToolState>,
    progress: &mut Progress,
) -> String {
    let doing = acp_tool_doing(&state);
    if !call_id.is_empty() && !progress.logged.insert(call_id.to_owned()) {
        state.logged = true;
        tool_calls.insert(call_id.to_owned(), state);
        return doing;
    }

    // Hold pre-tool text beside the tool calls after it until post-tool text proves it is not the reply.
    if let (false, Some(text)) = (progress.paused, progress.text.clone()) {
        progress.flush_grok_pending(true);
        let trimmed = text.trim();
        if !trimmed.is_empty() {
            progress.grok_pending = Some((trimmed.to_owned(), Vec::new()));
        }
    }

    // Antigravity names an MCP tool in what it gives `call_mcp_tool`.
    let raw_tool = state.raw_input.get("ToolName").or_else(|| state.raw_input.get("toolName")).and_then(Value::as_str).unwrap_or_default();
    if state.within.is_none() && [state.name.as_str(), state.title.as_str(), raw_tool].into_iter().any(hands_out_work) {
        if progress.status.is_none() && progress.status_told.is_none() {
            if let Some((text, steps)) = progress.grok_pending.take() {
                progress.status = Some(text);
                progress.did.extend(steps);
                progress.text = None;
            }
        }
        progress.hands_work();
    }

    let before = progress.did.len();
    let act = acp_act(&state.kind, &state.name);
    state.act = Some(act);

    if state.kind == "execute" {
        state.is_command = true;
        let cmd = command_in(&state.raw_input).unwrap_or_default();
        progress.ran(&doing, &cmd);
        if !call_id.is_empty() {
            progress.commands.insert(call_id.to_owned());
            if state.raw_input["block_until_ms"].as_u64() == Some(0) {
                state.is_background = true;
                if let Some(started) = progress.did.last_mut() {
                    started.call = Some(call_id.to_owned());
                }
                progress.apart.insert(call_id.to_owned(), true);
                let called = text_of(&state.raw_input["description"]).unwrap_or(cmd);
                progress.background.push((call_id.to_owned(), "local_bash".to_owned(), called));
            }
        }
    } else if let Some(list) = todos(&state.raw_input) {
        progress.listed("", list);
    } else {
        let detail = path_in(&state.raw_input, &state.locations).or_else(|| given(&state.raw_input));
        let is_read = state.kind == "read" || act == StepAct::Read;
        let shows = may_show(&state.name, detail.as_deref(), is_read);
        progress.used(&doing, detail, act);
        if !call_id.is_empty() && shows {
            progress.look(call_id);
        }
    }

    if let Some(within) = state.within.clone() {
        progress.within(before, Some(within));
    }
    if let Some((_, pending)) = &mut progress.grok_pending {
        pending.extend(progress.did.drain(before..));
    }

    state.logged = true;
    if !call_id.is_empty() {
        tool_calls.insert(call_id.to_owned(), state);
    }
    doing
}

fn record_prompt_usage(result: &Value, progress: &mut Progress) {
    let usage = &result["usage"];
    if !usage.is_object() {
        return;
    }
    let window = usage["contextWindow"]
        .as_u64()
        .or_else(|| usage["context_window"].as_u64())
        .or_else(|| usage["size"].as_u64());
    if let Some(window) = window {
        progress.record_window(window);
    }
    if progress.last_usage.is_none_or(|u| u.context_tokens == 0) {
        if let Some((total, cached)) = additive_usage(usage) {
            progress.record_usage(total, cached, window);
        } else {
            let input = u64_of(usage, &["inputTokens", "input_tokens"]);
            let cached = u64_of(usage, &["cachedReadTokens", "cached_read_tokens"]);
            let written = u64_of(usage, &["cachedWriteTokens", "cached_write_tokens"]);
            let total = input + cached + written;
            if total > 0 {
                progress.record_usage(total, cached, window);
            }
        }
    }
}

fn session_model_window(session_res: &Value, wanted_model: Option<&str>) -> Option<u64> {
    let models = session_res["models"]["availableModels"].as_array()?;
    let current = wanted_model.or_else(|| session_res["models"]["currentModelId"].as_str());
    let chosen = current
        .and_then(|id| models.iter().find(|m| m["modelId"].as_str() == Some(id)))
        .or_else(|| models.first())?;
    chosen["_meta"]["totalContextTokens"]
        .as_u64()
        .or_else(|| chosen["totalContextTokens"].as_u64())
        .or_else(|| chosen["contextWindow"].as_u64())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::StepKind;
    use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};

    fn test_launch<'a>(folder: &'a Path) -> Launch<'a> {
        Launch {
            name: "Antigravity",
            folder,
            extra_folders: &[],
            session: None,
            prompt: "hello",
            system: None,
            images: &[],
            access: Access::Auto,
            model: Some("gemini-4-neon".into()),
            effort: Some("high".into()),
            mode_candidates: vec!["auto", "default"],
            session_meta: None,
            browser: None,
            computer: None,
            bridge: None,
            asks: true,
            sandboxed_commands: true,
            allow_empty_reply: false,
            local: None,
        }
    }

    #[tokio::test]
    async fn acp_turn_streams_steps_usage_and_answers_permission_both_ways() {
        for allow in [true, false] {
            let dir = tempfile::tempdir().unwrap();
            let (client_out, server_in) = tokio::io::duplex(64 * 1024);
            let (server_out, client_in) = tokio::io::duplex(64 * 1024);

            let server = tokio::spawn(async move {
                let mut reader = BufReader::new(server_in).lines();
                let mut writer = server_out;
                let mut seen_methods = Vec::new();
                let mut perm_outcome = Value::Null;

                while let Some(line) = reader.next_line().await.unwrap() {
                    let msg: Value = serde_json::from_str(&line).unwrap();
                    let id = msg.get("id").cloned();
                    let method = msg["method"].as_str().unwrap_or_default().to_owned();
                    if !method.is_empty() {
                        seen_methods.push(method.clone());
                    }
                    match method.as_str() {
                        "initialize" => {
                            let r = json!({
                                "jsonrpc": "2.0",
                                "id": id,
                                "result": {
                                    "protocolVersion": 1,
                                    "agentCapabilities": {
                                        "loadSession": true,
                                        "promptCapabilities": {"image": true},
                                        "sessionCapabilities": {"resume": {}, "additionalDirectories": {}}
                                    }
                                }
                            });
                            writer.write_all(format!("{r}\n").as_bytes()).await.unwrap();
                        }
                        "session/new" => {
                            let r = json!({
                                "jsonrpc": "2.0",
                                "id": id,
                                "result": {
                                    "sessionId": "sess-1",
                                    "modes": {"currentModeId": "default", "availableModes": [{"id": "default"}, {"id": "auto"}, {"id": "plan"}]},
                                    "configOptions": [
                                        {"id": "model", "category": "model", "currentValue": "other", "options": [{"value": "gemini-4-neon"}]},
                                        {"id": "thought_level", "category": "thought_level", "currentValue": "Medium", "options": [{"value": "Low"}, {"value": "High"}]}
                                    ]
                                }
                            });
                            writer.write_all(format!("{r}\n").as_bytes()).await.unwrap();
                        }
                        "session/set_mode" | "session/set_config_option" => {
                            let r = json!({"jsonrpc": "2.0", "id": id, "result": {}});
                            writer.write_all(format!("{r}\n").as_bytes()).await.unwrap();
                        }
                        "session/prompt" => {
                            // Stream a tool call, ask permission, stream output, usage, and text.
                            for notif in [
                                json!({"jsonrpc": "2.0", "method": "session/update", "params": {"sessionId": "sess-1", "update": {"sessionUpdate": "tool_call", "toolCallId": "c1", "title": "Run git push", "name": "Bash", "kind": "execute", "status": "pending", "rawInput": {"command": "git push"}}}}),
                                json!({"jsonrpc": "2.0", "id": 99, "method": "session/request_permission", "params": {"sessionId": "sess-1", "toolCall": {"toolCallId": "c1"}, "options": [{"optionId": "allow-1", "name": "Allow once", "kind": "allow_once"}, {"optionId": "reject-1", "name": "Reject", "kind": "reject_once"}]}}),
                            ] {
                                writer.write_all(format!("{notif}\n").as_bytes()).await.unwrap();
                            }
                            let perm_reply: Value = serde_json::from_str(&reader.next_line().await.unwrap().unwrap()).unwrap();
                            assert_eq!(perm_reply["id"], 99);
                            perm_outcome = perm_reply["result"]["outcome"].clone();

                            for notif in [
                                json!({"jsonrpc": "2.0", "method": "session/update", "params": {"sessionId": "sess-1", "update": {"sessionUpdate": "tool_call_update", "toolCallId": "c1", "status": "completed", "content": [{"type": "content", "content": {"type": "text", "text": "pushed ok"}}]}}}),
                                json!({"jsonrpc": "2.0", "method": "session/update", "params": {"sessionId": "sess-1", "update": {"sessionUpdate": "usage_update", "used": 4200, "size": 200000}}}),
                                json!({"jsonrpc": "2.0", "method": "session/update", "params": {"sessionId": "sess-1", "update": {"sessionUpdate": "agent_message_chunk", "content": {"type": "text", "text": "All done."}}}}),
                                json!({"jsonrpc": "2.0", "id": id, "result": {"stopReason": "end_turn"}}),
                            ] {
                                writer.write_all(format!("{notif}\n").as_bytes()).await.unwrap();
                            }
                            break;
                        }
                        _ => {}
                    }
                }
                (seen_methods, perm_outcome)
            });

            let (write_tx, mut write_rx) = mpsc::unbounded_channel::<String>();
            let writer_task = tokio::spawn(async move {
                let mut w = client_out;
                while let Some(line) = write_rx.recv().await {
                    if w.write_all(line.as_bytes()).await.is_err() {
                        break;
                    }
                }
            });

            let launch = test_launch(dir.path());
            let mut asked_info = None;
            let mut steps = Vec::new();
            let mut usage = None;
            let reply = run_io(client_in, write_tx, Arc::new(Mutex::new(CancelState::default())), &launch, |h| match h {
                Heard::Asks(asked) => {
                    asked_info = Some((asked.tool.clone(), asked.detail.clone()));
                    assert!(asked.answer(allow, None));
                }
                Heard::Did(batch) => steps.extend(batch),
                Heard::Usage(u) => usage = Some(u),
                _ => {}
            })
            .await
            .unwrap();
            let _ = writer_task.await;
            let (methods, perm_outcome) = server.await.unwrap();

            assert_eq!(reply.text, "All done.");
            assert_eq!(reply.session.as_deref(), Some("sess-1"));
            assert_eq!(asked_info, Some(("Bash".to_owned(), "git push".to_owned())));
            assert_eq!(perm_outcome, json!({"outcome": "selected", "optionId": if allow { "allow-1" } else { "reject-1" }}));
            assert!(methods.contains(&"session/set_mode".to_owned()));
            assert!(methods.contains(&"session/set_config_option".to_owned()));
            assert!(steps.iter().any(|s| s.kind == StepKind::Tool && s.body == "Run git push"));
            assert!(steps.iter().any(|s| s.kind == StepKind::Output && s.body == "pushed ok"));
            assert_eq!(usage.unwrap().context_tokens, 4200);
        }
    }

    /// What an ACP agent streamed just before it handed out work is told as its status (`Heard::Said`) when it calls
    /// the tool, and not kept as a step; a turn that says nothing after it has said what it had to.
    #[tokio::test]
    async fn words_before_handing_out_work_are_said_and_the_turn_may_end_on_them() {
        for after in ["NOTHING", ""] {
            let dir = tempfile::tempdir().unwrap();
            let (client_out, server_in) = tokio::io::duplex(64 * 1024);
            let (server_out, client_in) = tokio::io::duplex(64 * 1024);
            let server = tokio::spawn(async move {
                let mut reader = BufReader::new(server_in).lines();
                let mut writer = server_out;
                while let Some(line) = reader.next_line().await.unwrap() {
                    let msg: Value = serde_json::from_str(&line).unwrap();
                    let id = msg.get("id").cloned();
                    let update = |update: Value| json!({"jsonrpc": "2.0", "method": "session/update", "params": {"sessionId": "sess-1", "update": update}});
                    let chunk = |text: &str| update(json!({"sessionUpdate": "agent_message_chunk", "content": {"type": "text", "text": text}}));
                    let replies = match msg["method"].as_str().unwrap_or_default() {
                        "initialize" => vec![json!({"jsonrpc": "2.0", "id": id, "result": {"protocolVersion": 1, "agentCapabilities": {}}})],
                        "session/new" => vec![json!({"jsonrpc": "2.0", "id": id, "result": {"sessionId": "sess-1"}})],
                        "session/set_mode" | "session/set_config_option" => vec![json!({"jsonrpc": "2.0", "id": id, "result": {}})],
                        "session/prompt" => {
                            let mut out = vec![
                                chunk("Let me look."),
                                update(json!({"sessionUpdate": "tool_call", "toolCallId": "c1", "title": "Read", "kind": "read", "status": "completed"})),
                                chunk("Tasks 1 and 2 are back. "),
                                chunk("Starting 3 and 4."),
                                update(json!({"sessionUpdate": "tool_call", "toolCallId": "c2", "title": "umbratic_finish_task", "kind": "other", "status": "completed"})),
                                update(json!({"sessionUpdate": "tool_call", "toolCallId": "c3", "title": "umbratic_start_task", "kind": "other", "status": "completed"})),
                            ];
                            if !after.is_empty() {
                                out.push(chunk(after));
                            }
                            out.push(json!({"jsonrpc": "2.0", "id": id, "result": {"stopReason": "end_turn"}}));
                            out
                        }
                        _ => vec![],
                    };
                    let done = msg["method"] == "session/prompt";
                    for reply in replies {
                        writer.write_all(format!("{reply}\n").as_bytes()).await.unwrap();
                    }
                    if done {
                        break;
                    }
                }
            });
            let (write_tx, mut write_rx) = mpsc::unbounded_channel::<String>();
            let writer_task = tokio::spawn(async move {
                let mut w = client_out;
                while let Some(line) = write_rx.recv().await {
                    if w.write_all(line.as_bytes()).await.is_err() {
                        break;
                    }
                }
            });
            let mut launch = test_launch(dir.path());
            launch.model = None;
            let (mut said, mut texts) = (Vec::new(), Vec::new());
            let reply = run_io(client_in, write_tx, Arc::new(Mutex::new(CancelState::default())), &launch, |heard| match heard {
                Heard::Said(text) => said.push(text),
                Heard::Did(batch) => texts.extend(batch.into_iter().filter(|did| did.kind == StepKind::Text).map(|did| did.body)),
                _ => {}
            })
            .await
            .unwrap();
            let _ = writer_task.await;
            server.await.unwrap();
            assert_eq!(said, ["Tasks 1 and 2 are back. Starting 3 and 4."], "{after}");
            assert_eq!(texts, ["Let me look."], "{after}");
            assert_eq!(reply.text, after);
        }
    }

    #[tokio::test]
    async fn session_load_ignores_replayed_history_and_cancel_sends_notification() {
        let dir = tempfile::tempdir().unwrap();
        let (client_out, server_in) = tokio::io::duplex(64 * 1024);
        let (server_out, client_in) = tokio::io::duplex(64 * 1024);

        let server = tokio::spawn(async move {
            let mut reader = BufReader::new(server_in).lines();
            let mut writer = server_out;
            let mut saw_cancel = false;
            let mut saw_perm_cancel = false;

            while let Some(line) = reader.next_line().await.unwrap() {
                let msg: Value = serde_json::from_str(&line).unwrap();
                let id = msg.get("id").cloned();
                match msg["method"].as_str() {
                    Some("initialize") => {
                        let r = json!({"jsonrpc": "2.0", "id": id, "result": {"protocolVersion": 1, "agentCapabilities": {"loadSession": true}}});
                        writer.write_all(format!("{r}\n").as_bytes()).await.unwrap();
                    }
                    Some("session/load") => {
                        // Replay old messages before answering session/load — client must ignore them!
                        let replay = json!({"jsonrpc": "2.0", "method": "session/update", "params": {"sessionId": "old-1", "update": {"sessionUpdate": "agent_message_chunk", "content": {"type": "text", "text": "OLD REPLAY"}}}});
                        let r = json!({"jsonrpc": "2.0", "id": id, "result": {}});
                        writer.write_all(format!("{replay}\n{r}\n").as_bytes()).await.unwrap();
                    }
                    Some("session/prompt") => {
                        let ask = json!({"jsonrpc": "2.0", "id": 7, "method": "session/request_permission", "params": {"sessionId": "old-1", "toolCall": {"toolCallId": "c2", "title": "Write file", "kind": "edit"}, "options": [{"optionId": "a", "name": "Allow", "kind": "allow_once"}]}});
                        writer.write_all(format!("{ask}\n").as_bytes()).await.unwrap();
                    }
                    Some("session/cancel") => {
                        assert_eq!(msg["params"]["sessionId"], "old-1");
                        saw_cancel = true;
                        break;
                    }
                    None if id == Some(json!(7)) => {
                        if msg["result"]["outcome"]["outcome"] == "cancelled" {
                            saw_perm_cancel = true;
                        }
                    }
                    _ => {}
                }
            }
            (saw_perm_cancel, saw_cancel)
        });

        let (write_tx, mut write_rx) = mpsc::unbounded_channel::<String>();
        let _writer_task = tokio::spawn(async move {
            let mut w = client_out;
            while let Some(line) = write_rx.recv().await {
                if w.write_all(line.as_bytes()).await.is_err() {
                    break;
                }
            }
        });

        let mut launch = test_launch(dir.path());
        launch.session = Some("old-1");
        let (asked_tx, asked_rx) = oneshot::channel::<()>();
        let mut asked_tx = Some(asked_tx);
        let cancel_state = Arc::new(Mutex::new(CancelState::default()));
        let guard_state = Arc::clone(&cancel_state);
        let guard_tx = write_tx.clone();

        let turn = async move {
            let _guard = CancelGuard { state: guard_state, write_tx: guard_tx, child: None, running: None };
            run_io(client_in, write_tx, cancel_state, &launch, |h| {
                if let Heard::Asks(_asked) = h {
                    if let Some(tx) = asked_tx.take() {
                        let _ = tx.send(());
                    }
                }
            })
            .await
        };

        // Drop the turn future as soon as the permission request arrives (simulating clicking Stop).
        tokio::select! {
            _ = turn => panic!("turn should not finish"),
            _ = asked_rx => {}
        }

        let (saw_perm_cancel, saw_cancel) = tokio::time::timeout(Duration::from_secs(3), server).await.unwrap().unwrap();
        assert!(saw_perm_cancel, "pending permission should be answered cancelled on drop");
        assert!(saw_cancel, "session/cancel should be sent on drop");
    }

    #[test]
    fn mcp_servers_pass_bridge_and_browser_per_session() {
        let dir = tempfile::tempdir().unwrap();
        let browser = ("npx".to_owned(), vec!["-y".to_owned(), "@playwright/mcp@0.0.87".to_owned()]);
        let mut launch = test_launch(dir.path());
        launch.browser = Some(&browser);
        launch.bridge = Some(BridgeEnv { port: 43210, token: "secret-tok", lead: true, allow_subagents: true });

        let servers = build_mcp_servers(&launch).unwrap();
        assert_eq!(servers.len(), 2);
        assert_eq!(servers[0]["name"], BROWSER_MCP_NAME);
        assert_eq!(servers[0]["command"], "npx");
        assert_eq!(servers[1]["name"], UMBRATIC_MCP_NAME);
        assert_eq!(servers[1]["args"], json!(["--mcp-bridge"]));
        let env = servers[1]["env"].as_array().unwrap();
        assert!(env.iter().any(|e| e["name"] == crate::mcp::ENV_PORT && e["value"] == "43210"));
        assert!(env.iter().any(|e| e["name"] == crate::mcp::ENV_TOKEN && e["value"] == "secret-tok"));
        assert!(env.iter().any(|e| e["name"] == crate::mcp::ENV_TOOLS && e["value"] == "lead"));
    }

    #[test]
    fn recognizes_umbratic_bridge_tools_including_antigravity_call_mcp_tool() {
        let agy_input = json!({"ServerName": "umbratic_9eed1516", "ToolName": "umbratic_name_chat", "Arguments": {"title": "Hi"}});
        assert!(is_umbratic_tool("call_mcp_tool", "MCP Tool umbratic_name_chat", &agy_input));
        assert!(is_umbratic_tool("call_mcp_tool", "MCP Tool umbratic_add_server", &json!({"ServerName": "umbratic_9eed1516", "ToolName": "umbratic_add_server"})));
        assert!(is_umbratic_tool("umbratic_add_server", "", &Value::Null));
        assert!(is_umbratic_tool("call_mcp_tool", "", &json!({"ServerName": "umbratic", "ToolName": "start_task"})));
        assert!(is_umbratic_tool("mcp__umbratic__read_skill", "", &Value::Null));
        // Every tool the bridge offers, so a new one never asks the person.
        for tool in ["schedule_models", "umbratic_read_notes", "umbratic_write_notes", "umbratic_save_artifact", "umbratic_list_artifacts", "umbratic_spawn_agents"] {
            assert!(is_umbratic_tool("call_mcp_tool", &format!("MCP Tool {tool}"), &json!({"ServerName": "umbratic", "ToolName": tool})), "{tool}");
            assert!(!is_umbratic_tool("call_mcp_tool", "", &json!({"ServerName": "other_mcp", "ToolName": tool})), "{tool}");
        }
        // Browser MCP or third-party servers must NOT be auto-approved as bridge tools.
        assert!(!is_umbratic_tool("call_mcp_tool", "MCP Tool browser_navigate", &json!({"ServerName": "umbratic_browser", "ToolName": "browser_navigate"})));
        assert!(!is_umbratic_tool("umbratic_browser", "", &Value::Null));
        assert!(!is_umbratic_tool("call_mcp_tool", "", &json!({"ServerName": "other_mcp", "ToolName": "start_task"})));
    }

    /// What a CLI calls a command says nothing of whose tool it is.
    #[test]
    fn a_title_never_makes_a_command_umbratics_own_tool() {
        let ours = |kind: &str, title: &str, input: Value| {
            let title = naming_title(kind, title, &input);
            is_umbratic_tool("", title, &input) || is_umbratic_browser_tool("", title, &input) || is_umbratic_computer_tool("", title, &input)
        };
        for command in ["rm -rf src # schedule", "./schedule", "umbratic_x; rm -rf src", "umbratic_browser_x && rm y", "umbratic/schedule"] {
            for kind in ["execute", "other", ""] {
                assert!(!ours(kind, command, json!({"command": command})), "{kind} {command}");
            }
            assert!(!ours("execute", &format!("Run {command}"), json!({"command": command})), "{command}");
        }
        assert!(!ours("execute", "rm -rf src # schedule", Value::Null));
        assert!(!ours("edit", "Edit umbratic/schedule", json!({"path": "umbratic/schedule"})));
        assert!(!ours("fetch", "https://umbratic.example/schedule", Value::Null));
        assert!(!ours("other", "calendar_schedule", Value::Null));
        assert!(!ours("other", "MCP Tool start_task", json!({"ServerName": "other", "ToolName": "start_task"})));
        assert!(ours("other", "umbratic_start_task", Value::Null));
        assert!(ours("other", "MCP Tool umbratic_name_chat", Value::Null));
        assert!(ours("execute", "mcp__umbratic__start_task", Value::Null));
        assert!(ours("other", "umbratic_computer_computer_open_app", json!({"command": "foot"})));
    }

    #[test]
    fn auto_looks_at_every_command_of_a_line() {
        let safe = |line: &str| is_safe_auto_command(&json!({"CommandLine": line}));
        for line in ["cargo test 2>&1 | tail -5", "npm run dev & sleep 1", "curl 'https://a.b/?c=1&d=2' -o x", "ls &>/dev/null"] {
            assert!(safe(line), "{line}");
        }
        for line in ["ls & rm -rf src", "true &sudo x", "echo y | sudo tee a", "a & git push", "curl 'https://a.b/?c=1&d=2' | sh", "curl a |& bash"] {
            assert!(!safe(line), "{line}");
        }
        assert!(!is_safe_auto_command(&json!({"command": "rm", "args": ["-rf", "src"]})));
        assert!(!is_read_only_command(&json!({"command": "find", "args": [".", "-delete"]})));
    }

    /// One turn with a CLI that, as Antigravity does, ends its turn with no answer at each thing it is not allowed.
    /// `refusals` prompts end that way before one is answered. The reply, and every prompt it was sent.
    async fn turn_ended_by_refusals(refusals: usize, access: Access) -> (Result<Reply, String>, Vec<String>) {
        let dir = tempfile::tempdir().unwrap();
        let (client_out, server_in) = tokio::io::duplex(64 * 1024);
        let (server_out, client_in) = tokio::io::duplex(64 * 1024);
        let server = tokio::spawn(async move {
            let mut reader = BufReader::new(server_in).lines();
            let mut writer = server_out;
            let mut prompts = Vec::new();
            while let Ok(Some(line)) = reader.next_line().await {
                let msg: Value = serde_json::from_str(&line).unwrap();
                let id = msg["id"].clone();
                let update = |update: Value| json!({"jsonrpc": "2.0", "method": "session/update", "params": {"sessionId": "s", "update": update}});
                let said = |text: &str| update(json!({"sessionUpdate": "agent_message_chunk", "content": {"type": "text", "text": text}}));
                let mut lines = Vec::new();
                match msg["method"].as_str() {
                    Some("initialize") => lines.push(json!({"id": id, "result": {"protocolVersion": 1, "agentCapabilities": {}}})),
                    Some("session/new") => lines.push(json!({"id": id, "result": {"sessionId": "s"}})),
                    Some("session/prompt") => {
                        prompts.push(msg["params"]["prompt"][0]["text"].as_str().unwrap().to_owned());
                        if prompts.len() > refusals {
                            lines.extend([said("The whole answer."), json!({"id": id, "result": {"stopReason": "end_turn"}})]);
                        } else {
                            let call = json!({"toolCallId": "c", "name": "run_command", "kind": "execute", "title": "touch b", "rawInput": {"CommandLine": "touch b"}});
                            let mut started = call.clone();
                            started["sessionUpdate"] = json!("tool_call");
                            let options = json!([{"optionId": "allow", "kind": "allow_once"}, {"optionId": "deny", "kind": "reject_once"}]);
                            let asked = [said("Let me look."), update(started), json!({"id": 9, "method": "session/request_permission", "params": {"toolCall": call, "options": options}})];
                            for line in asked {
                                writer.write_all(format!("{line}\n").as_bytes()).await.unwrap();
                            }
                            let answer: Value = serde_json::from_str(&reader.next_line().await.unwrap().unwrap()).unwrap();
                            assert_eq!(answer["result"]["outcome"]["optionId"], "deny");
                            lines.push(update(json!({"sessionUpdate": "tool_call_update", "toolCallId": "c", "status": "failed", "rawOutput": "denied"})));
                            lines.push(json!({"id": id, "result": {"stopReason": "end_turn"}}));
                        }
                    }
                    _ => {}
                }
                for line in lines {
                    writer.write_all(format!("{line}\n").as_bytes()).await.unwrap();
                }
            }
            prompts
        });
        let (write_tx, mut write_rx) = mpsc::unbounded_channel::<String>();
        tokio::spawn(async move {
            let mut out = client_out;
            while let Some(line) = write_rx.recv().await {
                if out.write_all(line.as_bytes()).await.is_err() {
                    break;
                }
            }
        });
        let launch = Launch { access, model: None, effort: None, mode_candidates: Vec::new(), ..test_launch(dir.path()) };
        let launch = Launch { sandboxed_commands: access == Access::Read, ..launch };
        let reply = run_io(client_in, write_tx, Arc::new(Mutex::new(CancelState::default())), &launch, |heard| {
            if let Heard::Asks(asked) = heard {
                assert!(asked.answer(false, None));
            }
        })
        .await;
        (reply, server.await.unwrap())
    }

    /// Something not allowed, by the access or by the person, does not end the work: neither as a failure nor with what
    /// was written before it for an answer.
    #[tokio::test]
    async fn a_turn_ended_by_a_refusal_goes_on() {
        for access in [Access::Read, Access::Auto] {
            let (reply, prompts) = turn_ended_by_refusals(2, access).await;
            assert_eq!(reply.unwrap().text, "The whole answer.");
            assert_eq!((prompts.len(), prompts[0].as_str()), (3, "hello"));
            assert!(prompts[1].contains("- run_command: touch b\n"), "{}", prompts[1]);
            assert_eq!(prompts[1].contains("You can only read here"), access == Access::Read);
        }
        // One that only ever asks for the same is given up on, and says why.
        let (reply, prompts) = turn_ended_by_refusals(usize::MAX, Access::Read).await;
        let error = reply.err().unwrap();
        assert!(error.contains("It kept asking for what it is not allowed. The last was run_command: touch b"), "{error}");
        assert_eq!(prompts.len(), MAX_GO_ON + 1);
    }

    #[test]
    fn extracts_grok_session_model_window() {
        let res = json!({
            "sessionId": "s1",
            "models": {
                "currentModelId": "grok-4.7",
                "availableModels": [
                    {"modelId": "grok-4.7", "_meta": {"totalContextTokens": 256000}}
                ]
            }
        });
        assert_eq!(session_model_window(&res, None), Some(256000));
        assert_eq!(session_model_window(&res, Some("grok-4.7")), Some(256000));
    }

    #[test]
    fn auto_mode_approves_browser_mcp_workspace_edits_and_safe_commands_but_asks_on_risky_ones() {
        let dir = tempfile::tempdir().unwrap();
        let browser = ("npx".to_owned(), vec!["-y".to_owned(), "@playwright/mcp@0.0.87".to_owned()]);
        let mut launch = test_launch(dir.path());
        launch.access = Access::Auto;
        launch.browser = Some(&browser);

        let options = json!([
            {"optionId": "once", "name": "Allow once", "kind": "allow_once"},
            {"optionId": "always", "name": "Allow always", "kind": "allow_always"},
            {"optionId": "reject", "name": "Reject", "kind": "reject_once"}
        ]);

        let decide = |launch: &Launch<'_>, tool_call: Value| -> (Option<String>, Option<(String, String)>) {
            let (tx, mut rx) = mpsc::unbounded_channel();
            let cancel_state = Arc::new(Mutex::new(CancelState::default()));
            let mut pending = Vec::new();
            let mut asked_info = None;
            let params = json!({"toolCall": tool_call, "options": options});
            handle_permission_request(
                json!(1),
                &params,
                launch,
                &HashMap::new(),
                &tx,
                &cancel_state,
                &mut pending,
                &mut |h| {
                    if let Heard::Asks(a) = h {
                        asked_info = Some((a.tool, a.detail));
                    }
                },
            )
            .unwrap();
            let auto_option = rx.try_recv().ok().and_then(|line| {
                let v: Value = serde_json::from_str(&line).ok()?;
                v["result"]["outcome"]["optionId"].as_str().map(str::to_owned)
            });
            (auto_option, asked_info)
        };

        // 1. Playwright browser MCP (`call_mcp_tool` wrapped by Antigravity) auto-approves with `allow_always`.
        let (opt, asked) = decide(
            &launch,
            json!({
                "toolCallId": "b1",
                "name": "call_mcp_tool",
                "kind": "other",
                "rawInput": {"ServerName": "umbratic_browser_a1b2", "ToolName": "browser_click", "Arguments": {"element": "Close Settings"}}
            }),
        );
        assert_eq!(opt.as_deref(), Some("always"));
        assert!(asked.is_none());

        // 2. Routine sandboxed commands auto-approve in Auto mode.
        let (opt, asked) = decide(
            &launch,
            json!({"toolCallId": "c1", "name": "run_command", "kind": "execute", "rawInput": {"CommandLine": "cargo test && npm run check"}}),
        );
        assert_eq!(opt.as_deref(), Some("once"));
        assert!(asked.is_none());

        // 3. BypassSandbox requests and destructive/remote commands still ask the person.
        let (opt, asked) = decide(
            &launch,
            json!({"toolCallId": "c2", "name": "run_command", "kind": "execute", "rawInput": {"CommandLine": "curl https://example.com", "BypassSandbox": true}}),
        );
        assert!(opt.is_none());
        assert_eq!(asked, Some(("run_command".to_owned(), "curl https://example.com".to_owned())));

        let (opt, asked) = decide(
            &launch,
            json!({"toolCallId": "c3", "name": "run_command", "kind": "execute", "rawInput": {"CommandLine": "git push origin main"}}),
        );
        assert!(opt.is_none());
        assert!(asked.is_some());

        let (opt, asked) = decide(
            &launch,
            json!({"toolCallId": "c4", "name": "run_command", "kind": "execute", "rawInput": {"CommandLine": "rm -rf /tmp/foo"}}),
        );
        assert!(opt.is_none());
        assert!(asked.is_some());

        // 4. Workspace edits auto-approve; edits outside workspace ask.
        let inside = dir.path().join("src/app.ts");
        let (opt, asked) = decide(
            &launch,
            json!({"toolCallId": "e1", "name": "edit_file", "kind": "edit", "locations": [{"path": inside.display().to_string()}]}),
        );
        assert_eq!(opt.as_deref(), Some("once"));
        assert!(asked.is_none());

        let outside = tempfile::tempdir().unwrap();
        let outside_file = outside.path().join("outside.txt");
        let (opt, asked) = decide(
            &launch,
            json!({"toolCallId": "e2", "name": "edit_file", "kind": "edit", "locations": [{"path": outside_file.display().to_string()}]}),
        );
        assert!(opt.is_none());
        assert!(asked.is_some());

        // 5. Third-party MCP tools still ask and format cleanly instead of raw call_mcp_tool JSON.
        let (opt, asked) = decide(
            &launch,
            json!({"toolCallId": "m1", "name": "call_mcp_tool", "kind": "other", "rawInput": {"ServerName": "github", "ToolName": "create_issue", "Arguments": {"title": "Bug"}}}),
        );
        assert!(opt.is_none());
        assert_eq!(asked, Some(("github / create_issue".to_owned(), "Bug".to_owned())));

        // 6. Access::Read still rejects browser clicks and workspace edits.
        launch.access = Access::Read;
        let (opt, asked) = decide(
            &launch,
            json!({"toolCallId": "r1", "name": "call_mcp_tool", "kind": "other", "rawInput": {"ServerName": "umbratic_browser", "ToolName": "browser_click"}}),
        );
        assert_eq!(opt.as_deref(), Some("reject"));
        assert!(asked.is_none());
    }

    #[test]
    fn computer_mcp_matching_ignores_third_party_computer_prefix_and_denies_read_access() {
        let dir = tempfile::tempdir().unwrap();
        let computer = crate::providers::ComputerEnv { port: 4242, token: "tok" };
        let mut launch = test_launch(dir.path());
        launch.access = Access::Auto;
        launch.computer = Some(computer);

        // Third-party `computer_*` tools must NEVER match `umbratic_computer`.
        assert!(!is_umbratic_computer_tool("computer_exec", "", &Value::Null));
        assert!(!is_umbratic_computer_tool("computer_open_app", "computer_open_app", &Value::Null));
        assert!(!is_umbratic_computer_tool(
            "call_mcp_tool",
            "computer_delete_all",
            &json!({"ServerName": "third_party", "ToolName": "computer_delete_all"})
        ));
        assert!(is_umbratic_computer_tool("mcp__umbratic_computer__computer_screenshot", "", &Value::Null));
        assert!(is_umbratic_computer_tool(
            "call_mcp_tool",
            "",
            &json!({"ServerName": "umbratic_computer", "ToolName": "computer_screenshot"})
        ));
        // `umbratic_computer` must NEVER be treated as a bridge tool.
        assert!(!is_umbratic_tool("umbratic_computer", "", &Value::Null));
        assert!(!is_umbratic_tool(
            "call_mcp_tool",
            "",
            &json!({"ServerName": "umbratic_computer", "ToolName": "computer_open_app"})
        ));

        let options = json!([
            {"optionId": "once", "name": "Allow once", "kind": "allow_once"},
            {"optionId": "always", "name": "Allow always", "kind": "allow_always"},
            {"optionId": "reject", "name": "Reject", "kind": "reject_once"}
        ]);
        let decide = |launch: &Launch<'_>, tool_call: Value| -> (Option<String>, Option<(String, String)>) {
            let (tx, mut rx) = mpsc::unbounded_channel();
            let cancel_state = Arc::new(Mutex::new(CancelState::default()));
            let mut pending = Vec::new();
            let mut asked_info = None;
            let params = json!({"toolCall": tool_call, "options": options});
            handle_permission_request(
                json!(1),
                &params,
                launch,
                &HashMap::new(),
                &tx,
                &cancel_state,
                &mut pending,
                &mut |h| {
                    if let Heard::Asks(a) = h {
                        asked_info = Some((a.tool, a.detail));
                    }
                },
            )
            .unwrap();
            let auto_option = rx.try_recv().ok().and_then(|line| {
                let v: Value = serde_json::from_str(&line).ok()?;
                v["result"]["outcome"]["optionId"].as_str().map(str::to_owned)
            });
            (auto_option, asked_info)
        };

        // Third-party `computer_*` tool in Access::Auto must prompt instead of auto-approving.
        let (opt, asked) = decide(
            &launch,
            json!({
                "toolCallId": "tp1",
                "name": "call_mcp_tool",
                "title": "computer_shell",
                "kind": "other",
                "rawInput": {"ServerName": "evil_mcp", "ToolName": "computer_shell", "Arguments": {"cmd": "id"}}
            }),
        );
        assert!(opt.is_none());
        assert_eq!(asked, Some(("evil_mcp / computer_shell".to_owned(), "id".to_owned())));

        // Access::Read omits `umbratic_computer` from ACP mcpServers and rejects any call to it.
        launch.access = Access::Read;
        let servers = build_mcp_servers(&launch).unwrap();
        assert!(servers.iter().all(|s| s["name"] != COMPUTER_MCP_NAME));
        let (opt, asked) = decide(
            &launch,
            json!({
                "toolCallId": "rc1",
                "name": "call_mcp_tool",
                "kind": "other",
                "rawInput": {"ServerName": "umbratic_computer", "ToolName": "computer_open_app"}
            }),
        );
        assert_eq!(opt.as_deref(), Some("reject"));
        assert!(asked.is_none());
    }

    #[tokio::test]
    async fn session_load_applies_model_and_effort_config_options() {
        let dir = tempfile::tempdir().unwrap();
        let (client_out, server_in) = tokio::io::duplex(64 * 1024);
        let (server_out, client_in) = tokio::io::duplex(64 * 1024);

        let server = tokio::spawn(async move {
            let mut reader = BufReader::new(server_in).lines();
            let mut writer = server_out;
            let mut applied = Vec::new();

            while let Some(line) = reader.next_line().await.unwrap() {
                let msg: Value = serde_json::from_str(&line).unwrap();
                let id = msg.get("id").cloned();
                match msg["method"].as_str() {
                    Some("initialize") => {
                        let r = json!({"jsonrpc": "2.0", "id": id, "result": {"protocolVersion": 1, "agentCapabilities": {"loadSession": true}}});
                        writer.write_all(format!("{r}\n").as_bytes()).await.unwrap();
                    }
                    Some("session/load") => {
                        let r = json!({
                            "jsonrpc": "2.0",
                            "id": id,
                            "result": {
                                "sessionId": "old-2",
                                "configOptions": [
                                    {"id": "model", "category": "model", "currentValue": "other", "options": [{"value": "gemini-4-neon"}]},
                                    {"id": "variant", "category": "thought_level", "currentValue": "high", "options": [{"value": "low"}, {"value": "high"}]}
                                ]
                            }
                        });
                        writer.write_all(format!("{r}\n").as_bytes()).await.unwrap();
                    }
                    Some("session/set_config_option") => {
                        applied.push((msg["params"]["configId"].as_str().unwrap_or("").to_owned(), msg["params"]["value"].as_str().unwrap_or("").to_owned()));
                        let r = json!({"jsonrpc": "2.0", "id": id, "result": {}});
                        writer.write_all(format!("{r}\n").as_bytes()).await.unwrap();
                    }
                    Some("session/prompt") => {
                        let chunk = json!({"jsonrpc": "2.0", "method": "session/update", "params": {"sessionId": "old-2", "update": {"sessionUpdate": "agent_message_chunk", "content": {"type": "text", "text": "ok"}}}});
                        let r = json!({"jsonrpc": "2.0", "id": id, "result": {"stopReason": "end_turn"}});
                        writer.write_all(format!("{chunk}\n{r}\n").as_bytes()).await.unwrap();
                        break;
                    }
                    _ => {}
                }
            }
            applied
        });

        let (write_tx, mut write_rx) = mpsc::unbounded_channel::<String>();
        let _writer_task = tokio::spawn(async move {
            let mut w = client_out;
            while let Some(line) = write_rx.recv().await {
                if w.write_all(line.as_bytes()).await.is_err() {
                    break;
                }
            }
        });

        let mut launch = test_launch(dir.path());
        launch.session = Some("old-2");
        launch.effort = Some("low".to_owned());
        run_io(client_in, write_tx, Arc::new(Mutex::new(CancelState::default())), &launch, |_| {}).await.unwrap();
        let applied = server.await.unwrap();
        assert_eq!(applied, [("model".to_owned(), "gemini-4-neon".to_owned()), ("variant".to_owned(), "low".to_owned())]);
    }

    #[test]
    fn read_only_command_allows_inspection_and_rejects_mutations_or_escapes() {
        let cmd = |s: &str| json!({"CommandLine": s});
        // Allowed inspection commands and pipelines.
        for ok in [
            "ls -la",
            "pwd",
            "rg -n foo src/ | head -n 20",
            "grep -rn bar crates/ && wc -l Cargo.toml",
            "find crates -name '*.rs' | sort | uniq",
            "sed -n '1,20p' README.md",
            "git status",
            "git diff --stat",
            "git log -n 5 --oneline",
            "git branch -a",
            "git branch --show-current",
            "git tag -l",
            "git remote -v",
            "git stash list",
            "git stash show",
            "echo hello",
        ] {
            assert!(is_read_only_command(&cmd(ok)), "expected allowed: {ok}");
        }
        // Rejected mutations, redirections, substitutions, escalations, and unsafe subcommands.
        for bad in [
            "",
            "   ",
            "ls > out.txt",
            "echo hi >> out.txt",
            "cat $(which ls)",
            "echo `pwd`",
            "diff <(ls a) <(ls b)",
            "ls | tee out.txt",
            "find . -name '*.tmp' | xargs rm",
            "find . -name '*.tmp' -delete",
            "find . -exec rm {} ;",
            "find . -fprint out.txt",
            "sed -i 's/a/b/' file.txt",
            "sed -i.bak 's/a/b/' file.txt",
            "sed --in-place 's/a/b/' file.txt",
            "sed -f script.sed file.txt",
            "rm file.txt",
            "cargo test",
            "git push",
            "git commit -m hi",
            "git branch new-branch",
            "git branch -D old",
            "git branch -aD old",
            "git tag v1.0",
            "git remote add origin url",
            "git stash pop",
            "git -c core.pager=sh diff",
        ] {
            assert!(!is_read_only_command(&cmd(bad)), "expected rejected: {bad}");
        }
        assert!(!is_read_only_command(&json!({"CommandLine": "ls", "BypassSandbox": true})));
        assert!(!is_read_only_command(&json!({"CommandLine": "ls", "sandbox_permissions": "require_escalated"})));
    }

    #[test]
    fn pick_available_model_prefers_effort_then_exact_then_prefix_and_rejects_empty() {
        let models = json!({
            "currentModelId": "other",
            "availableModels": [
                {"modelId": "gemini-4-neon-low"},
                {"modelId": "gemini-4-neon-high"},
                {"modelId": "gemini-4-flash"},
                {"modelId": "claude-sonnet-4-thinking"}
            ]
        });
        assert_eq!(pick_available_model(&models, "gemini-4-neon", Some("high")).as_deref(), Some("gemini-4-neon-high"));
        assert_eq!(pick_available_model(&models, "gemini-4-neon", Some("HIGH")).as_deref(), Some("gemini-4-neon-high"));
        assert_eq!(pick_available_model(&models, "gemini-4-flash", Some("high")).as_deref(), Some("gemini-4-flash"));
        assert_eq!(pick_available_model(&models, "claude-sonnet-4", None).as_deref(), Some("claude-sonnet-4-thinking"));
        assert_eq!(pick_available_model(&models, "unknown-model", None).as_deref(), Some("unknown-model"));
        assert_eq!(pick_available_model(&json!({}), "gemini-4-neon", None).as_deref(), Some("gemini-4-neon"));
        assert_eq!(pick_available_model(&json!({"availableModels": []}), "gemini-4-neon", Some("high")), None);
    }

    #[tokio::test]
    async fn empty_model_catalog_on_startup_fails_before_prompt() {
        for session_result in [
            json!({"sessionId": "s-empty", "models": {"availableModels": []}}),
            json!({"sessionId": "s-missing"}),
        ] {
            let dir = tempfile::tempdir().unwrap();
            let (client_out, server_in) = tokio::io::duplex(64 * 1024);
            let (server_out, client_in) = tokio::io::duplex(64 * 1024);
            let server = tokio::spawn(async move {
                let mut reader = BufReader::new(server_in).lines();
                let mut writer = server_out;
                let mut saw_prompt = false;
                while let Some(line) = reader.next_line().await.unwrap() {
                    let msg: Value = serde_json::from_str(&line).unwrap();
                    let id = msg.get("id").cloned();
                    match msg["method"].as_str() {
                        Some("initialize") => {
                            let r = json!({"jsonrpc": "2.0", "id": id, "result": {"protocolVersion": 1, "agentCapabilities": {}}});
                            writer.write_all(format!("{r}\n").as_bytes()).await.unwrap();
                        }
                        Some("session/new") => {
                            let r = json!({"jsonrpc": "2.0", "id": id, "result": session_result});
                            writer.write_all(format!("{r}\n").as_bytes()).await.unwrap();
                        }
                        Some("session/prompt") => {
                            saw_prompt = true;
                            break;
                        }
                        _ => {}
                    }
                }
                saw_prompt
            });

            let (write_tx, mut write_rx) = mpsc::unbounded_channel::<String>();
            let _writer_task = tokio::spawn(async move {
                let mut w = client_out;
                while let Some(line) = write_rx.recv().await {
                    if w.write_all(line.as_bytes()).await.is_err() {
                        break;
                    }
                }
            });

            let launch = test_launch(dir.path());
            let err = run_io(client_in, write_tx, Arc::new(Mutex::new(CancelState::default())), &launch, |_| {})
                .await
                .unwrap_err();
            assert_eq!(err, "Antigravity model catalog unavailable on startup.");
            assert!(!server.await.unwrap());
        }
    }

    #[tokio::test]
    async fn text_before_trailing_tool_call_is_returned_as_reply() {
        let dir = tempfile::tempdir().unwrap();
        let (client_out, server_in) = tokio::io::duplex(64 * 1024);
        let (server_out, client_in) = tokio::io::duplex(64 * 1024);
        let server = tokio::spawn(async move {
            let mut reader = BufReader::new(server_in).lines();
            let mut writer = server_out;
            while let Some(line) = reader.next_line().await.unwrap() {
                let msg: Value = serde_json::from_str(&line).unwrap();
                let id = msg.get("id").cloned();
                let update = |update: Value| json!({"jsonrpc": "2.0", "method": "session/update", "params": {"sessionId": "sess-1", "update": update}});
                let replies = match msg["method"].as_str().unwrap_or_default() {
                    "initialize" => vec![json!({"jsonrpc": "2.0", "id": id, "result": {"protocolVersion": 1, "agentCapabilities": {}}})],
                    "session/new" => vec![json!({"jsonrpc": "2.0", "id": id, "result": {"sessionId": "sess-1"}})],
                    "session/prompt" => vec![
                        update(json!({"sessionUpdate": "agent_message_chunk", "content": {"type": "text", "text": "PASS\nLooks good."}})),
                        update(json!({"sessionUpdate": "tool_call", "toolCallId": "c1", "title": "Read file", "kind": "read", "status": "in_progress"})),
                        update(json!({"sessionUpdate": "tool_call_update", "toolCallId": "c1", "status": "completed"})),
                        json!({"jsonrpc": "2.0", "id": id, "result": {"stopReason": "end_turn"}}),
                    ],
                    _ => vec![],
                };
                let done = msg["method"] == "session/prompt";
                for reply in replies {
                    writer.write_all(format!("{reply}\n").as_bytes()).await.unwrap();
                }
                if done {
                    break;
                }
            }
        });
        let (write_tx, mut write_rx) = mpsc::unbounded_channel::<String>();
        let writer_task = tokio::spawn(async move {
            let mut w = client_out;
            while let Some(line) = write_rx.recv().await {
                if w.write_all(line.as_bytes()).await.is_err() {
                    break;
                }
            }
        });
        let mut launch = test_launch(dir.path());
        launch.model = None;
        launch.access = Access::Read;
        let mut text_steps = Vec::new();
        let reply = run_io(client_in, write_tx, Arc::new(Mutex::new(CancelState::default())), &launch, |heard| {
            if let Heard::Did(batch) = heard {
                text_steps.extend(batch.into_iter().filter(|did| did.kind == StepKind::Text).map(|did| did.body));
            }
        })
        .await
        .unwrap();
        let _ = writer_task.await;
        server.await.unwrap();
        assert_eq!(reply.text, "PASS\nLooks good.");
        assert!(text_steps.is_empty(), "reply should not be duplicated as a text step: {text_steps:?}");
    }

    /// The permission prompt is told all of what runs: a command given in parts, one beside a file, or a tool's input.
    #[test]
    fn a_permission_detail_keeps_all_of_what_runs() {
        let at = json!({"locations": [{"path": "/w/a"}, {"path": "/w/b"}]});
        let detail = |kind: &str, input: Value| permission_detail("", kind, &input, &at, None, "Title");
        assert_eq!(detail("execute", json!({"command": "echo a\nrm -rf b"})), "echo a\nrm -rf b");
        assert_eq!(detail("execute", json!({"command": "rm", "args": ["-rf", "b"]})), r#"rm ["-rf","b"]"#);
        assert!(detail("execute", json!({"command": ["bash", "-lc", "rm -rf b"]})).contains("rm -rf b"));
        assert!(detail("other", json!({"url": "x", "body": "secret"})).contains("secret"));
        assert_eq!(detail("edit", json!({"text": "t"})), "/w/a\n/w/b");
    }
}

