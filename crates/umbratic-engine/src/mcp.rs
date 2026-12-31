//! Built-in stdio MCP server (`umbratic-engine --mcp-bridge`): the tools Umbratic gives a DM's agent and a
//! channel's lead.
//!
//! The CLI runs with `umbratic` registered as an MCP stdio server and receives `UMBRATIC_BRIDGE_PORT`, an ephemeral
//! `UMBRATIC_BRIDGE_TOKEN` and `UMBRATIC_BRIDGE_TOOLS` in its process environment. A DM's agent gets
//! `umbratic_list_providers` and `umbratic_spawn_agents`; a channel's lead gets `start_task`, `message_task`,
//! `finish_task`, `stop_task`, `read_skill`, `save_skill`, `schedule`, `unschedule` and
//! `list_schedules`; both get the peer tools and `umbratic_add_server`; a CLI run without them (a worker, a
//! reviewer) gets none. Each call is forwarded over loopback TCP (`127.0.0.1`) to the live engine.

use std::time::Duration;

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use tokio::io::{AsyncBufReadExt, AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt, BufReader};
use tokio::net::TcpStream;

/// Env var carrying the active engine's loopback bridge port.
pub const ENV_PORT: &str = "UMBRATIC_BRIDGE_PORT";
/// Env var carrying the per-run bearer token for the loopback bridge.
pub const ENV_TOKEN: &str = "UMBRATIC_BRIDGE_TOKEN";
/// Env var naming the tools the CLI gets: `lead` for a channel's lead, `dm` for a DM's agent.
pub const ENV_TOOLS: &str = "UMBRATIC_BRIDGE_TOOLS";
/// Env var carrying the active engine's loopback port for `--mcp-computer`.
pub const ENV_COMPUTER_PORT: &str = "UMBRATIC_COMPUTER_PORT";
/// Env var carrying the per-turn bearer token for `--mcp-computer`.
pub const ENV_COMPUTER_TOKEN: &str = "UMBRATIC_COMPUTER_TOKEN";
/// MCP server name registered in provider configs.
pub const SERVER_NAME: &str = "umbratic";
/// MCP server name registered for Umbratic's background computer-use tools.
pub const COMPUTER_SERVER_NAME: &str = "umbratic_computer";

const SUPPORTED_PROTOCOL_VERSION: &str = "2024-11-05";
const MAX_FRAME_BYTES: usize = 8 * 1024 * 1024;
/// Maximum number of parallel subagents accepted in a single `umbratic_spawn_agents` call.
pub const MAX_AGENTS_PER_CALL: usize = 8;

/// Specification of one subagent requested by a Direct-mode CLI via `umbratic_spawn_agents`.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct SpawnAgentSpec {
    /// Target CLI provider id (`claude`, `codex`, `antigravity`, `grok`); defaults to the caller's CLI.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub provider: Option<String>,
    /// Optional model id on the target provider; defaults to that provider's configured default.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    /// Optional reasoning effort its model takes (e.g. `low`, `medium`, `high`, `xhigh`, `max`); defaults to the
    /// caller's own effort when its model takes that, else the CLI's own.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub effort: Option<String>,
    /// Task prompt for the subagent.
    pub prompt: String,
    /// When `true`, forces read-only tool access even if the parent Direct session has write/full access.
    #[serde(default, alias = "read_only")]
    pub read_only: bool,
    /// Optional short role label shown in chat/threads.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub label: Option<String>,
}

/// JSON-line request sent from `--mcp-bridge` to the engine's loopback bridge listener.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "camelCase")]
pub enum BridgeRequest {
    ListProviders {
        token: String,
    },
    SpawnAgents {
        token: String,
        agents: Vec<SpawnAgentSpec>,
    },
    NameChat {
        token: String,
        title: String,
    },
    StartTask {
        token: String,
        title: String,
        prompt: String,
        writes: bool,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        worker: Option<String>,
        /// Umbratic's skills whose bodies go under the prompt.
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        skills: Vec<String>,
    },
    MessageTask {
        token: String,
        task: String,
        body: String,
    },
    FinishTask {
        token: String,
        task: String,
    },
    StopTask {
        token: String,
        task: String,
    },
    ReadSkill {
        token: String,
        name: String,
    },
    SaveSkill {
        token: String,
        name: String,
        description: String,
        body: String,
    },
    Schedule {
        token: String,
        title: String,
        prompt: String,
        /// As `automations::read` takes it.
        schedule: Value,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        skills: Vec<String>,
        /// Optional single model (`{provider, model, effort?}`) to run instead of the channel's team.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        model: Option<Value>,
    },
    Unschedule {
        token: String,
        id: String,
    },
    ListSchedules {
        token: String,
    },
    ScheduleModels {
        token: String,
    },
    ListPeers {
        token: String,
    },
    ReadPeer {
        token: String,
        peer: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        limit: Option<usize>,
    },
    MessagePeer {
        token: String,
        peer: String,
        message: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        wait: Option<bool>,
    },
    /// Adds a server over SSH under Environments and sets Umbratic up there (`remote/ssh.rs`).
    AddServer {
        token: String,
        ssh: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        name: Option<String>,
        /// The private key file to sign in with, when not the person's SSH's own.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        key: Option<String>,
    },
    /// Reads the current project's Notes.
    ReadNotes {
        token: String,
    },
    /// Replaces or appends to the current project's Notes, only when explicitly asked by the person.
    WriteNotes {
        token: String,
        content: String,
        #[serde(default)]
        append: bool,
    },
    /// Lists the current project's artifacts.
    ListArtifacts {
        token: String,
    },
    /// Keeps a file as an artifact of the current project, or the next version of one.
    SaveArtifact {
        token: String,
        title: String,
        path: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        id: Option<String>,
    },
    /// Background computer-use tools (`--mcp-computer`, authorized only by a turn's computer token).
    ComputerListWindows {
        token: String,
    },
    ComputerOpenApp {
        token: String,
        command: String,
        #[serde(default)]
        args: Vec<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        app: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        cwd: Option<String>,
        #[serde(default)]
        env: std::collections::HashMap<String, String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        width: Option<u32>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        height: Option<u32>,
    },
    ComputerAttachWindow {
        token: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        window_id: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        app: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        title: Option<String>,
    },
    ComputerScreenshot {
        token: String,
        session_id: String,
    },
    ComputerClick {
        token: String,
        session_id: String,
        x: i32,
        y: i32,
        #[serde(default)]
        button: crate::computer::MouseButton,
        #[serde(default = "one_click")]
        clicks: u8,
        #[serde(default = "default_true")]
        screenshot: bool,
    },
    ComputerMove {
        token: String,
        session_id: String,
        x: i32,
        y: i32,
        #[serde(default)]
        screenshot: bool,
    },
    ComputerDrag {
        token: String,
        session_id: String,
        x1: i32,
        y1: i32,
        x2: i32,
        y2: i32,
        #[serde(default = "default_true")]
        screenshot: bool,
    },
    ComputerScroll {
        token: String,
        session_id: String,
        x: i32,
        y: i32,
        #[serde(default)]
        delta_x: i32,
        #[serde(default)]
        delta_y: i32,
        #[serde(default = "default_true")]
        screenshot: bool,
    },
    ComputerType {
        token: String,
        session_id: String,
        text: String,
        #[serde(default = "default_true")]
        screenshot: bool,
    },
    ComputerPressKey {
        token: String,
        session_id: String,
        key: String,
        #[serde(default = "default_true")]
        screenshot: bool,
    },
    ComputerWait {
        token: String,
        session_id: String,
        ms: u64,
    },
    ComputerClose {
        token: String,
        session_id: String,
    },
}

fn one_click() -> u8 {
    1
}

fn default_true() -> bool {
    true
}

impl BridgeRequest {
    pub fn is_computer(&self) -> bool {
        matches!(
            self,
            BridgeRequest::ComputerListWindows { .. }
                | BridgeRequest::ComputerOpenApp { .. }
                | BridgeRequest::ComputerAttachWindow { .. }
                | BridgeRequest::ComputerScreenshot { .. }
                | BridgeRequest::ComputerClick { .. }
                | BridgeRequest::ComputerMove { .. }
                | BridgeRequest::ComputerDrag { .. }
                | BridgeRequest::ComputerScroll { .. }
                | BridgeRequest::ComputerType { .. }
                | BridgeRequest::ComputerPressKey { .. }
                | BridgeRequest::ComputerWait { .. }
                | BridgeRequest::ComputerClose { .. }
        )
    }

    pub fn token(&self) -> &str {
        match self {
            BridgeRequest::ListProviders { token }
            | BridgeRequest::ListSchedules { token }
            | BridgeRequest::ScheduleModels { token }
            | BridgeRequest::ListPeers { token }
            | BridgeRequest::ReadNotes { token }
            | BridgeRequest::ListArtifacts { token }
            | BridgeRequest::ComputerListWindows { token } => token,
            BridgeRequest::SpawnAgents { token, .. }
            | BridgeRequest::NameChat { token, .. }
            | BridgeRequest::WriteNotes { token, .. }
            | BridgeRequest::SaveArtifact { token, .. }
            | BridgeRequest::StartTask { token, .. }
            | BridgeRequest::MessageTask { token, .. }
            | BridgeRequest::FinishTask { token, .. }
            | BridgeRequest::StopTask { token, .. }
            | BridgeRequest::ReadSkill { token, .. }
            | BridgeRequest::SaveSkill { token, .. }
            | BridgeRequest::Schedule { token, .. }
            | BridgeRequest::Unschedule { token, .. }
            | BridgeRequest::ReadPeer { token, .. }
            | BridgeRequest::MessagePeer { token, .. }
            | BridgeRequest::AddServer { token, .. }
            | BridgeRequest::ComputerOpenApp { token, .. }
            | BridgeRequest::ComputerAttachWindow { token, .. }
            | BridgeRequest::ComputerScreenshot { token, .. }
            | BridgeRequest::ComputerClick { token, .. }
            | BridgeRequest::ComputerMove { token, .. }
            | BridgeRequest::ComputerDrag { token, .. }
            | BridgeRequest::ComputerScroll { token, .. }
            | BridgeRequest::ComputerType { token, .. }
            | BridgeRequest::ComputerPressKey { token, .. }
            | BridgeRequest::ComputerWait { token, .. }
            | BridgeRequest::ComputerClose { token, .. } => token,
        }
    }
}

/// Optional image attachment returned alongside text from a bridge tool (e.g. window screenshot).
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BridgeImage {
    pub data: String,
    pub mime_type: String,
}

/// JSON-line response returned from the engine's loopback bridge listener to `--mcp-bridge` / `--mcp-computer`.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BridgeResponse {
    pub ok: bool,
    pub text: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub image: Option<BridgeImage>,
}

impl BridgeResponse {
    pub fn ok(text: impl Into<String>) -> Self {
        BridgeResponse { ok: true, text: text.into(), image: None }
    }

    pub fn err(text: impl Into<String>) -> Self {
        BridgeResponse { ok: false, text: text.into(), image: None }
    }

    pub fn with_image(text: impl Into<String>, data: String, mime_type: impl Into<String>) -> Self {
        BridgeResponse {
            ok: true,
            text: text.into(),
            image: Some(BridgeImage { data, mime_type: mime_type.into() }),
        }
    }
}

/// Constant-time comparison for loopback bearer tokens.
pub fn ct_eq(a: &[u8], b: &[u8]) -> bool {
    let mut diff = usize::from(a.len() != b.len());
    for i in 0..a.len().min(b.len()) {
        diff |= usize::from(a[i] ^ b[i]);
    }
    diff == 0
}

#[derive(Debug, Deserialize)]
struct JsonRpcRequest {
    #[serde(default)]
    id: Option<Value>,
    method: String,
    #[serde(default)]
    params: Value,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct CallToolParams {
    name: String,
    #[serde(default)]
    arguments: Value,
}

#[derive(Debug, Deserialize)]
struct SpawnAgentsArgs {
    agents: Vec<SpawnAgentSpec>,
}

/// The tools a CLI is given.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Tools {
    Dm,
    DmNoSubagents,
    Lead,
    Computer,
}

enum BridgeConfig {
    Ready { port: u16, token: String, tools: Tools },
    Unavailable(String),
}

impl BridgeConfig {
    fn from_env() -> Self {
        let port_raw = std::env::var(ENV_PORT).ok().filter(|value| !value.trim().is_empty());
        let token = std::env::var(ENV_TOKEN).ok().filter(|value| !value.trim().is_empty());
        let tools = match std::env::var(ENV_TOOLS).ok().as_deref() {
            Some("lead") => Tools::Lead,
            Some("dm_no_subagents") => Tools::DmNoSubagents,
            _ => Tools::Dm,
        };
        match (port_raw, token) {
            (Some(port_str), Some(token)) => match port_str.trim().parse::<u16>() {
                Ok(port) if port > 0 => Self::Ready { port, token, tools },
                _ => Self::Unavailable(format!("Invalid {ENV_PORT} value.")),
            },
            _ => Self::Unavailable("Umbratic tools are only active inside a running DM or a channel's lead.".to_owned()),
        }
    }

    fn from_computer_env() -> Self {
        let port_raw = std::env::var(ENV_COMPUTER_PORT).ok().filter(|value| !value.trim().is_empty());
        let token = std::env::var(ENV_COMPUTER_TOKEN).ok().filter(|value| !value.trim().is_empty());
        match (port_raw, token) {
            (Some(port_str), Some(token)) => match port_str.trim().parse::<u16>() {
                Ok(port) if port > 0 => Self::Ready { port, token, tools: Tools::Computer },
                _ => Self::Unavailable(format!("Invalid {ENV_COMPUTER_PORT} value.")),
            },
            _ => Self::Unavailable("Computer use is only active inside a running agent turn with Computer use enabled.".to_owned()),
        }
    }
}

/// Entrypoint for `umbratic-engine --mcp-bridge`.
pub async fn run_bridge() -> Result<(), String> {
    let config = BridgeConfig::from_env();
    let stdin = tokio::io::stdin();
    let stdout = tokio::io::stdout();
    serve_stdio(stdin, stdout, config).await
}

/// Entrypoint for `umbratic-engine --mcp-computer`.
pub async fn run_computer_bridge() -> Result<(), String> {
    let config = BridgeConfig::from_computer_env();
    let stdin = tokio::io::stdin();
    let stdout = tokio::io::stdout();
    serve_stdio(stdin, stdout, config).await
}

type BridgeConn = (BufReader<tokio::net::tcp::OwnedReadHalf>, tokio::net::tcp::OwnedWriteHalf);

async fn serve_stdio<R, W>(reader: R, mut writer: W, config: BridgeConfig) -> Result<(), String>
where
    R: AsyncRead + Unpin,
    W: AsyncWrite + Unpin,
{
    let mut reader = BufReader::new(reader);
    let mut conn: Option<BridgeConn> = None;
    loop {
        let Some((payload, content_length)) = read_frame(&mut reader).await? else {
            break;
        };
        if let Some(reply) = handle_payload(&payload, &config, &mut conn).await {
            write_frame(&mut writer, &reply, content_length).await?;
        }
    }
    Ok(())
}

async fn read_frame<R: AsyncRead + Unpin>(reader: &mut BufReader<R>) -> Result<Option<(String, bool)>, String> {
    let mut first = String::new();
    loop {
        first.clear();
        let bytes = read_limited_line(reader, &mut first, MAX_FRAME_BYTES).await?;
        if bytes == 0 {
            return Ok(None);
        }
        let trimmed = first.trim();
        if !trimmed.is_empty() {
            break;
        }
    }

    if let Some(len) = parse_content_length(first.trim()) {
        let mut content_length = Some(len);
        let mut header = String::new();
        loop {
            header.clear();
            let bytes = read_limited_line(reader, &mut header, 8 * 1024).await?;
            if bytes == 0 {
                return Err("Unexpected EOF while reading MCP headers.".to_owned());
            }
            let trimmed = header.trim();
            if trimmed.is_empty() {
                break;
            }
            if let Some(next_len) = parse_content_length(trimmed) {
                content_length = Some(next_len);
            }
        }
        let length = content_length.ok_or_else(|| "Missing Content-Length header.".to_owned())?;
        if length > MAX_FRAME_BYTES {
            return Err(format!("MCP frame exceeds {MAX_FRAME_BYTES} byte limit."));
        }
        let mut buf = vec![0u8; length];
        reader
            .read_exact(&mut buf)
            .await
            .map_err(|error| format!("Could not read MCP body: {error}."))?;
        let text = String::from_utf8(buf).map_err(|error| format!("MCP frame is not valid UTF-8: {error}."))?;
        return Ok(Some((text, true)));
    }

    Ok(Some((first.trim().to_owned(), false)))
}

async fn read_limited_line<R: AsyncRead + Unpin>(
    reader: &mut BufReader<R>,
    out: &mut String,
    limit: usize,
) -> Result<usize, String> {
    let mut buf = Vec::new();
    loop {
        let available = reader
            .fill_buf()
            .await
            .map_err(|error| format!("MCP stdin read failed: {error}."))?;
        if available.is_empty() {
            if buf.is_empty() {
                return Ok(0);
            }
            break;
        }
        let newline = available.iter().position(|&byte| byte == b'\n');
        let take = newline.map(|idx| idx + 1).unwrap_or(available.len());
        if buf.len() + take > limit {
            return Err(format!("MCP message exceeds {limit} byte limit."));
        }
        buf.extend_from_slice(&available[..take]);
        reader.consume(take);
        if newline.is_some() {
            break;
        }
    }
    let len = buf.len();
    *out = String::from_utf8(buf).map_err(|error| format!("MCP input is not valid UTF-8: {error}."))?;
    Ok(len)
}

fn parse_content_length(line: &str) -> Option<usize> {
    let (name, value) = line.split_once(':')?;
    if name.trim().eq_ignore_ascii_case("content-length") {
        value.trim().parse::<usize>().ok()
    } else {
        None
    }
}

async fn write_frame<W: AsyncWrite + Unpin>(writer: &mut W, reply: &Value, content_length: bool) -> Result<(), String> {
    let json = serde_json::to_string(reply).map_err(|error| error.to_string())?;
    let bytes = if content_length {
        format!("Content-Length: {}\r\n\r\n{}", json.len(), json)
    } else {
        format!("{json}\n")
    };
    writer
        .write_all(bytes.as_bytes())
        .await
        .map_err(|error| format!("MCP stdout write failed: {error}."))?;
    writer
        .flush()
        .await
        .map_err(|error| format!("MCP stdout flush failed: {error}."))?;
    Ok(())
}

async fn handle_payload(payload: &str, config: &BridgeConfig, conn: &mut Option<BridgeConn>) -> Option<Value> {
    let request: JsonRpcRequest = match serde_json::from_str(payload) {
        Ok(request) => request,
        Err(error) => {
            return Some(json_error(Value::Null, -32700, &format!("Parse error: {error}")));
        }
    };

    let Some(id) = request.id else {
        // Notifications (such as `notifications/initialized`) never receive a JSON-RPC response.
        return None;
    };

    if request.method.starts_with("notifications/") {
        return None;
    }

    let response = match request.method.as_str() {
        "initialize" => {
            let version = request
                .params
                .get("protocolVersion")
                .and_then(Value::as_str)
                .filter(|version| !version.is_empty())
                .unwrap_or(SUPPORTED_PROTOCOL_VERSION);
            let server_name = match config {
                BridgeConfig::Ready { tools: Tools::Computer, .. } => COMPUTER_SERVER_NAME,
                _ => SERVER_NAME,
            };
            json_result(
                id,
                json!({
                    "protocolVersion": version,
                    "capabilities": {
                        "tools": {}
                    },
                    "serverInfo": {
                        "name": server_name,
                        "version": env!("CARGO_PKG_VERSION")
                    }
                }),
            )
        }
        "ping" => json_result(id, json!({})),
        "tools/list" => {
            let tools = match config {
                BridgeConfig::Ready { tools: Tools::Dm, .. } => dm_tools(true),
                BridgeConfig::Ready { tools: Tools::DmNoSubagents, .. } => dm_tools(false),
                BridgeConfig::Ready { tools: Tools::Lead, .. } => lead_tools(),
                BridgeConfig::Ready { tools: Tools::Computer, .. } => computer_tools(),
                BridgeConfig::Unavailable(_) => json!([]),
            };
            json_result(id, json!({ "tools": tools }))
        }
        "tools/call" => match serde_json::from_value::<CallToolParams>(request.params) {
            Ok(params) => {
                let result = call_tool(params, config, conn).await;
                json_result(id, result)
            }
            Err(error) => json_error(id, -32602, &format!("Invalid tools/call parameters: {error}")),
        },
        _ => json_error(id, -32601, &format!("Method not found: {}", request.method)),
    };

    Some(response)
}

fn json_result(id: Value, result: Value) -> Value {
    json!({
        "jsonrpc": "2.0",
        "id": id,
        "result": result,
    })
}

fn json_error(id: Value, code: i64, message: &str) -> Value {
    json!({
        "jsonrpc": "2.0",
        "id": id,
        "error": {
            "code": code,
            "message": message,
        }
    })
}

fn tool_result(text: String, is_error: bool) -> Value {
    json!({
        "content": [
            {
                "type": "text",
                "text": text,
            }
        ],
        "isError": is_error,
    })
}

fn tool_response(response: BridgeResponse) -> Value {
    let mut content = vec![json!({
        "type": "text",
        "text": response.text,
    })];
    if let Some(image) = response.image {
        content.push(json!({
            "type": "image",
            "data": image.data,
            "mimeType": image.mime_type,
        }));
    }
    json!({
        "content": content,
        "isError": !response.ok,
    })
}

fn computer_tools() -> Value {
    json!([
        {
            "name": "computer_list_windows",
            "description": "List open desktop windows (app, title, id, bounds) and any active background app sessions. Use this to find a specific app window without taking over the whole screen.",
            "inputSchema": {
                "type": "object",
                "properties": {},
                "additionalProperties": false
            }
        },
        {
            "name": "computer_open_app",
            "description": "Launch an application in an isolated background window (invisible on the person's desktop so their work is never interrupted). Returns the `session_id`, window size, and an initial screenshot of just that window.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "command": { "type": "string", "description": "Executable path or app name to launch (e.g. `/path/to/umbratic`, `firefox`, `Calculator`)." },
                    "args": { "type": "array", "items": { "type": "string" }, "description": "Optional command-line arguments." },
                    "app": { "type": "string", "description": "Optional display name shown in Umbratic's Running card (defaults to the executable name)." },
                    "cwd": { "type": "string", "description": "Optional working directory for the app." },
                    "env": { "type": "object", "additionalProperties": { "type": "string" }, "description": "Optional environment variables (e.g. `UMBRATIC_HOME` for an isolated dev build)." },
                    "width": { "type": "integer", "minimum": 320, "maximum": 2560, "description": "Window width in pixels (default 1280)." },
                    "height": { "type": "integer", "minimum": 320, "maximum": 2560, "description": "Window height in pixels (default 820)." }
                },
                "required": ["command"],
                "additionalProperties": false
            }
        },
        {
            "name": "computer_attach_window",
            "description": "Attach to an existing specific desktop window by `window_id`, `app`, or `title` (from `computer_list_windows`). Captures only that window, never the whole desktop. In Auto access the person is asked first.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "window_id": { "type": "string", "description": "Exact window id from `computer_list_windows`." },
                    "app": { "type": "string", "description": "Case-insensitive substring of the application name." },
                    "title": { "type": "string", "description": "Case-insensitive substring of the window title." }
                },
                "additionalProperties": false
            }
        },
        {
            "name": "computer_screenshot",
            "description": "Take a screenshot of just the controlled app window (`session_id`).",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "session_id": { "type": "string", "description": "Session id from `computer_open_app` or `computer_attach_window`." }
                },
                "required": ["session_id"],
                "additionalProperties": false
            }
        },
        {
            "name": "computer_click",
            "description": "Click at window-relative pixel coordinates `(x, y)` inside the controlled window without moving the person's mouse.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "session_id": { "type": "string" },
                    "x": { "type": "integer", "description": "X coordinate relative to the window's top-left corner." },
                    "y": { "type": "integer", "description": "Y coordinate relative to the window's top-left corner." },
                    "button": { "type": "string", "enum": ["left", "right", "middle"], "description": "Mouse button (default `left`)." },
                    "clicks": { "type": "integer", "minimum": 1, "maximum": 3, "description": "Click count (1 = single, 2 = double; default 1)." },
                    "screenshot": { "type": "boolean", "description": "Return an updated window screenshot after clicking (default true)." }
                },
                "required": ["session_id", "x", "y"],
                "additionalProperties": false
            }
        },
        {
            "name": "computer_move",
            "description": "Move the virtual cursor to `(x, y)` inside the controlled window (e.g. to reveal hover menus or tooltips).",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "session_id": { "type": "string" },
                    "x": { "type": "integer" },
                    "y": { "type": "integer" },
                    "screenshot": { "type": "boolean", "description": "Return an updated screenshot (default false)." }
                },
                "required": ["session_id", "x", "y"],
                "additionalProperties": false
            }
        },
        {
            "name": "computer_drag",
            "description": "Press and drag from `(x1, y1)` to `(x2, y2)` inside the controlled window.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "session_id": { "type": "string" },
                    "x1": { "type": "integer" },
                    "y1": { "type": "integer" },
                    "x2": { "type": "integer" },
                    "y2": { "type": "integer" },
                    "screenshot": { "type": "boolean", "description": "Return an updated screenshot (default true)." }
                },
                "required": ["session_id", "x1", "y1", "x2", "y2"],
                "additionalProperties": false
            }
        },
        {
            "name": "computer_scroll",
            "description": "Scroll inside the controlled window at `(x, y)` by `(delta_x, delta_y)` (positive `delta_y` scrolls down, negative scrolls up).",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "session_id": { "type": "string" },
                    "x": { "type": "integer" },
                    "y": { "type": "integer" },
                    "delta_x": { "type": "integer", "description": "Horizontal scroll delta (default 0)." },
                    "delta_y": { "type": "integer", "description": "Vertical scroll delta (positive = down, negative = up)." },
                    "screenshot": { "type": "boolean", "description": "Return an updated screenshot (default true)." }
                },
                "required": ["session_id", "x", "y"],
                "additionalProperties": false
            }
        },
        {
            "name": "computer_type",
            "description": "Type text into the controlled window without stealing the person's keyboard focus.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "session_id": { "type": "string" },
                    "text": { "type": "string" },
                    "screenshot": { "type": "boolean", "description": "Return an updated screenshot after typing (default true)." }
                },
                "required": ["session_id", "text"],
                "additionalProperties": false
            }
        },
        {
            "name": "computer_press_key",
            "description": "Press a key or shortcut combo (e.g. `Return`, `Escape`, `Tab`, `BackSpace`, `ctrl+k`, `shift+Tab`) inside the controlled window.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "session_id": { "type": "string" },
                    "key": { "type": "string" },
                    "screenshot": { "type": "boolean", "description": "Return an updated screenshot after pressing the key (default true)." }
                },
                "required": ["session_id", "key"],
                "additionalProperties": false
            }
        },
        {
            "name": "computer_wait",
            "description": "Wait `ms` milliseconds (up to 10000) for the app UI to settle, then return a fresh screenshot of the window.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "session_id": { "type": "string" },
                    "ms": { "type": "integer", "minimum": 50, "maximum": 10000, "description": "Milliseconds to wait (default 1000)." }
                },
                "required": ["session_id"],
                "additionalProperties": false
            }
        },
        {
            "name": "computer_close",
            "description": "Close a computer-use window session and clean up its background app.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "session_id": { "type": "string" }
                },
                "required": ["session_id"],
                "additionalProperties": false
            }
        }
    ])
}

fn peer_tools() -> Vec<Value> {
    vec![
        json!({
            "name": "umbratic_list_peers",
            "description": "List other channels and direct messages currently working in this same project (any CLI or model), with their id, name, kind, CLI/model, working status, and recent context.",
            "inputSchema": {
                "type": "object",
                "properties": {},
                "additionalProperties": false
            }
        }),
        json!({
            "name": "umbratic_read_peer",
            "description": "Read the recent messages of another channel or direct message working in this same project.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "peer": { "type": "string", "description": "The peer chat's id or name (from `umbratic_list_peers`)." },
                    "limit": { "type": "integer", "minimum": 1, "maximum": 30, "description": "How many recent messages to return (default 10, max 30)." }
                },
                "required": ["peer"],
                "additionalProperties": false
            }
        }),
        json!({
            "name": "umbratic_message_peer",
            "description": "Send a message to another channel or direct message working in this same project (any CLI or model). Posts visibly in the target chat, wakes its agent (or queues if busy), and returns its reply when `wait` is true (default).",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "peer": { "type": "string", "description": "The peer chat's id or name (from `umbratic_list_peers`)." },
                    "message": { "type": "string", "description": "The question, handoff, or update for the peer agent." },
                    "wait": { "type": "boolean", "description": "Wait for and return the peer's reply (default true). Set false to deliver asynchronously without waiting." }
                },
                "required": ["peer", "message"],
                "additionalProperties": false
            }
        }),
        json!({
            "name": "umbratic_add_server",
            "description": "Add a Linux server the person reaches over SSH to Umbratic's Environments, so their agents can work there. Umbratic installs itself on the server (in ~/.local, no sudo) and starts there, and the person opens it under Environments in the sidebar. A password, a key's passphrase or a new server's fingerprint that SSH asks for is asked of the person in Umbratic's window, so tell them to look there. Answers when the server is ready, or with what went wrong, such as an SSH key the server does not accept.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "ssh": { "type": "string", "description": "Where SSH reaches the server: user@host, user@host:port, or a host name from ~/.ssh/config." },
                    "name": { "type": "string", "description": "What Environments calls it. Leave it out for the host's name." },
                    "key": { "type": "string", "description": "Full path of the private key file to sign in with, such as ~/.ssh/id_ed25519. Leave it out for the person's own SSH setup (~/.ssh/config, ssh-agent)." }
                },
                "required": ["ssh"],
                "additionalProperties": false
            }
        }),
        json!({
            "name": "umbratic_read_notes",
            "description": "Read the current project's Notes shared across all chats in this project.",
            "inputSchema": {
                "type": "object",
                "properties": {},
                "additionalProperties": false
            }
        }),
        json!({
            "name": "umbratic_write_notes",
            "description": "Write to, append to, or clear the current project's Notes. ONLY call this when the user explicitly asks you to write, add to, edit, or clear Notes. Never write to Notes on your own as a scratchpad.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "content": { "type": "string", "description": "Markdown text to write to Notes (or append when `append` is true). Pass an empty string with `append: false` to clear Notes." },
                    "append": { "type": "boolean", "description": "When true, append `content` to the end of the existing Notes instead of replacing them (default false)." }
                },
                "required": ["content"],
                "additionalProperties": false
            }
        }),
        json!({
            "name": "umbratic_save_artifact",
            "description": "Keep a file you made as an artifact: the person sees it under Artifacts in this project, drawn as a page, document or picture. An .html file must hold everything it needs (styles, scripts, pictures as data: URLs), since nothing beside it is kept. Also .md, .svg, .png, .jpg, .gif, .webp, .pdf, .csv, .docx and .pptx, at most 16 MB.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "title": { "type": "string", "description": "Its name as the person sees it, two to six words." },
                    "path": { "type": "string", "description": "Full path of the file, in this chat's folders or a temporary folder. A copy is kept." },
                    "id": { "type": "string", "description": "The artifact this is the next version of. Leave it out for a new one." }
                },
                "required": ["title", "path"],
                "additionalProperties": false
            }
        }),
        json!({
            "name": "umbratic_list_artifacts",
            "description": "List this project's artifacts, with the id and file of each.",
            "inputSchema": {
                "type": "object",
                "properties": {},
                "additionalProperties": false
            }
        }),
    ]
}

fn dm_tools(allow_subagents: bool) -> Value {
    let mut tools = vec![
        json!({
            "name": "umbratic_list_providers",
            "description": "List all coding agent CLIs known to Umbratic, their connection status, available models, and default model.",
            "inputSchema": {
                "type": "object",
                "properties": {},
                "additionalProperties": false
            }
        }),
    ];
    if allow_subagents {
        tools.push(json!({
            "name": "umbratic_spawn_agents",
            "description": "Spawn one or more subagents in parallel. By default, omit `provider` and `model` so subagents run on your own current CLI and model; only specify another provider or model when the user explicitly asks for one. The subagents (subagent-1..N) work at the same time in the folder you work in, so give them parts that do not touch the same files.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "agents": {
                        "type": "array",
                        "minItems": 1,
                        "maxItems": MAX_AGENTS_PER_CALL,
                        "description": "Subagents to run concurrently.",
                        "items": {
                            "type": "object",
                            "properties": {
                                "provider": {
                                    "type": "string",
                                    "description": "Optional connected provider id (e.g. 'claude', 'codex', 'antigravity', 'grok', 'opencode'). Omit to default to your own CLI unless the user explicitly asked for another."
                                },
                                "model": {
                                    "type": "string",
                                    "description": "Optional model id for the target provider. Omit to default to your own current model (when using your own provider) unless the user explicitly asked for a different model."
                                },
                                "effort": {
                                    "type": "string",
                                    "description": "Optional reasoning effort, one the model lists in umbratic_list_providers (e.g. 'low', 'medium', 'high', 'xhigh', 'max'). Omit to use your own effort unless the user explicitly asked for another."
                                },
                                "prompt": {
                                    "type": "string",
                                    "description": "Clear, self-contained task instructions for this subagent."
                                },
                                "read_only": {
                                    "type": "boolean",
                                    "description": "Set true for research/review subagents that should not edit files."
                                },
                                "label": {
                                    "type": "string",
                                    "description": "Optional short label shown in Umbratic's activity view."
                                }
                            },
                            "required": ["prompt"],
                            "additionalProperties": false
                        }
                    }
                },
                "required": ["agents"],
                "additionalProperties": false
            }
        }));
    }
    tools.push(name_chat_tool());
    tools.extend(peer_tools());
    Value::Array(tools)
}

fn name_chat_tool() -> Value {
    json!({
        "name": "umbratic_name_chat",
        "description": "Give this chat its title, as it is listed in Umbratic: a few words saying what the chat is about. A chat is named once.",
        "inputSchema": {
            "type": "object",
            "properties": {
                "title": { "type": "string", "description": "Two to six words, as Login timeout retries." }
            },
            "required": ["title"],
            "additionalProperties": false
        }
    })
}

fn lead_tools() -> Value {
    let task = json!({ "type": "string", "description": "The task's number." });
    let mut tools = json!([
        {
            "name": "start_task",
            "description": "Start a background subagent task on an available worker seat while you keep working or talking; its report comes back to you. Omit `worker` to pick any free seat automatically—if all seats are busy, the task is queued and dispatched as soon as a worker finishes. Gather all needed context yourself first so the worker can execute directly without exploring the repo. Returns at once with the task's number and status.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "title": { "type": "string", "description": "A few words naming the task." },
                    "prompt": { "type": "string", "description": "Self-contained execution brief: the goal, exact file paths and line ranges, relevant code excerpts/types/invariants, the exact change to make, and the verification command to run." },
                    "writes": { "type": "boolean", "description": "Whether the task changes files. False for one that only reads." },
                    "worker": { "type": "string", "description": "The worker to give it to, as worker-2. Leave it out for automatic dispatch or queuing." },
                    "skills": { "type": "array", "items": { "type": "string" }, "description": "Names of Umbratic skills the worker follows: each one's instructions go under the prompt." }
                },
                "required": ["title", "prompt", "writes"],
                "additionalProperties": false
            }
        },
        {
            "name": "message_task",
            "description": "Write to a task's worker. A worker mid-turn reads it when its turn ends.",
            "inputSchema": {
                "type": "object",
                "properties": { "task": task, "body": { "type": "string" } },
                "required": ["task", "body"],
                "additionalProperties": false
            }
        },
        {
            "name": "finish_task",
            "description": "Finish a task once its worker reported and you checked the result: merges a writing task's work into the channel's branch and frees the worker seat immediately (auto-starting any queued task). If the team has a reviewer, review runs in the background and reports back when done; otherwise changes apply immediately.",
            "inputSchema": {
                "type": "object",
                "properties": { "task": task },
                "required": ["task"],
                "additionalProperties": false
            }
        },
        {
            "name": "stop_task",
            "description": "Stop a task and its worker.",
            "inputSchema": {
                "type": "object",
                "properties": { "task": task },
                "required": ["task"],
                "additionalProperties": false
            }
        },
        {
            "name": "read_skill",
            "description": "Read one of Umbratic's skills: its instructions.",
            "inputSchema": {
                "type": "object",
                "properties": { "name": { "type": "string", "description": "The skill's name, as weekly-update." } },
                "required": ["name"],
                "additionalProperties": false
            }
        },
        {
            "name": "save_skill",
            "description": "Save how to do a recurring job as one of Umbratic's skills, so any worker can follow it the same way each time. Replaces the skill of that name.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "name": { "type": "string", "description": "Lowercase words joined by dashes, at most 64 characters, as weekly-update." },
                    "description": { "type": "string", "description": "One line: what it is for and when to use it." },
                    "body": { "type": "string", "description": "The instructions, in Markdown, at most 20,000 characters." }
                },
                "required": ["name", "description", "body"],
                "additionalProperties": false
            }
        },
        {
            "name": "schedule",
            "description": "Schedule recurring work in this channel. Times are local to this computer. Before calling `schedule`, call `schedule_models` and ask the person which should run it using your question tool, offering \"Team\" first followed by the returned choices. Omit `model` when they choose Team. Returns its id and next run.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "title": { "type": "string", "description": "A few words naming it, as Weekly update." },
                    "prompt": { "type": "string", "description": "What to do at each run, standing on its own." },
                    "schedule": {
                        "type": "object",
                        "description": "One of {\"kind\":\"once\",\"at\":<ms since 1970>}, {\"kind\":\"daily\",\"time\":\"09:00\"}, {\"kind\":\"weekly\",\"days\":[\"fri\"],\"time\":\"09:00\"} or {\"kind\":\"every\",\"minutes\":120}, at least 60 minutes. `daily`, `weekly` and `once` take an optional `until` (\"08:00\", or ms since 1970 for `once`) that makes each run start at a different random time in that window; use it when the person asks for \"between\", \"around\", \"sometime\" or a random time, rather than picking a fixed time yourself."
                    },
                    "skills": { "type": "array", "items": { "type": "string" }, "description": "Names of Umbratic skills its task follows." },
                    "model": {
                        "type": "object",
                        "description": "Optional single model from `schedule_models` to run instead of the channel's team: {\"provider\": ..., \"model\": ..., \"effort\": ...}. Omit to run with Team.",
                        "properties": {
                            "provider": { "type": "string", "description": "Provider id from `schedule_models`." },
                            "model": { "type": "string", "description": "Model id from `schedule_models`." },
                            "effort": { "type": "string", "description": "Optional reasoning effort supported by that model." }
                        },
                        "required": ["provider", "model"]
                    }
                },
                "required": ["title", "prompt", "schedule"],
                "additionalProperties": false
            }
        },
        {
            "name": "schedule_models",
            "description": "List the choices for who can run a scheduled automation: Team first, then each signed-in model's label and the provider/model values to pass as `schedule`'s `model`. Call this only when the person asks for an automation.",
            "inputSchema": { "type": "object", "properties": {}, "additionalProperties": false }
        },
        {
            "name": "unschedule",
            "description": "Remove one of this channel's automations.",
            "inputSchema": {
                "type": "object",
                "properties": { "id": { "type": "string", "description": "The automation's id, from `list_schedules`." } },
                "required": ["id"],
                "additionalProperties": false
            }
        },
        {
            "name": "list_schedules",
            "description": "List this channel's automations: each one's id, title, schedule and next run.",
            "inputSchema": { "type": "object", "properties": {}, "additionalProperties": false }
        }
    ]);
    if let Value::Array(ref mut list) = tools {
        list.push(name_chat_tool());
        list.extend(peer_tools());
    }
    tools
}

/// The name of every tool Umbratic's own bridge offers, to a lead or in a direct chat.
pub fn bridge_tool_names() -> &'static [String] {
    static NAMES: std::sync::OnceLock<Vec<String>> = std::sync::OnceLock::new();
    NAMES.get_or_init(|| {
        let mut names: Vec<String> = [lead_tools(), dm_tools(true)]
            .iter()
            .filter_map(Value::as_array)
            .flatten()
            .filter_map(|tool| tool["name"].as_str().map(str::to_owned))
            .collect();
        names.sort_unstable();
        names.dedup();
        names
    })
}

/// A string argument of a tool call; a task's number may come as a number.
fn text_arg(arguments: &Value, key: &str) -> Option<String> {
    match &arguments[key] {
        Value::String(text) => Some(text.trim().to_owned()),
        Value::Number(number) => Some(number.to_string()),
        _ => None,
    }
}

/// The skills a tool call names: a list, or one name alone.
fn names(skills: &Value) -> Vec<String> {
    match skills {
        Value::Array(names) => names.iter().filter_map(Value::as_str).map(|name| name.trim().to_owned()).filter(|name| !name.is_empty()).collect(),
        Value::String(name) if !name.trim().is_empty() => vec![name.trim().to_owned()],
        _ => Vec::new(),
    }
}

/// The request a lead's tool call makes of the engine, or what is wrong with it.
fn lead_request(name: &str, arguments: &Value, token: &str) -> Result<BridgeRequest, String> {
    let token = token.to_owned();
    let needs = |key: &str| text_arg(arguments, key).ok_or_else(|| format!("`{name}` needs `{key}`."));
    Ok(match name {
        "start_task" => BridgeRequest::StartTask {
            token,
            title: needs("title")?,
            prompt: needs("prompt")?,
            writes: arguments["writes"].as_bool().ok_or_else(|| "`start_task` needs `writes`, true or false.".to_owned())?,
            worker: text_arg(arguments, "worker").filter(|worker| !worker.is_empty()),
            skills: names(&arguments["skills"]),
        },
        "message_task" => BridgeRequest::MessageTask { token, task: needs("task")?, body: needs("body")? },
        "finish_task" => BridgeRequest::FinishTask { token, task: needs("task")? },
        "stop_task" => BridgeRequest::StopTask { token, task: needs("task")? },
        "read_skill" => BridgeRequest::ReadSkill { token, name: needs("name")? },
        "save_skill" => BridgeRequest::SaveSkill { token, name: needs("name")?, description: needs("description")?, body: needs("body")? },
        "schedule" => BridgeRequest::Schedule {
            token,
            title: needs("title")?,
            prompt: needs("prompt")?,
            schedule: match &arguments["schedule"] {
                Value::Null => return Err("`schedule` needs `schedule`.".to_owned()),
                schedule => schedule.clone(),
            },
            skills: names(&arguments["skills"]),
            model: match &arguments["model"] {
                Value::Null => None,
                model => Some(model.clone()),
            },
        },
        "unschedule" => BridgeRequest::Unschedule { token, id: needs("id")? },
        "list_schedules" => BridgeRequest::ListSchedules { token },
        "schedule_models" => BridgeRequest::ScheduleModels { token },
        other => return Err(format!("Unknown Umbratic tool `{other}`.")),
    })
}

fn peer_request(name: &str, arguments: &Value, token: &str) -> Option<Result<BridgeRequest, String>> {
    let token = token.to_owned();
    let needs = |key: &str| text_arg(arguments, key).filter(|v| !v.is_empty()).ok_or_else(|| format!("`{name}` needs `{key}`."));
    Some(match name {
        "umbratic_list_peers" => Ok(BridgeRequest::ListPeers { token }),
        "umbratic_add_server" => match needs("ssh") {
            Ok(ssh) => Ok(BridgeRequest::AddServer {
                token,
                ssh,
                name: text_arg(arguments, "name").filter(|name| !name.is_empty()),
                key: text_arg(arguments, "key").filter(|key| !key.is_empty()),
            }),
            Err(e) => return Some(Err(e)),
        },
        "umbratic_read_peer" => Ok(BridgeRequest::ReadPeer {
            token,
            peer: match needs("peer") {
                Ok(p) => p,
                Err(e) => return Some(Err(e)),
            },
            limit: arguments["limit"].as_u64().map(|n| n as usize),
        }),
        "umbratic_message_peer" => Ok(BridgeRequest::MessagePeer {
            token,
            peer: match needs("peer") {
                Ok(p) => p,
                Err(e) => return Some(Err(e)),
            },
            message: match needs("message") {
                Ok(m) => m,
                Err(e) => return Some(Err(e)),
            },
            wait: arguments["wait"].as_bool(),
        }),
        "umbratic_read_notes" => Ok(BridgeRequest::ReadNotes { token }),
        "umbratic_list_artifacts" => Ok(BridgeRequest::ListArtifacts { token }),
        "umbratic_save_artifact" => match (arguments["title"].as_str(), arguments["path"].as_str()) {
            (Some(title), Some(path)) => Ok(BridgeRequest::SaveArtifact {
                token,
                title: title.to_owned(),
                path: path.to_owned(),
                id: arguments["id"].as_str().filter(|id| !id.is_empty()).map(str::to_owned),
            }),
            _ => return Some(Err("`umbratic_save_artifact` needs `title` and `path`.".to_owned())),
        },
        "umbratic_write_notes" => match arguments["content"].as_str() {
            Some(content) => Ok(BridgeRequest::WriteNotes {
                token,
                content: content.to_owned(),
                append: arguments["append"].as_bool().unwrap_or(false),
            }),
            None => return Some(Err("`umbratic_write_notes` needs `content`.".to_owned())),
        },
        _ => return None,
    })
}

fn computer_request(name: &str, arguments: &Value, token: &str) -> Result<BridgeRequest, String> {
    let token = token.to_owned();
    let needs = |key: &str| text_arg(arguments, key).filter(|v| !v.is_empty()).ok_or_else(|| format!("`{name}` needs `{key}`."));
    let int_arg = |key: &str| arguments[key].as_i64().map(|n| n as i32).ok_or_else(|| format!("`{name}` needs integer `{key}`."));
    Ok(match name {
        "computer_list_windows" => BridgeRequest::ComputerListWindows { token },
        "computer_open_app" => {
            let args = arguments["args"]
                .as_array()
                .map(|arr| arr.iter().filter_map(Value::as_str).map(str::to_owned).collect())
                .unwrap_or_default();
            let env = arguments["env"]
                .as_object()
                .map(|obj| obj.iter().filter_map(|(k, v)| Some((k.clone(), v.as_str()?.to_owned()))).collect())
                .unwrap_or_default();
            BridgeRequest::ComputerOpenApp {
                token,
                command: needs("command")?,
                args,
                app: text_arg(arguments, "app").filter(|s| !s.is_empty()),
                cwd: text_arg(arguments, "cwd").filter(|s| !s.is_empty()),
                env,
                width: arguments["width"].as_u64().map(|n| n as u32),
                height: arguments["height"].as_u64().map(|n| n as u32),
            }
        }
        "computer_attach_window" => BridgeRequest::ComputerAttachWindow {
            token,
            window_id: text_arg(arguments, "window_id").filter(|s| !s.is_empty()),
            app: text_arg(arguments, "app").filter(|s| !s.is_empty()),
            title: text_arg(arguments, "title").filter(|s| !s.is_empty()),
        },
        "computer_screenshot" => BridgeRequest::ComputerScreenshot { token, session_id: needs("session_id")? },
        "computer_click" => {
            let button = match arguments["button"].as_str() {
                Some("right") => crate::computer::MouseButton::Right,
                Some("middle") => crate::computer::MouseButton::Middle,
                _ => crate::computer::MouseButton::Left,
            };
            BridgeRequest::ComputerClick {
                token,
                session_id: needs("session_id")?,
                x: int_arg("x")?,
                y: int_arg("y")?,
                button,
                clicks: arguments["clicks"].as_u64().unwrap_or(1).clamp(1, 3) as u8,
                screenshot: arguments["screenshot"].as_bool().unwrap_or(true),
            }
        }
        "computer_move" => BridgeRequest::ComputerMove {
            token,
            session_id: needs("session_id")?,
            x: int_arg("x")?,
            y: int_arg("y")?,
            screenshot: arguments["screenshot"].as_bool().unwrap_or(false),
        },
        "computer_drag" => BridgeRequest::ComputerDrag {
            token,
            session_id: needs("session_id")?,
            x1: int_arg("x1")?,
            y1: int_arg("y1")?,
            x2: int_arg("x2")?,
            y2: int_arg("y2")?,
            screenshot: arguments["screenshot"].as_bool().unwrap_or(true),
        },
        "computer_scroll" => BridgeRequest::ComputerScroll {
            token,
            session_id: needs("session_id")?,
            x: int_arg("x")?,
            y: int_arg("y")?,
            delta_x: arguments["delta_x"].as_i64().unwrap_or(0) as i32,
            delta_y: arguments["delta_y"].as_i64().unwrap_or(0) as i32,
            screenshot: arguments["screenshot"].as_bool().unwrap_or(true),
        },
        "computer_type" => BridgeRequest::ComputerType {
            token,
            session_id: needs("session_id")?,
            text: arguments["text"].as_str().ok_or_else(|| "`computer_type` needs `text`.".to_owned())?.to_owned(),
            screenshot: arguments["screenshot"].as_bool().unwrap_or(true),
        },
        "computer_press_key" => BridgeRequest::ComputerPressKey {
            token,
            session_id: needs("session_id")?,
            key: needs("key")?,
            screenshot: arguments["screenshot"].as_bool().unwrap_or(true),
        },
        "computer_wait" => BridgeRequest::ComputerWait {
            token,
            session_id: needs("session_id")?,
            ms: arguments["ms"].as_u64().unwrap_or(1000).clamp(50, 10_000),
        },
        "computer_close" => BridgeRequest::ComputerClose { token, session_id: needs("session_id")? },
        other => return Err(format!("Unknown computer-use tool `{other}`.")),
    })
}

async fn call_tool(params: CallToolParams, config: &BridgeConfig, conn: &mut Option<BridgeConn>) -> Value {
    let BridgeConfig::Ready { port, token, tools } = config else {
        let BridgeConfig::Unavailable(message) = config else {
            return tool_result("Umbratic bridge is unavailable.".to_owned(), true);
        };
        return tool_result(message.clone(), true);
    };

    if *tools == Tools::Computer {
        return match computer_request(&params.name, &params.arguments, token) {
            Ok(request) => match forward_to_engine(*port, &request, conn).await {
                Ok(response) => tool_response(response),
                Err(error) => tool_result(error, true),
            },
            Err(error) => tool_result(error, true),
        };
    }

    if let Some(peer_req) = peer_request(&params.name, &params.arguments, token) {
        return match peer_req {
            Ok(request) => match forward_to_engine(*port, &request, conn).await {
                Ok(response) => tool_result(response.text, !response.ok),
                Err(error) => tool_result(error, true),
            },
            Err(error) => tool_result(error, true),
        };
    }

    if params.name == "umbratic_name_chat" {
        let request = match text_arg(&params.arguments, "title") {
            Some(title) if !title.is_empty() => BridgeRequest::NameChat { token: token.clone(), title },
            _ => return tool_result("`umbratic_name_chat` needs `title`.".to_owned(), true),
        };
        return match forward_to_engine(*port, &request, conn).await {
            Ok(response) => tool_result(response.text, !response.ok),
            Err(error) => tool_result(error, true),
        };
    }

    if *tools == Tools::Lead {
        return match lead_request(&params.name, &params.arguments, token) {
            Ok(request) => match forward_to_engine(*port, &request, conn).await {
                Ok(response) => tool_result(response.text, !response.ok),
                Err(error) => tool_result(error, true),
            },
            Err(error) => tool_result(error, true),
        };
    }
    let request = match params.name.as_str() {
        "umbratic_list_providers" => BridgeRequest::ListProviders { token: token.clone() },
        "umbratic_spawn_agents" => {
            if *tools == Tools::DmNoSubagents {
                return tool_result("Subagent spawning is disabled for this local model in Settings › Local models.".to_owned(), true);
            }
            let parsed: SpawnAgentsArgs = match serde_json::from_value(params.arguments) {
                Ok(parsed) => parsed,
                Err(error) => {
                    return tool_result(format!("Invalid arguments for umbratic_spawn_agents: {error}"), true);
                }
            };
            if parsed.agents.is_empty() {
                return tool_result("`agents` must contain at least one subagent.".to_owned(), true);
            }
            if parsed.agents.len() > MAX_AGENTS_PER_CALL {
                return tool_result(
                    format!("At most {MAX_AGENTS_PER_CALL} subagents can be spawned per call."),
                    true,
                );
            }
            if parsed.agents.iter().any(|agent| agent.prompt.trim().is_empty()) {
                return tool_result("Every subagent must include a non-empty `prompt`.".to_owned(), true);
            }
            BridgeRequest::SpawnAgents {
                token: token.clone(),
                agents: parsed.agents,
            }
        }
        other => {
            return tool_result(format!("Unknown Umbratic tool `{other}`."), true);
        }
    };

    match forward_to_engine(*port, &request, conn).await {
        Ok(response) => tool_result(response.text, !response.ok),
        Err(error) => tool_result(error, true),
    }
}

async fn send_on_conn(conn: &mut BridgeConn, line: &[u8]) -> Result<BridgeResponse, String> {
    let (reader, writer) = conn;
    writer
        .write_all(line)
        .await
        .map_err(|error| format!("Failed sending request to Umbratic bridge: {error}."))?;
    writer
        .flush()
        .await
        .map_err(|error| format!("Failed flushing request to Umbratic bridge: {error}."))?;

    let mut reply = String::new();
    let bytes = read_limited_line(reader, &mut reply, MAX_FRAME_BYTES).await?;
    if bytes == 0 {
        return Err("Umbratic engine closed the bridge connection before replying.".to_owned());
    }
    serde_json::from_str::<BridgeResponse>(reply.trim())
        .map_err(|error| format!("Invalid reply from Umbratic bridge: {error}."))
}

async fn forward_to_engine(port: u16, request: &BridgeRequest, conn: &mut Option<BridgeConn>) -> Result<BridgeResponse, String> {
    let mut line = serde_json::to_string(request).map_err(|error| error.to_string())?;
    line.push('\n');

    // Reuse an existing keep-alive loopback socket when available; if the peer closed it between calls, reconnect once.
    if let Some(existing) = conn.as_mut() {
        match send_on_conn(existing, line.as_bytes()).await {
            Ok(response) => return Ok(response),
            Err(_) => {
                *conn = None;
            }
        }
    }

    let address = format!("127.0.0.1:{port}");
    let stream = tokio::time::timeout(Duration::from_secs(5), TcpStream::connect(&address))
        .await
        .map_err(|_| "Timed out connecting to the Umbratic engine bridge.".to_owned())?
        .map_err(|error| format!("Could not reach the Umbratic engine bridge: {error}."))?;
    let _ = stream.set_nodelay(true);
    let (read_half, write_half) = stream.into_split();
    let mut fresh: BridgeConn = (BufReader::new(read_half), write_half);
    let response = send_on_conn(&mut fresh, line.as_bytes()).await?;
    *conn = Some(fresh);
    Ok(response)
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::io::{AsyncBufReadExt, BufReader as TokioBufReader};
    use tokio::net::TcpListener;

    async fn roundtrip_ndjson(input: &str, config: BridgeConfig) -> Vec<Value> {
        let mut out = Vec::new();
        serve_stdio(input.as_bytes(), &mut out, config)
            .await
            .expect("serve_stdio should succeed");
        String::from_utf8(out)
            .expect("valid UTF-8")
            .lines()
            .filter(|line| !line.trim().is_empty())
            .map(|line| serde_json::from_str::<Value>(line).expect("valid JSON line"))
            .collect()
    }

    #[test]
    fn ct_eq_matches_equal_and_rejects_mismatch() {
        assert!(ct_eq(b"secret-token", b"secret-token"));
        assert!(!ct_eq(b"secret-token", b"secret-tokem"));
        assert!(!ct_eq(b"secret-token", b"secret"));
        assert!(ct_eq(b"", b""));
    }

    #[tokio::test]
    async fn handles_initialize_ping_tools_list_and_unknown_method() {
        let input = [
            json!({"jsonrpc": "2.0", "id": 1, "method": "initialize", "params": {"protocolVersion": "2025-03-26"}}).to_string(),
            json!({"jsonrpc": "2.0", "method": "notifications/initialized"}).to_string(),
            json!({"jsonrpc": "2.0", "id": 2, "method": "ping"}).to_string(),
            json!({"jsonrpc": "2.0", "id": 3, "method": "tools/list"}).to_string(),
            json!({"jsonrpc": "2.0", "id": 4, "method": "unknown/method"}).to_string(),
        ]
        .join("\n")
            + "\n";

        let replies = roundtrip_ndjson(&input, BridgeConfig::Unavailable("inactive".into())).await;
        assert_eq!(replies.len(), 4);

        assert_eq!(replies[0]["id"], 1);
        assert_eq!(replies[0]["result"]["protocolVersion"], "2025-03-26");
        assert_eq!(replies[0]["result"]["serverInfo"]["name"], SERVER_NAME);

        assert_eq!(replies[1]["id"], 2);
        assert_eq!(replies[1]["result"], json!({}));

        assert_eq!(replies[2]["id"], 3);
        // A CLI run without Umbratic's tools, as a worker is, gets none.
        assert_eq!(replies[2]["result"]["tools"], json!([]));

        assert_eq!(replies[3]["id"], 4);
        assert_eq!(replies[3]["error"]["code"], -32601);
    }

    #[tokio::test]
    async fn supports_content_length_framing() {
        let body = json!({"jsonrpc": "2.0", "id": 7, "method": "ping"}).to_string();
        let framed = format!("Content-Length: {}\r\n\r\n{}", body.len(), body);
        let mut out = Vec::new();
        serve_stdio(framed.as_bytes(), &mut out, BridgeConfig::Unavailable("inactive".into()))
            .await
            .expect("content-length frame succeeds");
        let text = String::from_utf8(out).expect("utf8");
        assert!(text.starts_with("Content-Length: "));
        let (_, json_body) = text.split_once("\r\n\r\n").expect("header separator");
        let parsed: Value = serde_json::from_str(json_body).expect("json body");
        assert_eq!(parsed["id"], 7);
        assert_eq!(parsed["result"], json!({}));
    }

    #[tokio::test]
    async fn missing_env_returns_is_error_on_tools_call() {
        let input = format!(
            "{}\n",
            json!({
                "jsonrpc": "2.0",
                "id": 9,
                "method": "tools/call",
                "params": { "name": "umbratic_list_providers", "arguments": {} }
            })
        );
        let replies = roundtrip_ndjson(&input, BridgeConfig::Unavailable("Only active in Direct mode.".into())).await;
        assert_eq!(replies.len(), 1);
        assert_eq!(replies[0]["result"]["isError"], true);
        assert!(
            replies[0]["result"]["content"][0]["text"]
                .as_str()
                .expect("text")
                .contains("Direct mode")
        );
    }

    #[tokio::test]
    async fn forwards_list_providers_and_spawn_agents_with_token() {
        let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind loopback");
        let port = listener.local_addr().expect("local addr").port();

        let server = tokio::spawn(async move {
            let mut requests = Vec::new();
            for _ in 0..2 {
                let (stream, _) = listener.accept().await.expect("accept");
                let (read_half, mut write_half) = stream.into_split();
                let mut reader = TokioBufReader::new(read_half);
                let mut line = String::new();
                reader.read_line(&mut line).await.expect("read line");
                let req: BridgeRequest = serde_json::from_str(line.trim()).expect("BridgeRequest");
                let response = match &req {
                    BridgeRequest::ListProviders { token } => BridgeResponse {
                        ok: ct_eq(token.as_bytes(), b"secret-123"),
                        text: "grok (connected)".into(),
                        image: None,
                    },
                    BridgeRequest::SpawnAgents { token, agents } => BridgeResponse {
                        ok: ct_eq(token.as_bytes(), b"secret-123") && agents.len() == 1,
                        text: format!("ran {} subagent(s)", agents.len()),
                        image: None,
                    },
                    other => panic!("unexpected {other:?}"),
                };
                requests.push(req);
                let mut out = serde_json::to_string(&response).expect("json");
                out.push('\n');
                write_half.write_all(out.as_bytes()).await.expect("write");
                write_half.flush().await.expect("flush");
            }
            requests
        });

        let input = [
            json!({
                "jsonrpc": "2.0",
                "id": 1,
                "method": "tools/call",
                "params": { "name": "umbratic_list_providers", "arguments": {} }
            })
            .to_string(),
            json!({
                "jsonrpc": "2.0",
                "id": 2,
                "method": "tools/call",
                "params": {
                    "name": "umbratic_spawn_agents",
                    "arguments": {
                        "agents": [
                            { "provider": "grok", "effort": "high", "prompt": "Audit Cargo.toml", "read_only": true, "label": "Audit" }
                        ]
                    }
                }
            })
            .to_string(),
        ]
        .join("\n")
            + "\n";

        let replies = roundtrip_ndjson(
            &input,
            BridgeConfig::Ready {
                port,
                token: "secret-123".into(),
                tools: Tools::Dm,
            },
        )
        .await;
        assert_eq!(replies.len(), 2);
        assert_eq!(replies[0]["result"]["isError"], false);
        assert_eq!(replies[0]["result"]["content"][0]["text"], "grok (connected)");
        assert_eq!(replies[1]["result"]["isError"], false);
        assert_eq!(replies[1]["result"]["content"][0]["text"], "ran 1 subagent(s)");

        let captured = server.await.expect("server join");
        assert!(matches!(&captured[0], BridgeRequest::ListProviders { token } if token == "secret-123"));
        assert!(matches!(
            &captured[1],
            BridgeRequest::SpawnAgents { token, agents }
                if token == "secret-123"
                && agents[0].provider.as_deref() == Some("grok")
                && agents[0].effort.as_deref() == Some("high")
                && agents[0].read_only
                && agents[0].label.as_deref() == Some("Audit")
        ));
    }

    #[tokio::test]
    async fn reuses_keep_alive_connection_across_calls() {
        let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind loopback");
        let port = listener.local_addr().expect("local addr").port();

        // Accept ONLY ONE TCP connection and serve 3 sequential JSONL requests on it.
        let server = tokio::spawn(async move {
            let (stream, _) = listener.accept().await.expect("single accept");
            let (read_half, mut write_half) = stream.into_split();
            let mut reader = TokioBufReader::new(read_half);
            let mut handled = 0usize;
            for _ in 0..3 {
                let mut line = String::new();
                let n = reader.read_line(&mut line).await.expect("read line");
                if n == 0 {
                    break;
                }
                let _req: BridgeRequest = serde_json::from_str(line.trim()).expect("BridgeRequest");
                handled += 1;
                let mut out = serde_json::to_string(&BridgeResponse {
                    ok: true,
                    text: format!("call-{handled}"),
                    image: None,
                })
                .expect("json");
                out.push('\n');
                write_half.write_all(out.as_bytes()).await.expect("write");
                write_half.flush().await.expect("flush");
            }
            handled
        });

        let input = (1..=3)
            .map(|id| {
                json!({
                    "jsonrpc": "2.0",
                    "id": id,
                    "method": "tools/call",
                    "params": { "name": "umbratic_list_providers", "arguments": {} }
                })
                .to_string()
            })
            .collect::<Vec<_>>()
            .join("\n")
            + "\n";

        let replies = roundtrip_ndjson(
            &input,
            BridgeConfig::Ready {
                port,
                token: "keep-alive-token".into(),
                tools: Tools::Dm,
            },
        )
        .await;
        assert_eq!(replies.len(), 3);
        assert_eq!(replies[0]["result"]["content"][0]["text"], "call-1");
        assert_eq!(replies[1]["result"]["content"][0]["text"], "call-2");
        assert_eq!(replies[2]["result"]["content"][0]["text"], "call-3");
        assert_eq!(server.await.expect("server join"), 3);
    }

    /// Both a direct chat's agent and a team chat's lead may name their chat, with a title; a wrong call never leaves the bridge.
    #[tokio::test]
    async fn agents_name_their_chat() {
        let call = |id: u32, arguments: Value| {
            json!({"jsonrpc": "2.0", "id": id, "method": "tools/call", "params": {"name": "umbratic_name_chat", "arguments": arguments}}).to_string()
        };
        let input = [json!({"jsonrpc": "2.0", "id": 1, "method": "tools/list"}).to_string(), call(2, json!({})), call(3, json!({"title": "  "}))].join("\n") + "\n";
        for tools in [Tools::Dm, Tools::Lead] {
            let replies = roundtrip_ndjson(&input, BridgeConfig::Ready { port: 1, token: "t".into(), tools }).await;
            let tool = replies[0]["result"]["tools"].as_array().unwrap().iter().find(|tool| tool["name"] == "umbratic_name_chat").cloned().expect("the tool");
            assert_eq!(tool["inputSchema"]["required"], json!(["title"]));
            for reply in &replies[1..] {
                assert_eq!(reply["result"]["isError"], true);
                assert!(reply["result"]["content"][0]["text"].as_str().unwrap().contains("needs `title`"));
            }
        }
    }

    /// A channel's lead gets its tools, each call forwarded with its token; a wrong call never leaves the bridge.
    #[tokio::test]
    async fn a_lead_gets_its_tools_and_they_are_forwarded() {
        let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind loopback");
        let port = listener.local_addr().expect("local addr").port();
        let server = tokio::spawn(async move {
            let (stream, _) = listener.accept().await.expect("accept");
            let (read_half, mut write_half) = stream.into_split();
            let mut reader = TokioBufReader::new(read_half);
            let mut requests = Vec::new();
            for _ in 0..4 {
                let mut line = String::new();
                reader.read_line(&mut line).await.expect("read line");
                requests.push(serde_json::from_str::<BridgeRequest>(line.trim()).expect("BridgeRequest"));
                let mut out = serde_json::to_string(&BridgeResponse { ok: true, text: "done".into(), image: None }).expect("json");
                out.push('\n');
                write_half.write_all(out.as_bytes()).await.expect("write");
            }
            requests
        });
        let call = |id: u32, name: &str, arguments: Value| {
            json!({"jsonrpc": "2.0", "id": id, "method": "tools/call", "params": {"name": name, "arguments": arguments}}).to_string()
        };
        let input = [
            json!({"jsonrpc": "2.0", "id": 1, "method": "tools/list"}).to_string(),
            call(2, "start_task", json!({"title": "Fix login", "prompt": "Fix it.", "writes": true, "skills": ["triage-bug"]})),
            call(3, "finish_task", json!({"task": 3})),
            call(4, "message_task", json!({"task": "3"})),
            call(5, "umbratic_spawn_agents", json!({"agents": []})),
            call(6, "schedule", json!({"title": "Weekly update", "prompt": "Draft it.", "schedule": {"kind": "weekly", "days": ["fri"], "time": "09:00"}, "skills": "weekly-update", "model": {"provider": "claude", "model": "claude-sonnet-4-5", "effort": "medium"}})),
            call(7, "schedule", json!({"title": "Weekly update", "prompt": "Draft it."})),
            call(8, "list_schedules", json!({})),
        ]
        .join("\n")
            + "\n";
        let replies = roundtrip_ndjson(&input, BridgeConfig::Ready { port, token: "lead-token".into(), tools: Tools::Lead }).await;
        let names: Vec<_> = replies[0]["result"]["tools"].as_array().expect("tools").iter().filter_map(|tool| tool["name"].as_str()).collect();
        assert_eq!(
            names,
            [
                "start_task",
                "message_task",
                "finish_task",
                "stop_task",
                "read_skill",
                "save_skill",
                "schedule",
                "schedule_models",
                "unschedule",
                "list_schedules",
                "umbratic_name_chat",
                "umbratic_list_peers",
                "umbratic_read_peer",
                "umbratic_message_peer",
                "umbratic_add_server",
                "umbratic_read_notes",
                "umbratic_write_notes",
                "umbratic_save_artifact",
                "umbratic_list_artifacts",
            ]
        );
        assert_eq!(replies[1]["result"]["isError"], false);
        assert_eq!(replies[2]["result"]["isError"], false);
        assert_eq!(replies[3]["result"]["isError"], true);
        assert!(replies[3]["result"]["content"][0]["text"].as_str().unwrap().contains("needs `body`"));
        assert_eq!(replies[4]["result"]["isError"], true);
        let captured = server.await.expect("server join");
        assert!(matches!(&captured[0], BridgeRequest::StartTask { token, title, writes: true, worker: None, skills, .. }
            if token == "lead-token" && title == "Fix login" && skills == &["triage-bug"]));
        assert!(matches!(&captured[1], BridgeRequest::FinishTask { task, .. } if task == "3"));
        assert_eq!(replies[6]["result"]["isError"], true);
        assert!(matches!(&captured[2], BridgeRequest::Schedule { title, schedule, skills, model, .. }
            if title == "Weekly update" && schedule["days"] == json!(["fri"]) && skills == &["weekly-update"]
            && model.as_ref().is_some_and(|m| m["provider"] == "claude" && m["model"] == "claude-sonnet-4-5" && m["effort"] == "medium")));
        assert!(matches!(&captured[3], BridgeRequest::ListSchedules { token } if token == "lead-token"));
    }
}
