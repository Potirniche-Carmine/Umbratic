//! Live preview of headless browsers that agents drive through Playwright MCP.
//!
//! Each turn with browser access gets an ephemeral per-turn Playwright MCP config (`<data_dir>/tmp/browser-<id>/`)
//! that binds Chromium's DevTools port strictly to `127.0.0.1` on an ephemeral port. A lightweight loopback probe
//! watches `/json/list` so the browser appears in the chat's **Running** card only once Playwright actually launches
//! it, and disappears when it closes or the turn ends. `Page.startScreencast` runs over a loopback CDP WebSocket only
//! while at least one window is watching that session (`browser.watch`), throttled by delayed `screencastFrameAck`.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant};

use futures_util::{SinkExt, StreamExt};
use serde::Deserialize;
use serde_json::{json, Value};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;
use tokio::sync::Notify;
use tokio::task::JoinHandle;
use tokio_tungstenite::tungstenite::protocol::WebSocketConfig;
use tokio_tungstenite::tungstenite::Message;

use crate::model::{BrowserFrame, BrowserSession};
use crate::providers::McpCommand;

/// How often an active browser's `/json/list` is polled for URL/title or tab changes.
const ACTIVE_POLL: Duration = Duration::from_millis(500);
/// How often a leased turn is polled while no browser has been launched yet.
const IDLE_POLL: Duration = Duration::from_millis(1000);
/// Faster polling right after a browser tool step fires, so the row shows up quickly on launch.
const NUDGE_POLL: Duration = Duration::from_millis(200);
/// How long faster polling stays active after a browser tool nudge.
const NUDGE_WINDOW: Duration = Duration::from_secs(5);
/// Timeouts for local CDP HTTP and WebSocket connections.
const CONNECT_TIMEOUT: Duration = Duration::from_millis(500);
const READ_TIMEOUT: Duration = Duration::from_millis(1000);
const STOP_TIMEOUT: Duration = Duration::from_millis(150);
/// Minimum interval between emitted frames (~7 FPS), applied via `Page.screencastFrameAck` backpressure.
const FRAME_INTERVAL: Duration = Duration::from_millis(140);
/// If a static page hasn't sent its first screencast frame after this long, request one `captureScreenshot`.
const FIRST_FRAME_FALLBACK: Duration = Duration::from_millis(350);
/// Delay before reconnecting a dropped screencast WebSocket while the tab is still open.
const RECONNECT_DELAY: Duration = Duration::from_millis(250);
/// Default headless Playwright MCP viewport when CDP omits dimensions.
const DEFAULT_WIDTH: u32 = 1280;
const DEFAULT_HEIGHT: u32 = 720;
/// Chromium draws pages at twice their CSS size (`--force-device-scale-factor`), so live frames stay sharp on HiDPI
/// screens. Pages still see a `devicePixelRatio` of 1 and agents' screenshots stay in CSS pixels.
const DEVICE_SCALE: u32 = 2;
/// JPEG quality of live frames: high enough that text stays crisp.
const FRAME_QUALITY: u32 = 85;
const MAX_JSON_LIST_BYTES: usize = 256 * 1024;
const MAX_WS_MESSAGE_BYTES: usize = 8 * 1024 * 1024;
const MAX_FRAME_BASE64_BYTES: usize = 4 * 1024 * 1024;

static NEXT_SEQ: AtomicU64 = AtomicU64::new(1);

type ChangedHook = Arc<dyn Fn(Vec<BrowserSession>) + Send + Sync>;
type FrameHook = Arc<dyn Fn(BrowserFrame) + Send + Sync>;

fn held<T>(lock: &Mutex<T>) -> MutexGuard<'_, T> {
    lock.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
}

fn next_id() -> String {
    let seq = NEXT_SEQ.fetch_add(1, Ordering::Relaxed);
    let mut raw = [0u8; 6];
    let _ = getrandom::fill(&mut raw);
    let hex: String = raw.iter().map(|byte| format!("{byte:02x}")).collect();
    format!("{seq}-{hex}")
}

fn free_loopback_port() -> Option<u16> {
    let listener = std::net::TcpListener::bind(("127.0.0.1", 0)).ok()?;
    Some(listener.local_addr().ok()?.port())
}

fn only_mine(folder: &Path) {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = std::fs::set_permissions(folder, std::fs::Permissions::from_mode(0o700));
    }
    #[cfg(not(unix))]
    let _ = folder;
}

/// Active and leased browser sessions across all running turns.
#[derive(Clone, Default)]
pub struct Browsers {
    inner: Arc<Inner>,
}

#[derive(Default)]
struct Inner {
    state: Mutex<State>,
    hooks: Mutex<Hooks>,
}

#[derive(Default)]
struct Hooks {
    changed: Option<ChangedHook>,
    frame: Option<FrameHook>,
}

#[derive(Default)]
struct State {
    sessions: HashMap<String, Entry>,
    /// Standalone watcher refcounts by session id (tracks watches even across brief session transitions).
    watchers: HashMap<String, usize>,
}

struct Entry {
    id: String,
    channel_id: String,
    handle: String,
    active: bool,
    url: String,
    title: String,
    started_at: i64,
    ws_path: Option<String>,
    last_frame: Option<BrowserFrame>,
    cancel: Arc<Notify>,
    nudge: Arc<Notify>,
    watch: Arc<Notify>,
    task: Option<JoinHandle<()>>,
}

impl Entry {
    fn snapshot(&self) -> BrowserSession {
        BrowserSession {
            id: self.id.clone(),
            channel_id: self.channel_id.clone(),
            handle: self.handle.clone(),
            title: self.title.clone(),
            url: self.url.clone(),
            started_at: self.started_at,
        }
    }
}

/// RAII guard for one turn's browser live-preview config and probe task.
/// Dropping it cancels the probe/screencast, deletes the per-turn config folder, and notifies windows if active.
pub struct BrowserLease {
    inner: Arc<Inner>,
    id: String,
    tmp_root: PathBuf,
    dir: PathBuf,
    command: McpCommand,
}

impl BrowserLease {
    /// The Playwright MCP command with `--config <playwright.json>` appended.
    pub fn command(&self) -> &McpCommand {
        &self.command
    }

    /// The per-turn temporary directory where `playwright.json` (and any Claude `--mcp-config`) lives.
    pub fn dir(&self) -> &Path {
        &self.dir
    }

    /// Unique session id of this lease.
    pub fn id(&self) -> &str {
        &self.id
    }
}

impl Drop for BrowserLease {
    fn drop(&mut self) {
        let removed = {
            let mut state = held(&self.inner.state);
            let entry = state.sessions.remove(&self.id);
            let list = if entry.as_ref().is_some_and(|e| e.active) { Some(active_list(&state)) } else { None };
            (entry, list)
        };
        if let Some(entry) = removed.0 {
            entry.cancel.notify_waiters();
            if let Some(task) = entry.task {
                task.abort();
            }
        }
        crate::store::remove_own_folder(&self.tmp_root, &self.dir);
        if let Some(list) = removed.1 {
            self.inner.emit_changed(list);
        }
    }
}

/// RAII guard for one WebSocket connection's `browser.watch` subscription.
pub struct BrowserWatchGuard {
    inner: Arc<Inner>,
    current: Option<String>,
}

impl BrowserWatchGuard {
    /// Watches `next` (or stops watching when `None`). Returns the most recent cached frame if one exists,
    /// so a viewer joining an already-streaming browser does not wait for the next compositor paint.
    pub fn set(&mut self, next: Option<String>) -> Option<BrowserFrame> {
        let next = next.filter(|id| !id.is_empty());
        if self.current == next {
            return None;
        }
        let mut state = held(&self.inner.state);
        if let Some(old) = self.current.take() {
            decrement_watcher(&mut state, &old);
        }
        let cached = if let Some(id) = next {
            *state.watchers.entry(id.clone()).or_insert(0) += 1;
            let cached = if let Some(entry) = state.sessions.get(&id) {
                entry.watch.notify_one();
                entry.last_frame.clone()
            } else {
                None
            };
            self.current = Some(id);
            cached
        } else {
            None
        };
        cached
    }
}

impl Drop for BrowserWatchGuard {
    fn drop(&mut self) {
        if let Some(old) = self.current.take() {
            let mut state = held(&self.inner.state);
            decrement_watcher(&mut state, &old);
        }
    }
}

fn decrement_watcher(state: &mut State, id: &str) {
    if let Some(count) = state.watchers.get_mut(id) {
        *count = count.saturating_sub(1);
        if *count == 0 {
            state.watchers.remove(id);
        }
    }
    if let Some(entry) = state.sessions.get(id) {
        entry.watch.notify_waiters();
    }
}

fn active_list(state: &State) -> Vec<BrowserSession> {
    let mut list: Vec<BrowserSession> = state.sessions.values().filter(|entry| entry.active).map(Entry::snapshot).collect();
    list.sort_by(|a, b| a.started_at.cmp(&b.started_at).then_with(|| a.id.cmp(&b.id)));
    list
}

impl Inner {
    fn emit_changed(&self, list: Vec<BrowserSession>) {
        let hook = held(&self.hooks).changed.clone();
        if let Some(hook) = hook {
            hook(list);
        }
    }

    fn emit_frame(&self, frame: BrowserFrame) {
        let hook = held(&self.hooks).frame.clone();
        if let Some(hook) = hook {
            hook(frame);
        }
    }

    fn watcher_count(&self, id: &str) -> usize {
        held(&self.state).watchers.get(id).copied().unwrap_or(0)
    }
}

impl Browsers {
    pub fn when_changed(&self, hook: impl Fn(Vec<BrowserSession>) + Send + Sync + 'static) {
        held(&self.inner.hooks).changed = Some(Arc::new(hook));
    }

    pub fn when_frame(&self, hook: impl Fn(BrowserFrame) + Send + Sync + 'static) {
        held(&self.inner.hooks).frame = Some(Arc::new(hook));
    }

    /// Registers one WebSocket window's `browser.watch` subscription.
    pub fn register_watcher(&self) -> BrowserWatchGuard {
        BrowserWatchGuard { inner: Arc::clone(&self.inner), current: None }
    }

    /// All currently open browser sessions, oldest first.
    pub fn list(&self) -> Vec<BrowserSession> {
        active_list(&held(&self.inner.state))
    }

    /// Wakes the probe for `(channel_id, handle)` when a browser tool step is observed.
    pub fn nudge(&self, channel_id: &str, handle: &str) {
        let state = held(&self.inner.state);
        for entry in state.sessions.values() {
            if entry.channel_id == channel_id && entry.handle == handle {
                entry.nudge.notify_one();
            }
        }
    }

    /// Prepares a per-turn Playwright MCP config with a loopback CDP port and begins probing it.
    /// Returns `None` if an ephemeral loopback port or config folder cannot be created (e.g. without a Tokio runtime),
    /// so the turn still runs with the unmodified Playwright command.
    pub fn prepare(
        &self,
        data_dir: &Path,
        channel_id: &str,
        handle: &str,
        base: &McpCommand,
        clock: Arc<dyn Fn() -> i64 + Send + Sync>,
    ) -> Option<BrowserLease> {
        let runtime = tokio::runtime::Handle::try_current().ok()?;
        let port = free_loopback_port()?;
        let id = next_id();
        let tmp_root = data_dir.join("tmp");
        let dir = tmp_root.join(format!("browser-{id}"));
        std::fs::create_dir_all(&dir).ok()?;
        only_mine(&tmp_root);
        only_mine(&dir);
        let config_path = dir.join("playwright.json");
        let config = json!({
            "browser": {
                "launchOptions": {
                    "args": [
                        "--remote-debugging-address=127.0.0.1",
                        format!("--remote-debugging-port={port}"),
                        format!("--force-device-scale-factor={DEVICE_SCALE}"),
                    ]
                }
            }
        });
        if std::fs::write(&config_path, config.to_string()).is_err() {
            crate::store::remove_own_folder(&tmp_root, &dir);
            return None;
        }
        let mut command = base.clone();
        command.1.push("--config".to_owned());
        command.1.push(config_path.to_string_lossy().into_owned());
        Some(self.register_lease(runtime, id, channel_id, handle, port, tmp_root, dir, command, clock))
    }

    #[allow(clippy::too_many_arguments)]
    fn register_lease(
        &self,
        runtime: tokio::runtime::Handle,
        id: String,
        channel_id: &str,
        handle: &str,
        port: u16,
        tmp_root: PathBuf,
        dir: PathBuf,
        command: McpCommand,
        clock: Arc<dyn Fn() -> i64 + Send + Sync>,
    ) -> BrowserLease {
        let cancel = Arc::new(Notify::new());
        let nudge = Arc::new(Notify::new());
        let watch = Arc::new(Notify::new());
        let inner = Arc::clone(&self.inner);
        let entry = Entry {
            id: id.clone(),
            channel_id: channel_id.to_owned(),
            handle: handle.to_owned(),
            active: false,
            url: String::new(),
            title: String::new(),
            started_at: 0,
            ws_path: None,
            last_frame: None,
            cancel: Arc::clone(&cancel),
            nudge: Arc::clone(&nudge),
            watch: Arc::clone(&watch),
            task: None,
        };
        held(&inner.state).sessions.insert(id.clone(), entry);
        let task_inner = Arc::clone(&inner);
        let task_id = id.clone();
        let task = runtime.spawn(async move {
            drive_session(task_inner, task_id, port, clock, cancel, nudge, watch).await;
        });
        if let Some(slot) = held(&inner.state).sessions.get_mut(&id) {
            slot.task = Some(task);
        }
        BrowserLease { inner, id, tmp_root, dir, command }
    }

    /// Stops all background probe and screencast tasks on engine shutdown.
    pub fn shutdown(&self) {
        let tasks: Vec<(Arc<Notify>, Option<JoinHandle<()>>)> = {
            let mut state = held(&self.inner.state);
            state.sessions.values_mut().map(|entry| (Arc::clone(&entry.cancel), entry.task.take())).collect()
        };
        for (cancel, task) in tasks {
            cancel.notify_waiters();
            if let Some(task) = task {
                task.abort();
            }
        }
    }
}

/// Whether a logged step looks like a Playwright MCP tool call, used to wake the probe immediately.
pub fn is_browser_step(body: &str, detail: Option<&str>) -> bool {
    body.contains("umbratic_browser")
        || body.contains("browser_")
        || detail.is_some_and(|text| text.contains("umbratic_browser") || text.contains("browser_"))
}

#[derive(Debug, Clone, Deserialize, PartialEq, Eq)]
struct CdpTarget {
    #[serde(default, rename = "type")]
    kind: String,
    #[serde(default)]
    title: String,
    #[serde(default)]
    url: String,
    #[serde(default, rename = "webSocketDebuggerUrl")]
    ws_url: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct PageTarget {
    title: String,
    url: String,
    ws_path: String,
}

fn loopback_devtools_path(ws_url: &str, port: u16) -> Option<String> {
    let prefixes = [format!("ws://127.0.0.1:{port}"), format!("ws://localhost:{port}")];
    let rest = prefixes.iter().find_map(|prefix| ws_url.strip_prefix(prefix.as_str()))?;
    if !rest.starts_with("/devtools/") || rest.bytes().any(|byte| byte <= b' ' || byte == 0x7f) {
        return None;
    }
    Some(rest.to_owned())
}

/// Chooses the active page target from Chromium's `/json/list` (which puts the most recently focused tab first),
/// preferring a non-blank page when one exists and requiring a loopback DevTools WebSocket URL on `port`.
fn pick_page(targets: &[CdpTarget], port: u16) -> Option<PageTarget> {
    let pages = targets.iter().filter(|target| target.kind == "page").filter_map(|target| {
        if target.url.starts_with("devtools://") || target.url.starts_with("chrome-extension://") {
            return None;
        }
        let ws_path = loopback_devtools_path(&target.ws_url, port)?;
        Some(PageTarget { title: target.title.clone(), url: target.url.clone(), ws_path })
    });
    let mut first = None;
    for page in pages {
        if !page.url.is_empty() && page.url != "about:blank" {
            return Some(page);
        }
        if first.is_none() {
            first = Some(page);
        }
    }
    first
}

fn decode_chunked(mut raw: &[u8]) -> Option<Vec<u8>> {
    let mut out = Vec::new();
    loop {
        let crlf = raw.windows(2).position(|pair| pair == b"\r\n")?;
        let size_line = std::str::from_utf8(&raw[..crlf]).ok()?;
        let size_hex = size_line.split(';').next()?.trim();
        let size = usize::from_str_radix(size_hex, 16).ok()?;
        raw = &raw[crlf + 2..];
        if size == 0 {
            return Some(out);
        }
        if raw.len() < size + 2 || &raw[size..size + 2] != b"\r\n" || out.len().saturating_add(size) > MAX_JSON_LIST_BYTES {
            return None;
        }
        out.extend_from_slice(&raw[..size]);
        raw = &raw[size + 2..];
    }
}

fn content_length(head: &str) -> Option<usize> {
    head.lines().skip(1).find_map(|line| {
        let (name, value) = line.split_once(':')?;
        if name.eq_ignore_ascii_case("content-length") {
            value.trim().parse().ok()
        } else {
            None
        }
    })
}

fn is_chunked(head: &str) -> bool {
    head.lines().skip(1).any(|line| {
        line.split_once(':').is_some_and(|(name, value)| {
            name.eq_ignore_ascii_case("transfer-encoding") && value.to_ascii_lowercase().contains("chunked")
        })
    })
}

/// Whether `buf` holds a complete HTTP/1.1 response (Chromium's DevTools server may keep the socket open even when
/// `Connection: close` is sent, so stop reading as soon as `Content-Length` or the terminal chunk arrives).
fn response_complete(buf: &[u8]) -> bool {
    let Some(split) = buf.windows(4).position(|win| win == b"\r\n\r\n") else { return false };
    let Ok(head) = std::str::from_utf8(&buf[..split]) else { return true };
    let body = &buf[split + 4..];
    if is_chunked(head) {
        return decode_chunked(body).is_some();
    }
    if let Some(len) = content_length(head) {
        return body.len() >= len;
    }
    false
}

fn parse_http_json_list(response: &[u8]) -> Result<Vec<CdpTarget>, ()> {
    let split = response.windows(4).position(|win| win == b"\r\n\r\n").ok_or(())?;
    let head = std::str::from_utf8(&response[..split]).map_err(|_| ())?;
    let status_line = head.lines().next().ok_or(())?;
    if !status_line.starts_with("HTTP/1.") || !status_line.contains(" 200") {
        return Err(());
    }
    let body = &response[split + 4..];
    let owned;
    let slice = if is_chunked(head) {
        owned = decode_chunked(body).ok_or(())?;
        owned.as_slice()
    } else if let Some(len) = content_length(head) {
        body.get(..len).ok_or(())?
    } else {
        body
    };
    serde_json::from_slice(slice).map_err(|_| ())
}

async fn fetch_targets(port: u16) -> Result<Vec<CdpTarget>, ()> {
    let mut stream = tokio::time::timeout(CONNECT_TIMEOUT, TcpStream::connect(("127.0.0.1", port))).await.map_err(|_| ())?.map_err(|_| ())?;
    let _ = stream.set_nodelay(true);
    let request = format!("GET /json/list HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nConnection: close\r\n\r\n");
    tokio::time::timeout(READ_TIMEOUT, stream.write_all(request.as_bytes())).await.map_err(|_| ())?.map_err(|_| ())?;
    let mut buf = Vec::new();
    let mut chunk = [0u8; 4096];
    let read = tokio::time::timeout(READ_TIMEOUT, async {
        loop {
            let n = stream.read(&mut chunk).await?;
            if n == 0 {
                break;
            }
            if buf.len().saturating_add(n) > MAX_JSON_LIST_BYTES {
                return Err(std::io::Error::new(std::io::ErrorKind::InvalidData, "response too large"));
            }
            buf.extend_from_slice(&chunk[..n]);
            if response_complete(&buf) {
                break;
            }
        }
        Ok::<(), std::io::Error>(())
    })
    .await;
    read.map_err(|_| ())?.map_err(|_| ())?;
    parse_http_json_list(&buf)
}

struct Streamer {
    ws_path: String,
    stop: Arc<Notify>,
    task: Option<JoinHandle<()>>,
}

impl Streamer {
    fn is_finished(&self) -> bool {
        self.task.as_ref().is_none_or(JoinHandle::is_finished)
    }

    fn stop(mut self) {
        self.stop.notify_waiters();
        if let Some(task) = self.task.take() {
            tokio::spawn(async move {
                tokio::time::sleep(STOP_TIMEOUT + Duration::from_millis(50)).await;
                task.abort();
            });
        }
    }
}

impl Drop for Streamer {
    fn drop(&mut self) {
        if let Some(task) = self.task.take() {
            self.stop.notify_waiters();
            task.abort();
        }
    }
}

async fn drive_session(
    inner: Arc<Inner>,
    id: String,
    port: u16,
    clock: Arc<dyn Fn() -> i64 + Send + Sync>,
    cancel: Arc<Notify>,
    nudge: Arc<Notify>,
    watch: Arc<Notify>,
) {
    let mut empty_misses = 0u8;
    let mut nudge_until: Option<Instant> = None;
    let mut streamer: Option<Streamer> = None;
    let mut active = false;

    loop {
        if let Some(current) = streamer.as_ref() {
            if current.is_finished() {
                streamer = None;
            }
        }
        match fetch_targets(port).await {
            Ok(targets) => {
                if let Some(page) = pick_page(&targets, port) {
                    empty_misses = 0;
                    nudge_until = None;
                    let (changed, watching) = {
                        let mut state = held(&inner.state);
                        let watchers = state.watchers.get(&id).copied().unwrap_or(0);
                        let Some(entry) = state.sessions.get_mut(&id) else {
                            break;
                        };
                        let was_active = entry.active;
                        let meta_changed = !was_active || entry.url != page.url || entry.title != page.title;
                        if !was_active {
                            entry.active = true;
                            entry.started_at = clock();
                        }
                        entry.url = page.url.clone();
                        entry.title = page.title.clone();
                        entry.ws_path = Some(page.ws_path.clone());
                        (meta_changed.then(|| active_list(&state)), watchers > 0)
                    };
                    active = true;
                    if let Some(list) = changed {
                        inner.emit_changed(list);
                    }
                    if watching {
                        let needs_start = streamer.as_ref().is_none_or(|s| s.ws_path != page.ws_path || s.is_finished());
                        if needs_start {
                            if let Some(old) = streamer.take() {
                                old.stop();
                            }
                            let stop = Arc::new(Notify::new());
                            let task = tokio::spawn(stream_target(
                                Arc::clone(&inner),
                                id.clone(),
                                port,
                                page.ws_path.clone(),
                                Arc::clone(&stop),
                            ));
                            streamer = Some(Streamer { ws_path: page.ws_path, stop, task: Some(task) });
                        }
                    } else if let Some(old) = streamer.take() {
                        old.stop();
                    }
                } else {
                    empty_misses = empty_misses.saturating_add(1);
                    if empty_misses >= 2 && active {
                        active = false;
                        if let Some(old) = streamer.take() {
                            old.stop();
                        }
                        deactivate(&inner, &id);
                    }
                }
            }
            Err(()) => {
                empty_misses = 0;
                if active {
                    active = false;
                    if let Some(old) = streamer.take() {
                        old.stop();
                    }
                    deactivate(&inner, &id);
                }
            }
        }

        let delay = if active {
            ACTIVE_POLL
        } else if nudge_until.is_some_and(|until| Instant::now() < until) {
            NUDGE_POLL
        } else {
            IDLE_POLL
        };
        tokio::select! {
            biased;
            _ = cancel.notified() => break,
            _ = watch.notified() => {}
            _ = nudge.notified() => {
                nudge_until = Some(Instant::now() + NUDGE_WINDOW);
            }
            _ = tokio::time::sleep(delay) => {}
        }
    }

    drop(streamer);
}

fn deactivate(inner: &Inner, id: &str) {
    let changed = {
        let mut state = held(&inner.state);
        if let Some(entry) = state.sessions.get_mut(id) {
            if entry.active {
                entry.active = false;
                entry.ws_path = None;
                entry.last_frame = None;
                Some(active_list(&state))
            } else {
                None
            }
        } else {
            None
        }
    };
    if let Some(list) = changed {
        inner.emit_changed(list);
    }
}

async fn stream_target(inner: Arc<Inner>, id: String, port: u16, ws_path: String, stop: Arc<Notify>) {
    let Ok(Ok(stream)) = tokio::time::timeout(CONNECT_TIMEOUT, TcpStream::connect(("127.0.0.1", port))).await else {
        tokio::select! { _ = stop.notified() => {} _ = tokio::time::sleep(RECONNECT_DELAY) => {} }
        return;
    };
    let _ = stream.set_nodelay(true);
    let mut cfg = WebSocketConfig::default();
    cfg.max_message_size = Some(MAX_WS_MESSAGE_BYTES);
    cfg.max_frame_size = Some(MAX_WS_MESSAGE_BYTES);
    let ws_url = format!("ws://127.0.0.1:{port}{ws_path}");
    let Ok(Ok((mut ws, _))) = tokio::time::timeout(READ_TIMEOUT, tokio_tungstenite::client_async_with_config(ws_url, stream, Some(cfg))).await else {
        tokio::select! { _ = stop.notified() => {} _ = tokio::time::sleep(RECONNECT_DELAY) => {} }
        return;
    };
    let start = json!({
        "id": 1,
        "method": "Page.startScreencast",
        "params": {
            "format": "jpeg",
            "quality": FRAME_QUALITY,
            "maxWidth": DEFAULT_WIDTH * DEVICE_SCALE,
            "maxHeight": DEFAULT_HEIGHT * DEVICE_SCALE,
            "everyNthFrame": 1,
        }
    })
    .to_string();
    if ws.send(Message::Text(start.into())).await.is_err() {
        return;
    }

    let mut next_rpc_id = 3u64;
    let mut saw_frame = false;
    let mut requested_fallback = false;
    let mut last_emit: Option<Instant> = None;
    let fallback_sleep = tokio::time::sleep(FIRST_FRAME_FALLBACK);
    tokio::pin!(fallback_sleep);

    loop {
        if inner.watcher_count(&id) == 0 {
            break;
        }
        let msg = tokio::select! {
            biased;
            _ = stop.notified() => break,
            _ = &mut fallback_sleep, if !saw_frame && !requested_fallback => {
                requested_fallback = true;
                let snap = json!({
                    "id": 2,
                    "method": "Page.captureScreenshot",
                    "params": {"format": "jpeg", "quality": FRAME_QUALITY},
                })
                .to_string();
                if ws.send(Message::Text(snap.into())).await.is_err() {
                    break;
                }
                continue;
            }
            incoming = ws.next() => incoming,
        };
        let Some(Ok(msg)) = msg else { break };
        let text = match msg {
            Message::Text(ref text) => text.as_str(),
            Message::Ping(payload) => {
                if ws.send(Message::Pong(payload)).await.is_err() {
                    break;
                }
                continue;
            }
            Message::Close(_) => break,
            _ => continue,
        };
        let Ok(parsed) = serde_json::from_str::<Value>(text) else { continue };
        if parsed.get("method").and_then(Value::as_str) == Some("Page.screencastFrame") {
            let params = &parsed["params"];
            let session_id = params.get("sessionId").cloned().unwrap_or(Value::Null);
            if let Some(data) = params.get("data").and_then(Value::as_str) {
                if !data.is_empty() && data.len() <= MAX_FRAME_BASE64_BYTES {
                    let meta = &params["metadata"];
                    let width = meta.get("deviceWidth").and_then(Value::as_f64).map(|v| v.round() as u32).filter(|&v| v > 0).unwrap_or(DEFAULT_WIDTH);
                    let height = meta.get("deviceHeight").and_then(Value::as_f64).map(|v| v.round() as u32).filter(|&v| v > 0).unwrap_or(DEFAULT_HEIGHT);
                    saw_frame = true;
                    if let Some(frame) = record_frame(&inner, &id, data, width, height) {
                        inner.emit_frame(frame);
                    }
                    last_emit = Some(Instant::now());
                }
            }
            if !session_id.is_null() {
                if let Some(prev) = last_emit {
                    let elapsed = prev.elapsed();
                    if elapsed < FRAME_INTERVAL {
                        tokio::select! {
                            biased;
                            _ = stop.notified() => break,
                            _ = tokio::time::sleep(FRAME_INTERVAL - elapsed) => {}
                        }
                    }
                }
                let ack = json!({
                    "id": next_rpc_id,
                    "method": "Page.screencastFrameAck",
                    "params": {"sessionId": session_id},
                })
                .to_string();
                next_rpc_id += 1;
                if ws.send(Message::Text(ack.into())).await.is_err() {
                    break;
                }
            }
        } else if !saw_frame && parsed.get("id").and_then(Value::as_u64) == Some(2) {
            if let Some(data) = parsed["result"]["data"].as_str() {
                if !data.is_empty() && data.len() <= MAX_FRAME_BASE64_BYTES {
                    saw_frame = true;
                    if let Some(frame) = record_frame(&inner, &id, data, DEFAULT_WIDTH, DEFAULT_HEIGHT) {
                        inner.emit_frame(frame);
                    }
                }
            }
        }
    }

    let stop_cmd = json!({"id": next_rpc_id, "method": "Page.stopScreencast", "params": {}}).to_string();
    let _ = tokio::time::timeout(STOP_TIMEOUT, ws.send(Message::Text(stop_cmd.into()))).await;
    let _ = tokio::time::timeout(STOP_TIMEOUT, ws.close(None)).await;
}

fn record_frame(inner: &Inner, id: &str, data: &str, width: u32, height: u32) -> Option<BrowserFrame> {
    let mut state = held(&inner.state);
    if state.watchers.get(id).copied().unwrap_or(0) == 0 {
        return None;
    }
    let entry = state.sessions.get_mut(id)?;
    let frame = BrowserFrame {
        id: entry.id.clone(),
        uri: format!("data:image/jpeg;base64,{data}"),
        width,
        height,
        url: entry.url.clone(),
        title: entry.title.clone(),
    };
    entry.last_frame = Some(frame.clone());
    Some(frame)
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::net::TcpListener;

    #[test]
    fn parses_plain_and_chunked_cdp_json_list() {
        let body = r#"[{"type":"page","title":"Hi","url":"http://127.0.0.1:3000","webSocketDebuggerUrl":"ws://127.0.0.1:9222/devtools/page/1"}]"#;
        let plain = format!("HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n{body}", body.len());
        let parsed = parse_http_json_list(plain.as_bytes()).unwrap();
        assert_eq!(parsed.len(), 1);
        assert_eq!(parsed[0].title, "Hi");

        let chunked = format!(
            "HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n{:x}\r\n{}\r\n{:x}\r\n{}\r\n0\r\n\r\n",
            10,
            &body[..10],
            body.len() - 10,
            &body[10..]
        );
        assert_eq!(parse_http_json_list(chunked.as_bytes()).unwrap(), parsed);
        assert!(parse_http_json_list(b"HTTP/1.1 404 Not Found\r\n\r\n[]").is_err());

        // Chromium's DevTools HTTP server uses keep-alive and omits a space after `Content-Length:`.
        let compact = format!("HTTP/1.1 200 OK\r\nContent-Length:{}\r\n\r\n{body}", body.len());
        assert!(!response_complete(&compact.as_bytes()[..compact.len() - 1]));
        assert!(response_complete(compact.as_bytes()));
        assert_eq!(parse_http_json_list(compact.as_bytes()).unwrap(), parsed);
    }

    #[test]
    fn picks_non_blank_loopback_page_and_rejects_external_ws() {
        let target = |kind: &str, url: &str, ws_url: &str| CdpTarget {
            kind: kind.to_owned(),
            title: url.to_owned(),
            url: url.to_owned(),
            ws_url: ws_url.to_owned(),
        };
        let list = vec![
            target("service_worker", "https://example.com/sw.js", "ws://127.0.0.1:9222/devtools/page/sw"),
            target("page", "devtools://devtools/bundled/inspector.html", "ws://127.0.0.1:9222/devtools/page/dt"),
            target("page", "https://evil.example", "ws://192.168.1.2:9222/devtools/page/evil"),
            target("page", "https://wrongport.example", "ws://127.0.0.1:9223/devtools/page/wrong"),
            target("page", "about:blank", "ws://127.0.0.1:9222/devtools/page/blank"),
            target("page", "https://example.com", "ws://127.0.0.1:9222/devtools/page/ok"),
        ];
        let picked = pick_page(&list, 9222).unwrap();
        assert_eq!(picked.url, "https://example.com");
        assert_eq!(picked.ws_path, "/devtools/page/ok");

        // Falls back to about:blank when it is the only page.
        let only_blank = vec![target("page", "about:blank", "ws://localhost:9222/devtools/page/blank")];
        assert_eq!(pick_page(&only_blank, 9222).unwrap().url, "about:blank");
    }

    #[test]
    fn detects_browser_steps() {
        assert!(is_browser_step("Using mcp__umbratic_browser__browser_navigate", None));
        assert!(is_browser_step("MCP Tool browser_click", None));
        assert!(is_browser_step("Calling tool", Some(r#"{"server":"umbratic_browser"}"#)));
        assert!(!is_browser_step("Reading src/main.rs", Some("src/main.rs")));
    }

    #[tokio::test]
    async fn lease_writes_and_removes_config_and_streams_only_while_watched() {
        let dir = tempfile::tempdir().unwrap();
        let listener = match TcpListener::bind(("127.0.0.1", 0)).await {
            Ok(listener) => listener,
            // Restricted sandboxes may disallow binding loopback sockets; skip the socket probe cleanly there.
            Err(error) if error.kind() == std::io::ErrorKind::PermissionDenied => return,
            Err(error) => panic!("bind loopback failed: {error}"),
        };
        let port = listener.local_addr().unwrap().port();
        let started_count = Arc::new(AtomicU64::new(0));
        let ack_count = Arc::new(AtomicU64::new(0));
        let stopped_count = Arc::new(AtomicU64::new(0));
        let (sc, ac, stc) = (Arc::clone(&started_count), Arc::clone(&ack_count), Arc::clone(&stopped_count));

        let server = tokio::spawn(async move {
            let app = axum::Router::new()
                .route(
                    "/json/list",
                    axum::routing::get(move || async move {
                        let payload = json!([{
                            "type": "page",
                            "title": "Demo",
                            "url": "http://127.0.0.1:3000/app",
                            "webSocketDebuggerUrl": format!("ws://127.0.0.1:{port}/devtools/page/p1"),
                        }]);
                        (
                            [(axum::http::header::CONTENT_TYPE, "application/json")],
                            payload.to_string(),
                        )
                    }),
                )
                .route(
                    "/devtools/page/p1",
                    axum::routing::get(move |ws: axum::extract::ws::WebSocketUpgrade| {
                        let (sc, ac, stc) = (Arc::clone(&sc), Arc::clone(&ac), Arc::clone(&stc));
                        async move {
                            ws.on_upgrade(move |mut socket| async move {
                                while let Some(Ok(msg)) = socket.recv().await {
                                    let axum::extract::ws::Message::Text(text) = msg else { continue };
                                    let Ok(val) = serde_json::from_str::<Value>(text.as_str()) else { continue };
                                    match val.get("method").and_then(Value::as_str) {
                                        Some("Page.startScreencast") => {
                                            sc.fetch_add(1, Ordering::Relaxed);
                                            let frame = json!({
                                                "method": "Page.screencastFrame",
                                                "params": {
                                                    "data": "/9j/4AAQ",
                                                    "sessionId": 7,
                                                    "metadata": {"deviceWidth": 1024, "deviceHeight": 640}
                                                }
                                            });
                                            let _ = socket.send(axum::extract::ws::Message::Text(frame.to_string().into())).await;
                                        }
                                        Some("Page.screencastFrameAck") => {
                                            ac.fetch_add(1, Ordering::Relaxed);
                                        }
                                        Some("Page.stopScreencast") => {
                                            stc.fetch_add(1, Ordering::Relaxed);
                                            break;
                                        }
                                        _ => {}
                                    }
                                }
                            })
                        }
                    }),
                );
            let _ = axum::serve(listener, app).await;
        });

        let browsers = Browsers::default();
        let seen_lists = Arc::new(Mutex::new(Vec::<Vec<BrowserSession>>::new()));
        let seen_frames = Arc::new(Mutex::new(Vec::<BrowserFrame>::new()));
        let sl = Arc::clone(&seen_lists);
        browsers.when_changed(move |list| sl.lock().unwrap().push(list));
        let sf = Arc::clone(&seen_frames);
        browsers.when_frame(move |frame| sf.lock().unwrap().push(frame));

        // Verify `prepare` writes a valid loopback config and cleans it up on drop.
        let base = ("npx".to_owned(), vec!["-y".to_owned(), "@playwright/mcp@0.0.87".to_owned()]);
        let prepared = browsers.prepare(dir.path(), "c1", "lead", &base, Arc::new(|| 1234)).unwrap();
        let cfg_path = prepared.dir().join("playwright.json");
        let cfg: Value = serde_json::from_str(&std::fs::read_to_string(&cfg_path).unwrap()).unwrap();
        let args = cfg["browser"]["launchOptions"]["args"].as_array().unwrap();
        assert_eq!(args[0], "--remote-debugging-address=127.0.0.1");
        assert!(args[1].as_str().unwrap().starts_with("--remote-debugging-port="));
        assert_eq!(args[2], "--force-device-scale-factor=2");
        let prep_dir = prepared.dir().to_path_buf();
        drop(prepared);
        assert!(!prep_dir.exists());

        // Now lease the mock CDP server port directly and confirm lifecycle + on-demand streaming.
        let tmp_root = dir.path().join("tmp");
        let lease_dir = tmp_root.join("browser-mock");
        std::fs::create_dir_all(&lease_dir).unwrap();
        let lease = browsers.register_lease(
            tokio::runtime::Handle::current(),
            "mock".to_owned(),
            "c1",
            "lead",
            port,
            tmp_root,
            lease_dir.clone(),
            base,
            Arc::new(|| 5000),
        );

        let deadline = Instant::now() + Duration::from_secs(3);
        while browsers.list().is_empty() && Instant::now() < deadline {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        let active = browsers.list();
        assert_eq!(active.len(), 1);
        assert_eq!(active[0].url, "http://127.0.0.1:3000/app");
        assert_eq!(active[0].started_at, 5000);
        // Not watched yet -> no screencast started.
        assert_eq!(started_count.load(Ordering::Relaxed), 0);

        // Watch -> screencast starts, frame arrives, and ack is returned.
        let mut guard = browsers.register_watcher();
        assert!(guard.set(Some("mock".to_owned())).is_none());
        let deadline = Instant::now() + Duration::from_secs(3);
        while (seen_frames.lock().unwrap().is_empty() || ack_count.load(Ordering::Relaxed) == 0) && Instant::now() < deadline {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        let frames = seen_frames.lock().unwrap().clone();
        assert_eq!(frames[0].uri, "data:image/jpeg;base64,/9j/4AAQ");
        assert_eq!((frames[0].width, frames[0].height), (1024, 640));

        // Second watcher gets the cached frame immediately.
        let mut guard2 = browsers.register_watcher();
        assert_eq!(guard2.set(Some("mock".to_owned())).unwrap().uri, "data:image/jpeg;base64,/9j/4AAQ");
        drop(guard2);
        // Dropping first watcher reaches 0 -> stopScreencast is sent.
        drop(guard);
        let deadline = Instant::now() + Duration::from_secs(3);
        while stopped_count.load(Ordering::Relaxed) == 0 && Instant::now() < deadline {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        assert!(stopped_count.load(Ordering::Relaxed) >= 1);

        drop(lease);
        assert!(browsers.list().is_empty());
        assert!(!lease_dir.exists());
        server.abort();
    }
}
