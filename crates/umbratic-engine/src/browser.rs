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
use serde_json::json;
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
    let hex: String = raw.iter().map(|b| format!("{b:02x}")).collect();
    format!("{seq}-{hex}")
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
    changed: Mutex<Option<ChangedHook>>,
    frame: Mutex<Option<FrameHook>>,
}

#[derive(Default)]
struct State {
    sessions: HashMap<String, Entry>,
    /// Standalone watcher refcounts by session id (tracks watches even across brief session transitions).
    watchers: HashMap<String, usize>,
}

struct ActiveSession {
    info: BrowserSession,
    last_frame: Option<BrowserFrame>,
}

enum SessionState {
    Idle,
    Active(Box<ActiveSession>),
}

struct Entry {
    id: String,
    channel_id: String,
    handle: String,
    state: SessionState,
    cancel: Arc<Notify>,
    nudge: Arc<Notify>,
    watch: Arc<Notify>,
    task: Option<JoinHandle<()>>,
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
        let (entry, list) = {
            let mut state = held(&self.inner.state);
            let entry = state.sessions.remove(&self.id);
            let was_active = entry.as_ref().is_some_and(|e| matches!(e.state, SessionState::Active { .. }));
            (entry, was_active.then(|| active_list(&state)))
        };
        if let Some(entry) = entry {
            entry.cancel.notify_waiters();
            if let Some(task) = entry.task {
                // The programs it ran stop as it is dropped.
                task.abort();
            }
        }
        crate::store::remove_own_folder(&self.tmp_root, &self.dir);
        if let Some(list) = list {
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
        let id = next?;
        *state.watchers.entry(id.clone()).or_insert(0) += 1;
        let cached = state.sessions.get(&id).and_then(|entry| {
            entry.watch.notify_one();
            match &entry.state {
                SessionState::Active(active) => active.last_frame.clone(),
                SessionState::Idle => None,
            }
        });
        self.current = Some(id);
        cached
    }
}

impl Drop for BrowserWatchGuard {
    fn drop(&mut self) {
        if let Some(old) = self.current.take() {
            decrement_watcher(&mut held(&self.inner.state), &old);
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
    let mut list: Vec<BrowserSession> = state
        .sessions
        .values()
        .filter_map(|e| match &e.state {
            SessionState::Active(active) => Some(active.info.clone()),
            SessionState::Idle => None,
        })
        .collect();
    list.sort_by(|a, b| a.started_at.cmp(&b.started_at).then_with(|| a.id.cmp(&b.id)));
    list
}

impl Inner {
    fn emit_changed(&self, list: Vec<BrowserSession>) {
        if let Some(hook) = held(&self.changed).clone() {
            hook(list);
        }
    }

    fn emit_frame(&self, frame: BrowserFrame) {
        if let Some(hook) = held(&self.frame).clone() {
            hook(frame);
        }
    }

    fn watcher_count(&self, id: &str) -> usize {
        held(&self.state).watchers.get(id).copied().unwrap_or(0)
    }
}

struct LeaseSpec<'a> {
    id: String,
    channel_id: &'a str,
    handle: &'a str,
    port: u16,
    tmp_root: PathBuf,
    dir: PathBuf,
    command: McpCommand,
}

impl Browsers {
    /// What is told when the list changes. Set once.
    pub fn when_changed(&self, hook: impl Fn(Vec<BrowserSession>) + Send + Sync + 'static) {
        *held(&self.inner.changed) = Some(Arc::new(hook));
    }

    pub fn when_frame(&self, hook: impl Fn(BrowserFrame) + Send + Sync + 'static) {
        *held(&self.inner.frame) = Some(Arc::new(hook));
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
        for entry in held(&self.inner.state).sessions.values() {
            if entry.channel_id == channel_id && entry.handle == handle {
                entry.nudge.notify_one();
            }
        }
    }

    /// Prepares a per-turn Playwright MCP config with a loopback CDP port and begins probing it.
    /// Returns `None` if an ephemeral loopback port or config folder cannot be created (e.g. without a Tokio runtime),
    /// so the turn still runs with the unmodified Playwright command.
    #[expect(clippy::too_many_arguments, reason = "pub signature frozen for engine.rs")]
    pub fn prepare(
        &self,
        data_dir: &Path,
        channel_id: &str,
        handle: &str,
        base: &McpCommand,
        clock: Arc<dyn Fn() -> i64 + Send + Sync>,
    ) -> Option<BrowserLease> {
        let runtime = tokio::runtime::Handle::try_current().ok()?;
        let port = std::net::TcpListener::bind(("127.0.0.1", 0)).ok()?.local_addr().ok()?.port();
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
        command.1.extend(["--config".to_owned(), config_path.to_string_lossy().into_owned()]);
        Some(self.register_lease(&runtime, LeaseSpec { id, channel_id, handle, port, tmp_root, dir, command }, clock))
    }

    fn register_lease(&self, runtime: &tokio::runtime::Handle, spec: LeaseSpec<'_>, clock: Arc<dyn Fn() -> i64 + Send + Sync>) -> BrowserLease {
        let (cancel, nudge, watch) = (Arc::new(Notify::new()), Arc::new(Notify::new()), Arc::new(Notify::new()));
        let inner = Arc::clone(&self.inner);
        held(&inner.state).sessions.insert(
            spec.id.clone(),
            Entry {
                id: spec.id.clone(),
                channel_id: spec.channel_id.to_owned(),
                handle: spec.handle.to_owned(),
                state: SessionState::Idle,
                cancel: Arc::clone(&cancel),
                nudge: Arc::clone(&nudge),
                watch: Arc::clone(&watch),
                task: None,
            },
        );
        let ctx = DriveCtx { inner: Arc::clone(&inner), id: spec.id.clone(), port: spec.port, clock, cancel, nudge, watch };
        let task = runtime.spawn(drive_session(ctx));
        if let Some(slot) = held(&inner.state).sessions.get_mut(&spec.id) {
            slot.task = Some(task);
        }
        BrowserLease { inner, id: spec.id, tmp_root: spec.tmp_root, dir: spec.dir, command: spec.command }
    }

    /// Stops all background probe and screencast tasks on engine shutdown.
    pub fn shutdown(&self) {
        let tasks: Vec<_> = held(&self.inner.state).sessions.values_mut().map(|e| (Arc::clone(&e.cancel), e.task.take())).collect();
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
    let has = |s: &str| s.contains("umbratic_browser") || s.contains("browser_");
    has(body) || detail.is_some_and(has)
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

/// Chooses the active page target from Chromium's `/json/list` (which puts the most recently focused tab first),
/// preferring a non-blank page when one exists and requiring a loopback DevTools WebSocket URL on `port`.
fn pick_page(targets: &[CdpTarget], port: u16) -> Option<PageTarget> {
    let prefixes = [format!("ws://127.0.0.1:{port}"), format!("ws://localhost:{port}")];
    let mut first = None;
    for target in targets.iter().filter(|t| t.kind == "page" && !t.url.starts_with("devtools://") && !t.url.starts_with("chrome-extension://")) {
        let Some(ws_path) = prefixes.iter().find_map(|p| target.ws_url.strip_prefix(p.as_str())) else { continue };
        if !ws_path.starts_with("/devtools/") || ws_path.bytes().any(|b| b <= b' ' || b == 0x7f) {
            continue;
        }
        let page = PageTarget { title: target.title.clone(), url: target.url.clone(), ws_path: ws_path.to_owned() };
        if !page.url.is_empty() && page.url != "about:blank" {
            return Some(page);
        }
        first.get_or_insert(page);
    }
    first
}

fn decode_chunked(mut raw: &[u8]) -> Option<Vec<u8>> {
    let mut out = Vec::new();
    loop {
        let crlf = raw.windows(2).position(|p| p == b"\r\n")?;
        let size = usize::from_str_radix(std::str::from_utf8(&raw[..crlf]).ok()?.split(';').next()?.trim(), 16).ok()?;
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

enum HttpBody<'a> {
    Incomplete,
    Invalid,
    Slice(&'a [u8]),
    Owned(Vec<u8>),
}

/// Extracts a complete HTTP/1.x 200 body (Chromium's DevTools server may keep the socket open even when
/// `Connection: close` is sent, so stop reading as soon as `Content-Length` or the terminal chunk arrives).
fn http_body(buf: &[u8], eof: bool) -> HttpBody<'_> {
    let Some(split) = buf.windows(4).position(|w| w == b"\r\n\r\n") else { return HttpBody::Incomplete };
    let Ok(head) = std::str::from_utf8(&buf[..split]) else { return HttpBody::Invalid };
    let mut lines = head.lines();
    if !lines.next().is_some_and(|s| s.starts_with("HTTP/1.") && s.contains(" 200")) {
        return HttpBody::Invalid;
    }
    let body = &buf[split + 4..];
    let headers: Vec<_> = lines.filter_map(|l| l.split_once(':')).collect();
    if headers.iter().any(|(k, v)| k.eq_ignore_ascii_case("transfer-encoding") && v.to_ascii_lowercase().contains("chunked")) {
        return decode_chunked(body).map_or(HttpBody::Incomplete, HttpBody::Owned);
    }
    if let Some(len) = headers.iter().find(|(k, _)| k.eq_ignore_ascii_case("content-length")).and_then(|(_, v)| v.trim().parse::<usize>().ok()) {
        return body.get(..len).map_or(HttpBody::Incomplete, HttpBody::Slice);
    }
    if eof {
        HttpBody::Slice(body)
    } else {
        HttpBody::Incomplete
    }
}

fn parse_http_json_list(response: &[u8]) -> Result<Vec<CdpTarget>, ()> {
    match http_body(response, true) {
        HttpBody::Slice(s) => serde_json::from_slice(s).map_err(|_| ()),
        HttpBody::Owned(v) => serde_json::from_slice(&v).map_err(|_| ()),
        HttpBody::Incomplete | HttpBody::Invalid => Err(()),
    }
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
            if !matches!(http_body(&buf, false), HttpBody::Incomplete) {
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

    /// Closes the microphone of dictation `id`, or of whichever is going when none is named, and gives all that was
    /// said once the last of it is written. Nothing when that one is not going: another has taken its place.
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

struct DriveCtx {
    inner: Arc<Inner>,
    id: String,
    port: u16,
    clock: Arc<dyn Fn() -> i64 + Send + Sync>,
    cancel: Arc<Notify>,
    nudge: Arc<Notify>,
    watch: Arc<Notify>,
}

fn activate_page(ctx: &DriveCtx, page: &PageTarget) -> Option<(Option<Vec<BrowserSession>>, bool)> {
    let mut state = held(&ctx.inner.state);
    let watchers = state.watchers.get(&ctx.id).copied().unwrap_or(0);
    let entry = state.sessions.get_mut(&ctx.id)?;
    let meta_changed = match &mut entry.state {
        SessionState::Active(active) => {
            let diff = active.info.url != page.url || active.info.title != page.title;
            active.info.url = page.url.clone();
            active.info.title = page.title.clone();
            diff
        }
        SessionState::Idle => {
            entry.state = SessionState::Active(Box::new(ActiveSession {
                info: BrowserSession {
                    id: entry.id.clone(),
                    channel_id: entry.channel_id.clone(),
                    handle: entry.handle.clone(),
                    title: page.title.clone(),
                    url: page.url.clone(),
                    started_at: (ctx.clock)(),
                },
                last_frame: None,
            }));
            true
        }
    };
    Some((meta_changed.then(|| active_list(&state)), watchers > 0))
}

fn sync_streamer(streamer: &mut Option<Streamer>, watching: bool, ctx: &DriveCtx, ws_path: String) {
    if watching && streamer.as_ref().is_some_and(|s| s.ws_path == ws_path && !s.is_finished()) {
        return;
    }
    if let Some(old) = streamer.take() {
        old.stop();
    }
    if watching {
        let stop = Arc::new(Notify::new());
        let task = tokio::spawn(stream_target(Arc::clone(&ctx.inner), ctx.id.clone(), ctx.port, ws_path.clone(), Arc::clone(&stop)));
        *streamer = Some(Streamer { ws_path, stop, task: Some(task) });
    }
}

fn deactivate_session(inner: &Inner, id: &str) {
    let changed = {
        let mut state = held(&inner.state);
        let deactivated = state.sessions.get_mut(id).is_some_and(|entry| {
            let was = matches!(entry.state, SessionState::Active(_));
            entry.state = SessionState::Idle;
            was
        });
        deactivated.then(|| active_list(&state))
    };
    if let Some(list) = changed {
        inner.emit_changed(list);
    }
}

fn poll_delay(active: bool, nudge_until: Option<Instant>) -> Duration {
    if active {
        ACTIVE_POLL
    } else if nudge_until.is_some_and(|u| Instant::now() < u) {
        NUDGE_POLL
    } else {
        IDLE_POLL
    }
}

async fn drive_session(ctx: DriveCtx) {
    let mut empty_misses = 0u8;
    let mut nudge_until: Option<Instant> = None;
    let mut streamer: Option<Streamer> = None;
    let mut active = false;

    loop {
        if streamer.as_ref().is_some_and(Streamer::is_finished) {
            streamer = None;
        }
        let page = match fetch_targets(ctx.port).await {
            Ok(targets) => pick_page(&targets, ctx.port),
            Err(()) => {
                empty_misses = 2;
                None
            }
        };
        if let Some(page) = page {
            empty_misses = 0;
            nudge_until = None;
            let Some((changed, watching)) = activate_page(&ctx, &page) else { break };
            active = true;
            if let Some(list) = changed {
                ctx.inner.emit_changed(list);
            }
            sync_streamer(&mut streamer, watching, &ctx, page.ws_path);
        } else {
            empty_misses = empty_misses.saturating_add(1);
            if empty_misses >= 2 && active {
                active = false;
                if let Some(old) = streamer.take() {
                    old.stop();
                }
                deactivate_session(&ctx.inner, &ctx.id);
            }
        }
        tokio::select! {
            biased;
            _ = ctx.cancel.notified() => break,
            _ = ctx.watch.notified() => {}
            _ = ctx.nudge.notified() => nudge_until = Some(Instant::now() + NUDGE_WINDOW),
            _ = tokio::time::sleep(poll_delay(active, nudge_until)) => {}
        }
    }
    drop(streamer);
}

#[derive(Deserialize)]
struct CdpMessage {
    id: Option<u64>,
    method: Option<String>,
    params: Option<ScreencastParams>,
    result: Option<ScreenshotResult>,
}

#[derive(Deserialize)]
struct ScreencastParams {
    data: Option<String>,
    #[serde(rename = "sessionId")]
    session_id: Option<i64>,
    metadata: Option<ScreencastMeta>,
}

#[derive(Deserialize)]
struct ScreencastMeta {
    #[serde(rename = "deviceWidth")]
    device_width: Option<f64>,
    #[serde(rename = "deviceHeight")]
    device_height: Option<f64>,
}

#[derive(Deserialize)]
struct ScreenshotResult {
    data: Option<String>,
}

type CdpSocket = tokio_tungstenite::WebSocketStream<TcpStream>;

async fn connect_cdp(port: u16, ws_path: &str, stop: &Notify) -> Option<CdpSocket> {
    let connected = async {
        let stream = tokio::time::timeout(CONNECT_TIMEOUT, TcpStream::connect(("127.0.0.1", port))).await.ok()?.ok()?;
        let _ = stream.set_nodelay(true);
        let mut cfg = WebSocketConfig::default();
        (cfg.max_message_size, cfg.max_frame_size) = (Some(MAX_WS_MESSAGE_BYTES), Some(MAX_WS_MESSAGE_BYTES));
        let ws_url = format!("ws://127.0.0.1:{port}{ws_path}");
        tokio::time::timeout(READ_TIMEOUT, tokio_tungstenite::client_async_with_config(ws_url, stream, Some(cfg))).await.ok()?.ok().map(|(ws, _)| ws)
    }
    .await;
    if connected.is_none() {
        tokio::select! { _ = stop.notified() => {} _ = tokio::time::sleep(RECONNECT_DELAY) => {} }
    }
    connected
}

struct StreamState<'a> {
    inner: &'a Inner,
    id: &'a str,
    stop: &'a Notify,
    next_rpc_id: u64,
    saw_frame: bool,
    last_emit: Option<Instant>,
}

impl StreamState<'_> {
    fn emit_data(&mut self, data: Option<&str>, width: u32, height: u32) -> bool {
        let Some(data) = data.filter(|d| !d.is_empty() && d.len() <= MAX_FRAME_BASE64_BYTES) else { return false };
        self.saw_frame = true;
        if let Some(frame) = record_frame(self.inner, self.id, data, width, height) {
            self.inner.emit_frame(frame);
        }
        true
    }

    async fn handle_text(&mut self, text: &str, ws: &mut CdpSocket) -> bool {
        let Ok(parsed) = serde_json::from_str::<CdpMessage>(text) else { return true };
        if parsed.method.as_deref() == Some("Page.screencastFrame") {
            let Some(params) = parsed.params else { return true };
            let dim = |v: Option<f64>, fb: u32| v.map(|n| n.round() as u32).filter(|&n| n > 0).unwrap_or(fb);
            let width = dim(params.metadata.as_ref().and_then(|m| m.device_width), DEFAULT_WIDTH);
            let height = dim(params.metadata.as_ref().and_then(|m| m.device_height), DEFAULT_HEIGHT);
            if self.emit_data(params.data.as_deref(), width, height) {
                self.last_emit = Some(Instant::now());
            }
            if let Some(session_id) = params.session_id {
                if let Some(wait) = self.last_emit.and_then(|prev| FRAME_INTERVAL.checked_sub(prev.elapsed())) {
                    tokio::select! { biased; _ = self.stop.notified() => return false, _ = tokio::time::sleep(wait) => {} }
                }
                let ack = json!({"id": self.next_rpc_id, "method": "Page.screencastFrameAck", "params": {"sessionId": session_id}}).to_string();
                self.next_rpc_id += 1;
                return ws.send(Message::Text(ack.into())).await.is_ok();
            }
        } else if !self.saw_frame && parsed.id == Some(2) {
            self.emit_data(parsed.result.as_ref().and_then(|r| r.data.as_deref()), DEFAULT_WIDTH, DEFAULT_HEIGHT);
        }
        true
    }

    async fn handle_msg(&mut self, msg: Message, ws: &mut CdpSocket) -> bool {
        match msg {
            Message::Text(text) => self.handle_text(text.as_str(), ws).await,
            Message::Ping(payload) => ws.send(Message::Pong(payload)).await.is_ok(),
            Message::Close(_) => false,
            Message::Binary(_) | Message::Pong(_) | Message::Frame(_) => true,
        }
    }
}

async fn stream_target(inner: Arc<Inner>, id: String, port: u16, ws_path: String, stop: Arc<Notify>) {
    let Some(mut ws) = connect_cdp(port, &ws_path, &stop).await else { return };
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

    let mut st = StreamState { inner: &inner, id: &id, stop: &stop, next_rpc_id: 3, saw_frame: false, last_emit: None };
    let mut requested_fallback = false;
    let fallback_sleep = tokio::time::sleep(FIRST_FRAME_FALLBACK);
    tokio::pin!(fallback_sleep);

    while inner.watcher_count(&id) > 0 {
        let msg = tokio::select! {
            biased;
            _ = stop.notified() => break,
            _ = &mut fallback_sleep, if !st.saw_frame && !requested_fallback => {
                requested_fallback = true;
                let snap = json!({"id": 2, "method": "Page.captureScreenshot", "params": {"format": "jpeg", "quality": FRAME_QUALITY}}).to_string();
                if ws.send(Message::Text(snap.into())).await.is_err() { break; }
                continue;
            }
            incoming = ws.next() => incoming,
        };
        let Some(Ok(msg)) = msg else { break };
        if !st.handle_msg(msg, &mut ws).await {
            break;
        }
    }

    let stop_cmd = json!({"id": st.next_rpc_id, "method": "Page.stopScreencast", "params": {}}).to_string();
    let _ = tokio::time::timeout(STOP_TIMEOUT, ws.send(Message::Text(stop_cmd.into()))).await;
    let _ = tokio::time::timeout(STOP_TIMEOUT, ws.close(None)).await;
}

fn record_frame(inner: &Inner, id: &str, data: &str, width: u32, height: u32) -> Option<BrowserFrame> {
    let mut state = held(&inner.state);
    if state.watchers.get(id).copied().unwrap_or(0) == 0 {
        return None;
    }
    let SessionState::Active(active) = &mut state.sessions.get_mut(id)?.state else {
        return None;
    };
    let frame = BrowserFrame {
        id: active.info.id.clone(),
        uri: format!("data:image/jpeg;base64,{data}"),
        width,
        height,
        url: active.info.url.clone(),
        title: active.info.title.clone(),
    };
    active.last_frame = Some(frame.clone());
    Some(frame)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::Value;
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
        assert!(matches!(http_body(&compact.as_bytes()[..compact.len() - 1], false), HttpBody::Incomplete));
        assert!(!matches!(http_body(compact.as_bytes(), false), HttpBody::Incomplete));
        assert_eq!(parse_http_json_list(compact.as_bytes()).unwrap(), parsed);
    }

    #[test]
    fn picks_non_blank_loopback_page_and_rejects_external_ws() {
        let target =
            |kind: &str, url: &str, ws_url: &str| CdpTarget { kind: kind.to_owned(), title: url.to_owned(), url: url.to_owned(), ws_url: ws_url.to_owned() };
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

    async fn handle_mock_ws(mut socket: axum::extract::ws::WebSocket, sc: Arc<AtomicU64>, ac: Arc<AtomicU64>, stc: Arc<AtomicU64>) {
        while let Some(Ok(msg)) = socket.recv().await {
            let axum::extract::ws::Message::Text(text) = msg else { continue };
            let Ok(val) = serde_json::from_str::<Value>(text.as_str()) else { continue };
            match val.get("method").and_then(Value::as_str) {
                Some("Page.startScreencast") => {
                    sc.fetch_add(1, Ordering::Relaxed);
                    let frame = json!({
                        "method": "Page.screencastFrame",
                        "params": {"data": "/9j/4AAQ", "sessionId": 7, "metadata": {"deviceWidth": 1024, "deviceHeight": 640}}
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
    }

    fn spawn_mock_cdp(listener: TcpListener, port: u16, sc: Arc<AtomicU64>, ac: Arc<AtomicU64>, stc: Arc<AtomicU64>) -> JoinHandle<()> {
        tokio::spawn(async move {
            let app = axum::Router::new()
                .route(
                    "/json/list",
                    axum::routing::get(move || async move {
                        let payload = json!([{
                            "type": "page", "title": "Demo", "url": "http://127.0.0.1:3000/app",
                            "webSocketDebuggerUrl": format!("ws://127.0.0.1:{port}/devtools/page/p1"),
                        }]);
                        ([(axum::http::header::CONTENT_TYPE, "application/json")], payload.to_string())
                    }),
                )
                .route(
                    "/devtools/page/p1",
                    axum::routing::get(move |ws: axum::extract::ws::WebSocketUpgrade| {
                        let (sc, ac, stc) = (Arc::clone(&sc), Arc::clone(&ac), Arc::clone(&stc));
                        std::future::ready(ws.on_upgrade(move |socket| handle_mock_ws(socket, sc, ac, stc)))
                    }),
                );
            let _ = axum::serve(listener, app).await;
        })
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
        let (started_count, ack_count, stopped_count) = (Arc::new(AtomicU64::new(0)), Arc::new(AtomicU64::new(0)), Arc::new(AtomicU64::new(0)));
        let server = spawn_mock_cdp(listener, port, Arc::clone(&started_count), Arc::clone(&ack_count), Arc::clone(&stopped_count));

        let browsers = Browsers::default();
        let seen_lists = Arc::new(Mutex::new(Vec::<Vec<BrowserSession>>::new()));
        let seen_frames = Arc::new(Mutex::new(Vec::<BrowserFrame>::new()));
        let (sl, sf) = (Arc::clone(&seen_lists), Arc::clone(&seen_frames));
        browsers.when_changed(move |list| sl.lock().unwrap().push(list));
        browsers.when_frame(move |frame| sf.lock().unwrap().push(frame));

        // Verify `prepare` writes a valid loopback config and cleans it up on drop.
        let base = ("npx".to_owned(), vec!["-y".to_owned(), "@playwright/mcp@0.0.87".to_owned()]);
        let prepared = browsers.prepare(dir.path(), "c1", "lead", &base, Arc::new(|| 1234)).unwrap();
        let cfg: Value = serde_json::from_str(&std::fs::read_to_string(prepared.dir().join("playwright.json")).unwrap()).unwrap();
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
            &tokio::runtime::Handle::current(),
            LeaseSpec { id: "mock".to_owned(), channel_id: "c1", handle: "lead", port, tmp_root, dir: lease_dir.clone(), command: base },
            Arc::new(|| 5000),
        );

        let deadline = Instant::now() + Duration::from_secs(3);
        while browsers.list().is_empty() && Instant::now() < deadline {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        let active = browsers.list();
        assert_eq!((active.len(), active[0].url.as_str(), active[0].started_at), (1, "http://127.0.0.1:3000/app", 5000));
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
        assert_eq!((frames[0].uri.as_str(), frames[0].width, frames[0].height), ("data:image/jpeg;base64,/9j/4AAQ", 1024, 640));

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
        assert!(browsers.list().is_empty() && !lease_dir.exists());
        server.abort();
    }
}
