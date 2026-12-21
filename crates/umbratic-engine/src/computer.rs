//! Background per-window computer use and live preview (`computer.list`, `computer.watch`, `--mcp-computer`).
//!
//! Inspired by background-first computer-use drivers (no foreground hijacking, per-window capture and input):
//! - **Linux**: launches apps inside an isolated headless Sway compositor (`WLR_BACKENDS=headless`,
//!   `WLR_LIBINPUT_NO_DEVICES=1`) so nothing pops up on the person's desktop or steals mouse/keyboard focus.
//!   Screenshots come from `grim`, pointer input from `swaymsg seat seat0 cursor …`, and keyboard input from `wtype`.
//!   Can also list and attach to existing Hyprland/Sway/X11 windows, capturing only that window's region.
//! - **macOS**: lists windows via CoreGraphics (`CGWindowListCopyWindowInfo`), launches apps in the background
//!   (`open -g`), captures single windows even when occluded (`screencapture -l <windowID> -x -o`), and dispatches
//!   background input via Accessibility / `CGEventPostToPid`.
//! - **Windows**: lists windows via `EnumWindows`, launches with `SW_SHOWNOACTIVATE`, captures occluded windows via
//!   `PrintWindow(..., PW_RENDERFULLCONTENT)`, and posts background input via `PostMessageW`.
//!
//! Live frames stream to watching Umbratic windows (`computer.watch`) only while at least one viewer is open, keeping
//! idle overhead at zero.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant};

use base64::engine::general_purpose::STANDARD as BASE64;
use base64::Engine as _;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use tokio::sync::Notify;
use tokio::task::JoinHandle;

use crate::model::{ComputerFrame, ComputerSession};

/// Default virtual window dimensions for a background app session.
pub const DEFAULT_WIDTH: u32 = 1280;
pub const DEFAULT_HEIGHT: u32 = 820;
const MIN_DIM: u32 = 320;
const MAX_DIM: u32 = 2560;
/// Live preview capture cadence (~5 FPS) while a viewer is open.
const FRAME_INTERVAL: Duration = Duration::from_millis(200);
/// JPEG quality for window screenshots.
const JPEG_QUALITY: u8 = 85;
/// Maximum wait for a single `computer_wait` call.
const MAX_WAIT_MS: u64 = 10_000;
/// Maximum wait for a launched headless compositor to bind its Wayland & IPC sockets.
const COMPOSITOR_READY_TIMEOUT: Duration = Duration::from_secs(6);
/// Maximum wait for a launched app's first window to appear in the compositor tree.
const WINDOW_APPEAR_TIMEOUT: Duration = Duration::from_secs(4);

static NEXT_SEQ: AtomicU64 = AtomicU64::new(1);

type ChangedHook = Arc<dyn Fn(Vec<ComputerSession>) + Send + Sync>;
type FrameHook = Arc<dyn Fn(ComputerFrame) + Send + Sync>;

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

fn clamp_dim(val: Option<u32>, default: u32) -> u32 {
    val.unwrap_or(default).clamp(MIN_DIM, MAX_DIM)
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

/// Summary of a visible desktop window returned by `computer_list_windows`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WindowInfo {
    pub id: String,
    pub app: String,
    pub title: String,
    pub x: i32,
    pub y: i32,
    pub width: u32,
    pub height: u32,
    /// True if this window is an already-open Umbratic background computer-use session.
    pub background: bool,
}

/// Captured window screenshot returned to MCP tools and live viewers.
#[derive(Clone, Debug)]
pub struct CapturedWindow {
    pub session: ComputerSession,
    pub jpeg_base64: String,
    pub mime_type: &'static str,
}

impl CapturedWindow {
    pub fn frame(&self) -> ComputerFrame {
        ComputerFrame {
            id: self.session.id.clone(),
            uri: format!("data:{};base64,{}", self.mime_type, self.jpeg_base64),
            width: self.session.width,
            height: self.session.height,
            app: self.session.app.clone(),
            title: self.session.title.clone(),
        }
    }
}

/// Active background & attached computer-use sessions across all running turns.
#[derive(Clone, Default)]
pub struct Computers {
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
    sessions: HashMap<String, Arc<SessionEntry>>,
    watchers: HashMap<String, usize>,
}

struct SessionEntry {
    id: String,
    lease_id: String,
    channel_id: String,
    handle: String,
    started_at: i64,
    background: bool,
    meta: Mutex<SessionMeta>,
    backend: Mutex<Backend>,
    cancel: Arc<Notify>,
    watch: Arc<Notify>,
    task: Mutex<Option<JoinHandle<()>>>,
}

struct SessionMeta {
    app: String,
    title: String,
    width: u32,
    height: u32,
    last_frame: Option<ComputerFrame>,
}

impl SessionEntry {
    fn snapshot(&self) -> ComputerSession {
        let meta = held(&self.meta);
        ComputerSession {
            id: self.id.clone(),
            channel_id: self.channel_id.clone(),
            handle: self.handle.clone(),
            app: meta.app.clone(),
            title: meta.title.clone(),
            width: meta.width,
            height: meta.height,
            started_at: self.started_at,
            background: self.background,
        }
    }

    fn shutdown(&self) {
        self.cancel.notify_waiters();
        if let Some(task) = held(&self.task).take() {
            task.abort();
        }
        held(&self.backend).cleanup();
    }
}

/// RAII lease bound to a single agent turn: dropping it closes every background app session that turn opened.
pub struct ComputerLease {
    inner: Arc<Inner>,
    lease_id: String,
    channel_id: String,
    handle: String,
    data_dir: PathBuf,
}

impl ComputerLease {
    pub fn id(&self) -> &str {
        &self.lease_id
    }

    pub fn channel_id(&self) -> &str {
        &self.channel_id
    }

    pub fn handle(&self) -> &str {
        &self.handle
    }

    pub fn data_dir(&self) -> &Path {
        &self.data_dir
    }
}

impl Drop for ComputerLease {
    fn drop(&mut self) {
        let removed: Vec<Arc<SessionEntry>> = {
            let mut state = held(&self.inner.state);
            let ids: Vec<String> = state
                .sessions
                .iter()
                .filter(|(_, entry)| entry.lease_id == self.lease_id)
                .map(|(id, _)| id.clone())
                .collect();
            ids.into_iter().filter_map(|id| state.sessions.remove(&id)).collect()
        };
        if removed.is_empty() {
            return;
        }
        for entry in removed {
            entry.shutdown();
        }
        let list = active_list(&held(&self.inner.state));
        self.inner.emit_changed(list);
    }
}

/// RAII guard for one WebSocket connection's `computer.watch` subscription.
pub struct ComputerWatchGuard {
    inner: Arc<Inner>,
    current: Option<String>,
}

impl ComputerWatchGuard {
    pub fn set(&mut self, next: Option<String>) -> Option<ComputerFrame> {
        let next = next.filter(|id| !id.is_empty());
        if self.current == next {
            return None;
        }
        let mut state = held(&self.inner.state);
        if let Some(old) = self.current.take() {
            decrement_watcher(&mut state, &old);
        }
        if let Some(id) = next {
            *state.watchers.entry(id.clone()).or_insert(0) += 1;
            let cached = state.sessions.get(&id).and_then(|entry| {
                entry.watch.notify_one();
                held(&entry.meta).last_frame.clone()
            });
            self.current = Some(id);
            cached
        } else {
            None
        }
    }
}

impl Drop for ComputerWatchGuard {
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

fn active_list(state: &State) -> Vec<ComputerSession> {
    let mut list: Vec<ComputerSession> = state.sessions.values().map(|entry| entry.snapshot()).collect();
    list.sort_by(|a, b| a.started_at.cmp(&b.started_at).then_with(|| a.id.cmp(&b.id)));
    list
}

impl Inner {
    fn emit_changed(&self, list: Vec<ComputerSession>) {
        let hook = held(&self.hooks).changed.clone();
        if let Some(hook) = hook {
            hook(list);
        }
    }

    fn emit_frame(&self, frame: ComputerFrame) {
        let hook = held(&self.hooks).frame.clone();
        if let Some(hook) = hook {
            hook(frame);
        }
    }

    fn watcher_count(&self, id: &str) -> usize {
        held(&self.state).watchers.get(id).copied().unwrap_or(0)
    }
}

impl Computers {
    pub fn when_changed(&self, hook: impl Fn(Vec<ComputerSession>) + Send + Sync + 'static) {
        held(&self.inner.hooks).changed = Some(Arc::new(hook));
    }

    pub fn when_frame(&self, hook: impl Fn(ComputerFrame) + Send + Sync + 'static) {
        held(&self.inner.hooks).frame = Some(Arc::new(hook));
    }

    pub fn register_watcher(&self) -> ComputerWatchGuard {
        ComputerWatchGuard { inner: Arc::clone(&self.inner), current: None }
    }

    pub fn list(&self) -> Vec<ComputerSession> {
        active_list(&held(&self.inner.state))
    }

    /// Creates a turn-scoped lease; dropping it cleans up all background sessions opened by that turn.
    pub fn lease(&self, data_dir: &Path, channel_id: &str, handle: &str) -> ComputerLease {
        ComputerLease {
            inner: Arc::clone(&self.inner),
            lease_id: next_id(),
            channel_id: channel_id.to_owned(),
            handle: handle.to_owned(),
            data_dir: data_dir.to_owned(),
        }
    }

    /// Shuts down all active sessions cleanly when the engine exits.
    pub fn shutdown(&self) {
        let removed: Vec<Arc<SessionEntry>> = {
            let mut state = held(&self.inner.state);
            state.sessions.drain().map(|(_, entry)| entry).collect()
        };
        for entry in removed {
            entry.shutdown();
        }
    }

    /// Lists currently open desktop windows plus any active background computer-use sessions.
    pub async fn list_windows(&self) -> Result<Vec<WindowInfo>, String> {
        let active: Vec<WindowInfo> = self
            .list()
            .into_iter()
            .map(|session| WindowInfo {
                id: session.id,
                app: session.app,
                title: session.title,
                x: 0,
                y: 0,
                width: session.width,
                height: session.height,
                background: session.background,
            })
            .collect();
        let desktop = tokio::task::spawn_blocking(platform::list_desktop_windows)
            .await
            .map_err(|error| format!("Could not list windows: {error}"))?;
        let mut combined = active;
        combined.extend(desktop);
        Ok(combined)
    }

    /// Launches an app/command in an isolated background window and returns its session + initial screenshot.
    #[allow(clippy::too_many_arguments)]
    pub async fn open_app(
        &self,
        data_dir: &Path,
        lease_id: &str,
        channel_id: &str,
        handle: &str,
        command: String,
        args: Vec<String>,
        app_name: Option<String>,
        cwd: Option<PathBuf>,
        env: HashMap<String, String>,
        width: Option<u32>,
        height: Option<u32>,
    ) -> Result<CapturedWindow, String> {
        let command = command.trim().to_owned();
        if command.is_empty() {
            return Err("`command` is required to launch an application.".to_owned());
        }
        let id = next_id();
        let width = clamp_dim(width, DEFAULT_WIDTH);
        let height = clamp_dim(height, DEFAULT_HEIGHT);
        let tmp_root = data_dir.join("tmp");
        let session_dir = tmp_root.join(format!("computer-{id}"));
        let app_label = app_name
            .as_deref()
            .map(str::trim)
            .filter(|name| !name.is_empty())
            .map(str::to_owned)
            .unwrap_or_else(|| infer_app_name(&command));

        let launch_id = id.clone();
        let launch_cmd = command.clone();
        let launch_args = args.clone();
        let launch_app = app_label.clone();
        let launch_root = tmp_root.clone();
        let launch_dir = session_dir.clone();
        let backend = tokio::task::spawn_blocking(move || {
            platform::launch_background(&launch_id, &launch_root, &launch_dir, &launch_cmd, &launch_args, &launch_app, cwd.as_deref(), &env, width, height)
        })
        .await
        .map_err(|error| format!("Background app launch failed: {error}"))??;

        let background = backend.is_background();
        let entry = self.register_session(id, lease_id, channel_id, handle, app_label, width, height, background, backend);
        self.capture_entry(&entry).await
    }

    /// Attaches to an existing desktop window by `window_id` or `app`/`title` filter without capturing the full desktop.
    #[allow(clippy::too_many_arguments)]
    pub async fn attach_window(
        &self,
        lease_id: &str,
        channel_id: &str,
        handle: &str,
        window_id: Option<String>,
        app: Option<String>,
        title: Option<String>,
    ) -> Result<CapturedWindow, String> {
        // If `window_id` already matches an active session id, return a fresh screenshot of it.
        if let Some(ref wanted_id) = window_id {
            if let Some(existing) = self.session(wanted_id) {
                return self.capture_entry(&existing).await;
            }
        }
        let windows = tokio::task::spawn_blocking(platform::list_desktop_windows)
            .await
            .map_err(|error| format!("Could not list windows: {error}"))?;
        let matched = match_window(&windows, window_id.as_deref(), app.as_deref(), title.as_deref())
            .ok_or_else(|| "No matching desktop window was found. Call `computer_list_windows` to inspect open windows, or use `computer_open_app` to launch an app in the background.".to_owned())?;
        let id = next_id();
        let backend = platform::attach_desktop_window(&matched)?;
        let background = backend.is_background();
        let entry = self.register_session(id, lease_id, channel_id, handle, matched.app.clone(), matched.width.max(1), matched.height.max(1), background, backend);
        {
            held(&entry.meta).title = matched.title;
        }
        self.capture_entry(&entry).await
    }

    pub async fn screenshot(&self, session_id: &str) -> Result<CapturedWindow, String> {
        let entry = self.require_session(session_id)?;
        self.capture_entry(&entry).await
    }

    pub async fn click(&self, session_id: &str, x: i32, y: i32, button: MouseButton, clicks: u8, capture: bool) -> Result<Option<CapturedWindow>, String> {
        let entry = self.require_session(session_id)?;
        let target = Arc::clone(&entry);
        tokio::task::spawn_blocking(move || held(&target.backend).click(x, y, button, clicks.clamp(1, 3)))
            .await
            .map_err(|error| format!("Click failed: {error}"))??;
        tokio::time::sleep(Duration::from_millis(80)).await;
        if capture { Ok(Some(self.capture_entry(&entry).await?)) } else { self.refresh_if_watched(&entry).await; Ok(None) }
    }

    pub async fn move_cursor(&self, session_id: &str, x: i32, y: i32, capture: bool) -> Result<Option<CapturedWindow>, String> {
        let entry = self.require_session(session_id)?;
        let target = Arc::clone(&entry);
        tokio::task::spawn_blocking(move || held(&target.backend).move_cursor(x, y))
            .await
            .map_err(|error| format!("Cursor move failed: {error}"))??;
        tokio::time::sleep(Duration::from_millis(60)).await;
        if capture { Ok(Some(self.capture_entry(&entry).await?)) } else { self.refresh_if_watched(&entry).await; Ok(None) }
    }

    pub async fn drag(&self, session_id: &str, x1: i32, y1: i32, x2: i32, y2: i32, capture: bool) -> Result<Option<CapturedWindow>, String> {
        let entry = self.require_session(session_id)?;
        let target = Arc::clone(&entry);
        tokio::task::spawn_blocking(move || held(&target.backend).drag(x1, y1, x2, y2))
            .await
            .map_err(|error| format!("Drag failed: {error}"))??;
        tokio::time::sleep(Duration::from_millis(80)).await;
        if capture { Ok(Some(self.capture_entry(&entry).await?)) } else { self.refresh_if_watched(&entry).await; Ok(None) }
    }

    pub async fn scroll(&self, session_id: &str, x: i32, y: i32, delta_x: i32, delta_y: i32, capture: bool) -> Result<Option<CapturedWindow>, String> {
        let entry = self.require_session(session_id)?;
        let target = Arc::clone(&entry);
        tokio::task::spawn_blocking(move || held(&target.backend).scroll(x, y, delta_x, delta_y))
            .await
            .map_err(|error| format!("Scroll failed: {error}"))??;
        tokio::time::sleep(Duration::from_millis(80)).await;
        if capture { Ok(Some(self.capture_entry(&entry).await?)) } else { self.refresh_if_watched(&entry).await; Ok(None) }
    }

    pub async fn type_text(&self, session_id: &str, text: String, capture: bool) -> Result<Option<CapturedWindow>, String> {
        let entry = self.require_session(session_id)?;
        let target = Arc::clone(&entry);
        tokio::task::spawn_blocking(move || held(&target.backend).type_text(&text))
            .await
            .map_err(|error| format!("Typing failed: {error}"))??;
        tokio::time::sleep(Duration::from_millis(80)).await;
        if capture { Ok(Some(self.capture_entry(&entry).await?)) } else { self.refresh_if_watched(&entry).await; Ok(None) }
    }

    pub async fn press_key(&self, session_id: &str, key: String, capture: bool) -> Result<Option<CapturedWindow>, String> {
        let entry = self.require_session(session_id)?;
        let target = Arc::clone(&entry);
        tokio::task::spawn_blocking(move || held(&target.backend).press_key(&key))
            .await
            .map_err(|error| format!("Key press failed: {error}"))??;
        tokio::time::sleep(Duration::from_millis(80)).await;
        if capture { Ok(Some(self.capture_entry(&entry).await?)) } else { self.refresh_if_watched(&entry).await; Ok(None) }
    }

    pub async fn wait(&self, session_id: &str, ms: u64) -> Result<CapturedWindow, String> {
        let entry = self.require_session(session_id)?;
        tokio::time::sleep(Duration::from_millis(ms.min(MAX_WAIT_MS))).await;
        self.capture_entry(&entry).await
    }

    pub fn close_session(&self, session_id: &str) -> Result<String, String> {
        let removed = {
            let mut state = held(&self.inner.state);
            state.sessions.remove(session_id)
        };
        let Some(entry) = removed else {
            return Err(format!("No active computer-use session `{session_id}`."));
        };
        let app = entry.snapshot().app;
        entry.shutdown();
        let list = active_list(&held(&self.inner.state));
        self.inner.emit_changed(list);
        Ok(app)
    }

    fn session(&self, id: &str) -> Option<Arc<SessionEntry>> {
        held(&self.inner.state).sessions.get(id).cloned()
    }

    fn require_session(&self, id: &str) -> Result<Arc<SessionEntry>, String> {
        self.session(id).ok_or_else(|| format!("No active computer-use session `{id}`. Call `computer_open_app` or `computer_attach_window` first."))
    }

    #[allow(clippy::too_many_arguments)]
    fn register_session(
        &self,
        id: String,
        lease_id: &str,
        channel_id: &str,
        handle: &str,
        app: String,
        width: u32,
        height: u32,
        background: bool,
        backend: Backend,
    ) -> Arc<SessionEntry> {
        let entry = Arc::new(SessionEntry {
            id: id.clone(),
            lease_id: lease_id.to_owned(),
            channel_id: channel_id.to_owned(),
            handle: handle.to_owned(),
            started_at: crate::store::now(),
            background,
            meta: Mutex::new(SessionMeta {
                app,
                title: String::new(),
                width,
                height,
                last_frame: None,
            }),
            backend: Mutex::new(backend),
            cancel: Arc::new(Notify::new()),
            watch: Arc::new(Notify::new()),
            task: Mutex::new(None),
        });
        let inner = Arc::clone(&self.inner);
        let loop_entry = Arc::clone(&entry);
        let task = tokio::spawn(async move {
            stream_loop(inner, loop_entry).await;
        });
        *held(&entry.task) = Some(task);

        let list = {
            let mut state = held(&self.inner.state);
            state.sessions.insert(id, Arc::clone(&entry));
            active_list(&state)
        };
        self.inner.emit_changed(list);
        entry
    }

    async fn refresh_if_watched(&self, entry: &Arc<SessionEntry>) {
        if self.inner.watcher_count(&entry.id) > 0 {
            let _ = self.capture_entry(entry).await;
        }
    }

    async fn capture_entry(&self, entry: &Arc<SessionEntry>) -> Result<CapturedWindow, String> {
        let target = Arc::clone(entry);
        let shot = tokio::task::spawn_blocking(move || held(&target.backend).capture())
            .await
            .map_err(|error| format!("Screenshot failed: {error}"))??;
        let jpeg_base64 = BASE64.encode(&shot.jpeg);
        let mut meta_changed = false;
        let (session, frame) = {
            let mut meta = held(&entry.meta);
            if let Some(title) = shot.title.filter(|t| !t.trim().is_empty()) {
                if meta.title != title {
                    meta.title = title;
                    meta_changed = true;
                }
            }
            if shot.width > 0 && (meta.width != shot.width || meta.height != shot.height) {
                meta.width = shot.width;
                meta.height = shot.height;
                meta_changed = true;
            }
            let session = ComputerSession {
                id: entry.id.clone(),
                channel_id: entry.channel_id.clone(),
                handle: entry.handle.clone(),
                app: meta.app.clone(),
                title: meta.title.clone(),
                width: meta.width,
                height: meta.height,
                started_at: entry.started_at,
                background: entry.background,
            };
            let frame = ComputerFrame {
                id: session.id.clone(),
                uri: format!("data:image/jpeg;base64,{jpeg_base64}"),
                width: session.width,
                height: session.height,
                app: session.app.clone(),
                title: session.title.clone(),
            };
            meta.last_frame = Some(frame.clone());
            (session, frame)
        };
        if meta_changed {
            let list = active_list(&held(&self.inner.state));
            self.inner.emit_changed(list);
        }
        if self.inner.watcher_count(&entry.id) > 0 {
            self.inner.emit_frame(frame);
        }
        Ok(CapturedWindow { session, jpeg_base64, mime_type: "image/jpeg" })
    }
}

/// Streams live window frames while at least one viewer is watching `entry` (`computer.watch`).
async fn stream_loop(inner: Arc<Inner>, entry: Arc<SessionEntry>) {
    loop {
        if inner.watcher_count(&entry.id) == 0 {
            tokio::select! {
                _ = entry.cancel.notified() => break,
                _ = entry.watch.notified() => continue,
            }
        }
        let target = Arc::clone(&entry);
        let shot = tokio::task::spawn_blocking(move || held(&target.backend).capture()).await;
        if let Ok(Ok(shot)) = shot {
            let jpeg_base64 = BASE64.encode(&shot.jpeg);
            let mut meta_changed = false;
            let frame = {
                let mut meta = held(&entry.meta);
                if let Some(title) = shot.title.filter(|t| !t.trim().is_empty()) {
                    if meta.title != title {
                        meta.title = title;
                        meta_changed = true;
                    }
                }
                if shot.width > 0 && (meta.width != shot.width || meta.height != shot.height) {
                    meta.width = shot.width;
                    meta.height = shot.height;
                    meta_changed = true;
                }
                let frame = ComputerFrame {
                    id: entry.id.clone(),
                    uri: format!("data:image/jpeg;base64,{jpeg_base64}"),
                    width: meta.width,
                    height: meta.height,
                    app: meta.app.clone(),
                    title: meta.title.clone(),
                };
                meta.last_frame = Some(frame.clone());
                frame
            };
            if meta_changed {
                let list = active_list(&held(&inner.state));
                inner.emit_changed(list);
            }
            if inner.watcher_count(&entry.id) > 0 {
                inner.emit_frame(frame);
            }
        }
        tokio::select! {
            _ = entry.cancel.notified() => break,
            _ = tokio::time::sleep(FRAME_INTERVAL) => {}
        }
    }
}

/// Mouse button for `computer_click`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum MouseButton {
    #[default]
    Left,
    Right,
    Middle,
}

/// Raw capture result from a platform backend.
struct RawCapture {
    jpeg: Vec<u8>,
    width: u32,
    height: u32,
    title: Option<String>,
}

/// Extracts a concise human-readable app label from a binary path or command string.
pub fn infer_app_name(command: &str) -> String {
    let base = Path::new(command.trim())
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or(command.trim());
    let stem = base.strip_suffix(".exe").or_else(|| base.strip_suffix(".app")).unwrap_or(base);
    let mut chars = stem.chars();
    match chars.next() {
        Some(first) => format!("{}{}", first.to_uppercase(), chars.as_str()),
        None => "App".to_owned(),
    }
}

/// Matches a window by exact id, or case-insensitive substring on app/title.
pub fn match_window(windows: &[WindowInfo], window_id: Option<&str>, app: Option<&str>, title: Option<&str>) -> Option<WindowInfo> {
    if let Some(id) = window_id.map(str::trim).filter(|s| !s.is_empty()) {
        if let Some(found) = windows.iter().find(|w| w.id == id) {
            return Some(found.clone());
        }
    }
    let app_q = app.map(|s| s.trim().to_ascii_lowercase()).filter(|s| !s.is_empty());
    let title_q = title.map(|s| s.trim().to_ascii_lowercase()).filter(|s| !s.is_empty());
    if app_q.is_none() && title_q.is_none() {
        return None;
    }
    windows
        .iter()
        .find(|w| {
            let app_ok = app_q.as_deref().is_none_or(|q| w.app.to_ascii_lowercase().contains(q));
            let title_ok = title_q.as_deref().is_none_or(|q| w.title.to_ascii_lowercase().contains(q));
            app_ok && title_ok
        })
        .cloned()
}

/// Parses a human key chord like `"ctrl+shift+k"` or `"Return"` into `(modifiers, key)`.
pub fn parse_key_chord(spec: &str) -> (Vec<String>, String) {
    let parts: Vec<&str> = spec.split('+').map(str::trim).filter(|p| !p.is_empty()).collect();
    if parts.is_empty() {
        return (Vec::new(), String::new());
    }
    let mut mods = Vec::new();
    for part in &parts[..parts.len() - 1] {
        let lower = part.to_ascii_lowercase();
        let norm = match lower.as_str() {
            "ctrl" | "control" => "ctrl",
            "alt" | "option" | "opt" => "alt",
            "shift" => "shift",
            "super" | "meta" | "cmd" | "command" | "win" | "logo" => "logo",
            other => other,
        };
        mods.push(norm.to_owned());
    }
    let last = parts[parts.len() - 1];
    let key = match last.to_ascii_lowercase().as_str() {
        "enter" | "return" => "Return",
        "esc" | "escape" => "Escape",
        "tab" => "Tab",
        "space" => "space",
        "backspace" => "BackSpace",
        "delete" | "del" => "Delete",
        "up" | "arrowup" => "Up",
        "down" | "arrowdown" => "Down",
        "left" | "arrowleft" => "Left",
        "right" | "arrowright" => "Right",
        "home" => "Home",
        "end" => "End",
        "pageup" | "pgup" => "Prior",
        "pagedown" | "pgdn" => "Next",
        _ => last,
    };
    (mods, key.to_owned())
}

// ---------------------------------------------------------------------------
// Platform backends
// ---------------------------------------------------------------------------

enum Backend {
    #[cfg(target_os = "linux")]
    LinuxHeadlessSway(platform::HeadlessSway),
    #[cfg(target_os = "linux")]
    LinuxAttached(platform::AttachedLinuxWindow),
    #[cfg(target_os = "macos")]
    MacWindow(platform::MacWindow),
    #[cfg(target_os = "windows")]
    WinWindow(platform::WinWindow),
    #[cfg(not(any(target_os = "linux", target_os = "macos", target_os = "windows")))]
    Unsupported,
}

impl Backend {
    fn is_background(&self) -> bool {
        match self {
            #[cfg(target_os = "linux")]
            Backend::LinuxHeadlessSway(_) => true,
            #[cfg(target_os = "linux")]
            Backend::LinuxAttached(w) => w.is_x11,
            #[cfg(target_os = "macos")]
            Backend::MacWindow(_) => true,
            #[cfg(target_os = "windows")]
            Backend::WinWindow(_) => true,
            #[cfg(not(any(target_os = "linux", target_os = "macos", target_os = "windows")))]
            Backend::Unsupported => false,
        }
    }

    fn capture(&mut self) -> Result<RawCapture, String> {
        match self {
            #[cfg(target_os = "linux")]
            Backend::LinuxHeadlessSway(s) => s.capture(),
            #[cfg(target_os = "linux")]
            Backend::LinuxAttached(w) => w.capture(),
            #[cfg(target_os = "macos")]
            Backend::MacWindow(m) => m.capture(),
            #[cfg(target_os = "windows")]
            Backend::WinWindow(w) => w.capture(),
            #[cfg(not(any(target_os = "linux", target_os = "macos", target_os = "windows")))]
            Backend::Unsupported => Err("Computer use is not supported on this OS.".to_owned()),
        }
    }

    fn click(&mut self, x: i32, y: i32, button: MouseButton, clicks: u8) -> Result<(), String> {
        match self {
            #[cfg(target_os = "linux")]
            Backend::LinuxHeadlessSway(s) => s.click(x, y, button, clicks),
            #[cfg(target_os = "linux")]
            Backend::LinuxAttached(w) => w.click(x, y, button, clicks),
            #[cfg(target_os = "macos")]
            Backend::MacWindow(m) => m.click(x, y, button, clicks),
            #[cfg(target_os = "windows")]
            Backend::WinWindow(w) => w.click(x, y, button, clicks),
            #[cfg(not(any(target_os = "linux", target_os = "macos", target_os = "windows")))]
            Backend::Unsupported => Err("Computer use is not supported on this OS.".to_owned()),
        }
    }

    fn move_cursor(&mut self, x: i32, y: i32) -> Result<(), String> {
        match self {
            #[cfg(target_os = "linux")]
            Backend::LinuxHeadlessSway(s) => s.move_cursor(x, y),
            #[cfg(target_os = "linux")]
            Backend::LinuxAttached(w) => w.move_cursor(x, y),
            #[cfg(target_os = "macos")]
            Backend::MacWindow(m) => m.move_cursor(x, y),
            #[cfg(target_os = "windows")]
            Backend::WinWindow(w) => w.move_cursor(x, y),
            #[cfg(not(any(target_os = "linux", target_os = "macos", target_os = "windows")))]
            Backend::Unsupported => Err("Computer use is not supported on this OS.".to_owned()),
        }
    }

    fn drag(&mut self, x1: i32, y1: i32, x2: i32, y2: i32) -> Result<(), String> {
        match self {
            #[cfg(target_os = "linux")]
            Backend::LinuxHeadlessSway(s) => s.drag(x1, y1, x2, y2),
            #[cfg(target_os = "linux")]
            Backend::LinuxAttached(w) => w.drag(x1, y1, x2, y2),
            #[cfg(target_os = "macos")]
            Backend::MacWindow(m) => m.drag(x1, y1, x2, y2),
            #[cfg(target_os = "windows")]
            Backend::WinWindow(w) => w.drag(x1, y1, x2, y2),
            #[cfg(not(any(target_os = "linux", target_os = "macos", target_os = "windows")))]
            Backend::Unsupported => Err("Computer use is not supported on this OS.".to_owned()),
        }
    }

    fn scroll(&mut self, x: i32, y: i32, delta_x: i32, delta_y: i32) -> Result<(), String> {
        match self {
            #[cfg(target_os = "linux")]
            Backend::LinuxHeadlessSway(s) => s.scroll(x, y, delta_x, delta_y),
            #[cfg(target_os = "linux")]
            Backend::LinuxAttached(w) => w.scroll(x, y, delta_x, delta_y),
            #[cfg(target_os = "macos")]
            Backend::MacWindow(m) => m.scroll(x, y, delta_x, delta_y),
            #[cfg(target_os = "windows")]
            Backend::WinWindow(w) => w.scroll(x, y, delta_x, delta_y),
            #[cfg(not(any(target_os = "linux", target_os = "macos", target_os = "windows")))]
            Backend::Unsupported => Err("Computer use is not supported on this OS.".to_owned()),
        }
    }

    fn type_text(&mut self, text: &str) -> Result<(), String> {
        match self {
            #[cfg(target_os = "linux")]
            Backend::LinuxHeadlessSway(s) => s.type_text(text),
            #[cfg(target_os = "linux")]
            Backend::LinuxAttached(w) => w.type_text(text),
            #[cfg(target_os = "macos")]
            Backend::MacWindow(m) => m.type_text(text),
            #[cfg(target_os = "windows")]
            Backend::WinWindow(w) => w.type_text(text),
            #[cfg(not(any(target_os = "linux", target_os = "macos", target_os = "windows")))]
            Backend::Unsupported => Err("Computer use is not supported on this OS.".to_owned()),
        }
    }

    fn press_key(&mut self, key: &str) -> Result<(), String> {
        match self {
            #[cfg(target_os = "linux")]
            Backend::LinuxHeadlessSway(s) => s.press_key(key),
            #[cfg(target_os = "linux")]
            Backend::LinuxAttached(w) => w.press_key(key),
            #[cfg(target_os = "macos")]
            Backend::MacWindow(m) => m.press_key(key),
            #[cfg(target_os = "windows")]
            Backend::WinWindow(w) => w.press_key(key),
            #[cfg(not(any(target_os = "linux", target_os = "macos", target_os = "windows")))]
            Backend::Unsupported => Err("Computer use is not supported on this OS.".to_owned()),
        }
    }

    fn cleanup(&mut self) {
        match self {
            #[cfg(target_os = "linux")]
            Backend::LinuxHeadlessSway(s) => s.cleanup(),
            #[cfg(target_os = "linux")]
            Backend::LinuxAttached(_) => {}
            #[cfg(target_os = "macos")]
            Backend::MacWindow(m) => m.cleanup(),
            #[cfg(target_os = "windows")]
            Backend::WinWindow(w) => w.cleanup(),
            #[cfg(not(any(target_os = "linux", target_os = "macos", target_os = "windows")))]
            Backend::Unsupported => {}
        }
    }
}

#[cfg(target_os = "linux")]
mod platform {
    use super::*;
    use std::io::{Read, Write};
    use std::os::unix::net::UnixStream;

    /// Minimal pure-Rust Wayland client speaking `zwlr_virtual_pointer_v1` over the headless Sway socket.
    /// Keeping this open gives `seat0` a real `WL_SEAT_CAPABILITY_POINTER` device so GTK/WebKit/Qt/XWayland
    /// apps receive real hover, click, drag, and smooth scroll events completely invisibly in the background.
    pub(super) struct VirtualPointer {
        stream: UnixStream,
        pointer_id: u32,
        next_sync_id: u32,
        start: Instant,
    }

    impl VirtualPointer {
        const BTN_LEFT: u32 = 0x110;
        const BTN_RIGHT: u32 = 0x111;
        const BTN_MIDDLE: u32 = 0x112;

        fn connect(socket_path: &Path) -> Result<Self, String> {
            let mut stream = UnixStream::connect(socket_path)
                .map_err(|error| format!("Could not connect to headless Wayland socket: {error}"))?;
            let _ = stream.set_read_timeout(Some(Duration::from_secs(3)));
            let _ = stream.set_write_timeout(Some(Duration::from_secs(3)));

            // 1. wl_display(1)::get_registry(opcode=1, new_id=2)
            Self::send_msg(&mut stream, 1, 1, &2u32.to_ne_bytes())?;
            // 2. wl_display(1)::sync(opcode=0, new_id=3)
            Self::send_msg(&mut stream, 1, 0, &3u32.to_ne_bytes())?;

            let mut mgr: Option<(u32, u32)> = None;
            Self::read_until_sync(&mut stream, 3, |obj, opcode, payload| {
                // wl_registry(2)::global(opcode=0): name:u32, interface:string, version:u32
                if obj == 2 && opcode == 0 && payload.len() >= 12 {
                    let name = u32::from_ne_bytes(payload[0..4].try_into().unwrap());
                    let str_len = u32::from_ne_bytes(payload[4..8].try_into().unwrap()) as usize;
                    let padded = (str_len + 3) & !3;
                    if 8 + padded + 4 <= payload.len() && str_len > 0 {
                        let iface = std::str::from_utf8(&payload[8..8 + str_len - 1]).unwrap_or("");
                        let version = u32::from_ne_bytes(payload[8 + padded..8 + padded + 4].try_into().unwrap());
                        if iface == "zwlr_virtual_pointer_manager_v1" {
                            mgr = Some((name, version));
                        }
                    }
                }
            })?;

            let (mgr_name, mgr_ver) = mgr.ok_or_else(|| "Headless compositor does not expose zwlr_virtual_pointer_manager_v1.".to_owned())?;
            let bind_ver = mgr_ver.min(2);
            // 3. wl_registry(2)::bind(opcode=0): name:u32, interface:string, version:u32, new_id:u32(4)
            let iface = b"zwlr_virtual_pointer_manager_v1\0";
            let mut bind_payload = Vec::new();
            bind_payload.extend_from_slice(&mgr_name.to_ne_bytes());
            bind_payload.extend_from_slice(&(iface.len() as u32).to_ne_bytes());
            bind_payload.extend_from_slice(iface);
            while !bind_payload.len().is_multiple_of(4) {
                bind_payload.push(0);
            }
            bind_payload.extend_from_slice(&bind_ver.to_ne_bytes());
            bind_payload.extend_from_slice(&4u32.to_ne_bytes());
            Self::send_msg(&mut stream, 2, 0, &bind_payload)?;

            // 4. zwlr_virtual_pointer_manager_v1(4)::create_virtual_pointer(opcode=0): seat:object(0=null), new_id:u32(5)
            let mut create_payload = Vec::with_capacity(8);
            create_payload.extend_from_slice(&0u32.to_ne_bytes());
            create_payload.extend_from_slice(&5u32.to_ne_bytes());
            Self::send_msg(&mut stream, 4, 0, &create_payload)?;

            // 5. sync(new_id=6) so Sway registers the virtual pointer on seat0 before any app connects.
            Self::send_msg(&mut stream, 1, 0, &6u32.to_ne_bytes())?;
            Self::read_until_sync(&mut stream, 6, |_, _, _| {})?;

            Ok(VirtualPointer {
                stream,
                pointer_id: 5,
                next_sync_id: 7,
                start: Instant::now(),
            })
        }

        fn send_msg(stream: &mut UnixStream, obj_id: u32, opcode: u16, payload: &[u8]) -> Result<(), String> {
            let size = (8 + payload.len()) as u16;
            let header_hi = ((size as u32) << 16) | (opcode as u32);
            let mut buf = Vec::with_capacity(size as usize);
            buf.extend_from_slice(&obj_id.to_ne_bytes());
            buf.extend_from_slice(&header_hi.to_ne_bytes());
            buf.extend_from_slice(payload);
            stream.write_all(&buf).map_err(|error| format!("Wayland virtual pointer write failed: {error}"))?;
            stream.flush().map_err(|error| format!("Wayland virtual pointer flush failed: {error}"))
        }

        fn read_until_sync(stream: &mut UnixStream, callback_id: u32, mut on_event: impl FnMut(u32, u16, &[u8])) -> Result<(), String> {
            let mut hdr = [0u8; 8];
            loop {
                stream.read_exact(&mut hdr).map_err(|error| format!("Wayland virtual pointer read failed: {error}"))?;
                let obj = u32::from_ne_bytes(hdr[0..4].try_into().unwrap());
                let word = u32::from_ne_bytes(hdr[4..8].try_into().unwrap());
                let opcode = (word & 0xffff) as u16;
                let size = (word >> 16) as usize;
                let body_len = size.saturating_sub(8);
                let mut body = vec![0u8; body_len];
                if body_len > 0 {
                    stream.read_exact(&mut body).map_err(|error| format!("Wayland virtual pointer body read failed: {error}"))?;
                }
                if obj == callback_id && opcode == 0 {
                    return Ok(());
                }
                on_event(obj, opcode, &body);
            }
        }

        fn time_ms(&self) -> u32 {
            self.start.elapsed().as_millis() as u32
        }

        fn sync(&mut self) -> Result<(), String> {
            let id = self.next_sync_id;
            self.next_sync_id += 1;
            Self::send_msg(&mut self.stream, 1, 0, &id.to_ne_bytes())?;
            Self::read_until_sync(&mut self.stream, id, |_, _, _| {})
        }

        fn frame(&mut self) -> Result<(), String> {
            Self::send_msg(&mut self.stream, self.pointer_id, 4, &[])
        }

        fn motion_absolute(&mut self, x: i32, y: i32, extent_w: u32, extent_h: u32) -> Result<(), String> {
            let t = self.time_ms();
            let x = x.clamp(0, extent_w.saturating_sub(1) as i32) as u32;
            let y = y.clamp(0, extent_h.saturating_sub(1) as i32) as u32;
            let mut p = Vec::with_capacity(20);
            p.extend_from_slice(&t.to_ne_bytes());
            p.extend_from_slice(&x.to_ne_bytes());
            p.extend_from_slice(&y.to_ne_bytes());
            p.extend_from_slice(&extent_w.max(1).to_ne_bytes());
            p.extend_from_slice(&extent_h.max(1).to_ne_bytes());
            Self::send_msg(&mut self.stream, self.pointer_id, 1, &p)?;
            self.frame()?;
            self.sync()
        }

        fn button(&mut self, button: MouseButton, pressed: bool) -> Result<(), String> {
            let t = self.time_ms();
            let code = match button {
                MouseButton::Left => Self::BTN_LEFT,
                MouseButton::Right => Self::BTN_RIGHT,
                MouseButton::Middle => Self::BTN_MIDDLE,
            };
            let state: u32 = if pressed { 1 } else { 0 };
            let mut p = Vec::with_capacity(12);
            p.extend_from_slice(&t.to_ne_bytes());
            p.extend_from_slice(&code.to_ne_bytes());
            p.extend_from_slice(&state.to_ne_bytes());
            Self::send_msg(&mut self.stream, self.pointer_id, 2, &p)?;
            self.frame()?;
            self.sync()
        }

        fn axis(&mut self, horizontal: bool, value_px: i32) -> Result<(), String> {
            let t = self.time_ms();
            let axis: u32 = if horizontal { 1 } else { 0 };
            // Wayland wl_fixed_t: 24.8 signed fixed-point.
            let fixed: i32 = value_px.saturating_mul(256);
            let mut p = Vec::with_capacity(12);
            p.extend_from_slice(&t.to_ne_bytes());
            p.extend_from_slice(&axis.to_ne_bytes());
            p.extend_from_slice(&fixed.to_ne_bytes());
            Self::send_msg(&mut self.stream, self.pointer_id, 3, &p)?;
            self.frame()?;
            self.sync()
        }
    }

    pub(super) struct HeadlessSway {
        tmp_root: PathBuf,
        session_dir: PathBuf,
        wayland_display: String,
        sway_sock: PathBuf,
        width: u32,
        height: u32,
        pointer: Option<VirtualPointer>,
        compositor: Option<Child>,
        app: Option<Child>,
    }

    impl HeadlessSway {
        fn sway_cmd(&self) -> Command {
            let mut cmd = Command::new("swaymsg");
            cmd.env("XDG_RUNTIME_DIR", &self.session_dir)
                .env("WAYLAND_DISPLAY", &self.wayland_display)
                .env("SWAYSOCK", &self.sway_sock)
                .stdin(Stdio::null())
                .stdout(Stdio::piped())
                .stderr(Stdio::piped());
            cmd
        }

        fn sway_ipc(&self, args: &[&str]) -> Result<Vec<u8>, String> {
            let output = self
                .sway_cmd()
                .args(args)
                .output()
                .map_err(|error| format!("swaymsg failed: {error}"))?;
            if !output.status.success() {
                let err = String::from_utf8_lossy(&output.stderr);
                return Err(format!("swaymsg {} failed: {}", args.join(" "), err.trim()));
            }
            Ok(output.stdout)
        }

        fn focused_window_rect(&self) -> (i32, i32, u32, u32, Option<String>) {
            let Ok(out) = self.sway_ipc(&["-t", "get_tree"]) else {
                return (0, 0, self.width, self.height, None);
            };
            let Ok(tree) = serde_json::from_slice::<Value>(&out) else {
                return (0, 0, self.width, self.height, None);
            };
            if let Some((x, y, w, h, title)) = find_sway_app_window(&tree) {
                if w >= 64 && h >= 64 {
                    return (x, y, w, h, title);
                }
            }
            (0, 0, self.width, self.height, None)
        }

        pub(super) fn capture(&mut self) -> Result<RawCapture, String> {
            let (x, y, w, h, title) = self.focused_window_rect();
            let mut cmd = Command::new("grim");
            cmd.env("XDG_RUNTIME_DIR", &self.session_dir)
                .env("WAYLAND_DISPLAY", &self.wayland_display)
                .stdin(Stdio::null())
                .stdout(Stdio::piped())
                .stderr(Stdio::piped());
            // Crop to the specific window rectangle when it doesn't fill the full virtual output.
            if x != 0 || y != 0 || w != self.width || h != self.height {
                cmd.args(["-g", &format!("{x},{y} {w}x{h}")]);
            }
            cmd.args(["-t", "jpeg", "-q", &JPEG_QUALITY.to_string(), "-"]);
            let output = cmd.output().map_err(|error| format!("grim screenshot failed: {error}"))?;
            if !output.status.success() {
                let err = String::from_utf8_lossy(&output.stderr);
                return Err(format!("grim failed: {}", err.trim()));
            }
            Ok(RawCapture { jpeg: output.stdout, width: w, height: h, title })
        }

        fn to_output_coords(&self, x: i32, y: i32) -> (i32, i32) {
            let (wx, wy, w, h, _) = self.focused_window_rect();
            let cx = x.clamp(0, w.saturating_sub(1) as i32);
            let cy = y.clamp(0, h.saturating_sub(1) as i32);
            (wx + cx, wy + cy)
        }

        pub(super) fn move_cursor(&mut self, x: i32, y: i32) -> Result<(), String> {
            let (ox, oy) = self.to_output_coords(x, y);
            let (w, h) = (self.width, self.height);
            if let Some(pointer) = self.pointer.as_mut() {
                return pointer.motion_absolute(ox, oy, w, h);
            }
            self.sway_ipc(&["seat", "seat0", "cursor", "set", &ox.to_string(), &oy.to_string()])?;
            Ok(())
        }

        pub(super) fn click(&mut self, x: i32, y: i32, button: MouseButton, clicks: u8) -> Result<(), String> {
            let (ox, oy) = self.to_output_coords(x, y);
            let (w, h) = (self.width, self.height);
            if let Some(pointer) = self.pointer.as_mut() {
                pointer.motion_absolute(ox, oy, w, h)?;
                std::thread::sleep(Duration::from_millis(20));
                for i in 0..clicks {
                    pointer.button(button, true)?;
                    std::thread::sleep(Duration::from_millis(30));
                    pointer.button(button, false)?;
                    if i + 1 < clicks {
                        std::thread::sleep(Duration::from_millis(60));
                    }
                }
                return Ok(());
            }
            let btn = match button {
                MouseButton::Left => "button1",
                MouseButton::Middle => "button2",
                MouseButton::Right => "button3",
            };
            self.sway_ipc(&["seat", "seat0", "cursor", "set", &ox.to_string(), &oy.to_string()])?;
            for i in 0..clicks {
                self.sway_ipc(&["seat", "seat0", "cursor", "press", btn])?;
                std::thread::sleep(Duration::from_millis(25));
                self.sway_ipc(&["seat", "seat0", "cursor", "release", btn])?;
                if i + 1 < clicks {
                    std::thread::sleep(Duration::from_millis(60));
                }
            }
            Ok(())
        }

        pub(super) fn drag(&mut self, x1: i32, y1: i32, x2: i32, y2: i32) -> Result<(), String> {
            let (ox1, oy1) = self.to_output_coords(x1, y1);
            let (ox2, oy2) = self.to_output_coords(x2, y2);
            let (w, h) = (self.width, self.height);
            if let Some(pointer) = self.pointer.as_mut() {
                pointer.motion_absolute(ox1, oy1, w, h)?;
                pointer.button(MouseButton::Left, true)?;
                let steps = 8;
                for step in 1..=steps {
                    let sx = ox1 + (ox2 - ox1) * step / steps;
                    let sy = oy1 + (oy2 - oy1) * step / steps;
                    std::thread::sleep(Duration::from_millis(16));
                    let _ = pointer.motion_absolute(sx, sy, w, h);
                }
                pointer.button(MouseButton::Left, false)?;
                return Ok(());
            }
            self.sway_ipc(&["seat", "seat0", "cursor", "set", &ox1.to_string(), &oy1.to_string()])?;
            self.sway_ipc(&["seat", "seat0", "cursor", "press", "button1"])?;
            let steps = 8;
            for step in 1..=steps {
                let sx = ox1 + (ox2 - ox1) * step / steps;
                let sy = oy1 + (oy2 - oy1) * step / steps;
                std::thread::sleep(Duration::from_millis(16));
                let _ = self.sway_ipc(&["seat", "seat0", "cursor", "set", &sx.to_string(), &sy.to_string()]);
            }
            self.sway_ipc(&["seat", "seat0", "cursor", "release", "button1"])?;
            Ok(())
        }

        pub(super) fn scroll(&mut self, x: i32, y: i32, delta_x: i32, delta_y: i32) -> Result<(), String> {
            let (ox, oy) = self.to_output_coords(x, y);
            let (w, h) = (self.width, self.height);
            if let Some(pointer) = self.pointer.as_mut() {
                pointer.motion_absolute(ox, oy, w, h)?;
                if delta_y != 0 {
                    pointer.axis(false, delta_y.clamp(-1200, 1200))?;
                }
                if delta_x != 0 {
                    pointer.axis(true, delta_x.clamp(-1200, 1200))?;
                }
                return Ok(());
            }
            self.sway_ipc(&["seat", "seat0", "cursor", "set", &ox.to_string(), &oy.to_string()])?;
            let v_steps = (delta_y.abs() / 100).max(if delta_y != 0 { 1 } else { 0 }).min(20);
            let v_btn = if delta_y < 0 { "button4" } else { "button5" };
            for _ in 0..v_steps {
                let _ = self.sway_ipc(&["seat", "seat0", "cursor", "press", v_btn]);
                let _ = self.sway_ipc(&["seat", "seat0", "cursor", "release", v_btn]);
            }
            let h_steps = (delta_x.abs() / 100).max(if delta_x != 0 { 1 } else { 0 }).min(20);
            let h_btn = if delta_x < 0 { "button6" } else { "button7" };
            for _ in 0..h_steps {
                let _ = self.sway_ipc(&["seat", "seat0", "cursor", "press", h_btn]);
                let _ = self.sway_ipc(&["seat", "seat0", "cursor", "release", h_btn]);
            }
            Ok(())
        }

        pub(super) fn type_text(&mut self, text: &str) -> Result<(), String> {
            if text.is_empty() {
                return Ok(());
            }
            let output = Command::new("wtype")
                .env("XDG_RUNTIME_DIR", &self.session_dir)
                .env("WAYLAND_DISPLAY", &self.wayland_display)
                .args(["--", text])
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::piped())
                .output()
                .map_err(|error| format!("wtype failed: {error}"))?;
            if !output.status.success() {
                let err = String::from_utf8_lossy(&output.stderr);
                return Err(format!("wtype failed: {}", err.trim()));
            }
            Ok(())
        }

        pub(super) fn press_key(&mut self, spec: &str) -> Result<(), String> {
            let (mods, key) = parse_key_chord(spec);
            if key.is_empty() {
                return Err("Key cannot be empty.".to_owned());
            }
            let mut args: Vec<String> = Vec::new();
            for m in &mods {
                args.push("-M".to_owned());
                args.push(m.clone());
            }
            if key.chars().count() == 1 && !mods.is_empty() {
                args.push("-P".to_owned());
                args.push(key.clone());
                args.push("-p".to_owned());
                args.push(key.clone());
            } else {
                args.push("-k".to_owned());
                args.push(key.clone());
            }
            for m in mods.iter().rev() {
                args.push("-m".to_owned());
                args.push(m.clone());
            }
            let output = Command::new("wtype")
                .env("XDG_RUNTIME_DIR", &self.session_dir)
                .env("WAYLAND_DISPLAY", &self.wayland_display)
                .args(&args)
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::piped())
                .output()
                .map_err(|error| format!("wtype key press failed: {error}"))?;
            if !output.status.success() {
                let err = String::from_utf8_lossy(&output.stderr);
                return Err(format!("wtype key `{spec}` failed: {}", err.trim()));
            }
            Ok(())
        }

        pub(super) fn cleanup(&mut self) {
            self.pointer = None;
            if let Some(mut app) = self.app.take() {
                let _ = app.kill();
                let _ = app.wait();
            }
            if let Some(mut comp) = self.compositor.take() {
                let _ = self.sway_ipc(&["exit"]);
                let deadline = Instant::now() + Duration::from_millis(800);
                while Instant::now() < deadline {
                    if matches!(comp.try_wait(), Ok(Some(_))) {
                        break;
                    }
                    std::thread::sleep(Duration::from_millis(50));
                }
                let _ = comp.kill();
                let _ = comp.wait();
            }
            crate::store::remove_own_folder(&self.tmp_root, &self.session_dir);
        }
    }

    pub(super) struct AttachedLinuxWindow {
        window_id: String,
        pub(super) is_x11: bool,
        x: i32,
        y: i32,
        width: u32,
        height: u32,
        title: String,
    }

    impl AttachedLinuxWindow {
        fn refresh_bounds(&mut self) {
            for w in list_desktop_windows() {
                if w.id == self.window_id {
                    self.x = w.x;
                    self.y = w.y;
                    self.width = w.width.max(1);
                    self.height = w.height.max(1);
                    self.title = w.title;
                    break;
                }
            }
        }

        pub(super) fn capture(&mut self) -> Result<RawCapture, String> {
            self.refresh_bounds();
            if self.is_x11 {
                // Capture only the target X11 window by id using ImageMagick `import` if available.
                let output = Command::new("import")
                    .args(["-window", &self.window_id, "-quality", &JPEG_QUALITY.to_string(), "jpg:-"])
                    .stdin(Stdio::null())
                    .stdout(Stdio::piped())
                    .stderr(Stdio::piped())
                    .output()
                    .map_err(|error| format!("X11 window capture failed (`import` not found): {error}"))?;
                if !output.status.success() {
                    return Err(format!("X11 capture failed: {}", String::from_utf8_lossy(&output.stderr).trim()));
                }
                return Ok(RawCapture { jpeg: output.stdout, width: self.width, height: self.height, title: Some(self.title.clone()) });
            }
            let geom = format!("{},{} {}x{}", self.x, self.y, self.width, self.height);
            let output = Command::new("grim")
                .args(["-g", &geom, "-t", "jpeg", "-q", &JPEG_QUALITY.to_string(), "-"])
                .stdin(Stdio::null())
                .stdout(Stdio::piped())
                .stderr(Stdio::piped())
                .output()
                .map_err(|error| format!("grim window capture failed: {error}"))?;
            if !output.status.success() {
                return Err(format!("grim failed: {}", String::from_utf8_lossy(&output.stderr).trim()));
            }
            Ok(RawCapture { jpeg: output.stdout, width: self.width, height: self.height, title: Some(self.title.clone()) })
        }

        pub(super) fn click(&mut self, x: i32, y: i32, button: MouseButton, clicks: u8) -> Result<(), String> {
            if !self.is_x11 {
                return Err("Background input to an existing Wayland desktop window is blocked by Wayland isolation. Use `computer_open_app` to launch the app in an isolated background window instead.".to_owned());
            }
            let btn = match button {
                MouseButton::Left => "1",
                MouseButton::Middle => "2",
                MouseButton::Right => "3",
            };
            let output = Command::new("xdotool")
                .args([
                    "mousemove", "--window", &self.window_id, &x.to_string(), &y.to_string(),
                    "click", "--window", &self.window_id, "--repeat", &clicks.to_string(), btn,
                ])
                .output()
                .map_err(|error| format!("xdotool click failed: {error}"))?;
            if !output.status.success() {
                return Err(format!("xdotool failed: {}", String::from_utf8_lossy(&output.stderr).trim()));
            }
            Ok(())
        }

        pub(super) fn move_cursor(&mut self, x: i32, y: i32) -> Result<(), String> {
            if !self.is_x11 {
                return Err("Background cursor move on an existing Wayland window requires `computer_open_app`.".to_owned());
            }
            let _ = Command::new("xdotool")
                .args(["mousemove", "--window", &self.window_id, &x.to_string(), &y.to_string()])
                .output();
            Ok(())
        }

        pub(super) fn drag(&mut self, x1: i32, y1: i32, x2: i32, y2: i32) -> Result<(), String> {
            if !self.is_x11 {
                return Err("Background drag on an existing Wayland window requires `computer_open_app`.".to_owned());
            }
            let _ = Command::new("xdotool")
                .args([
                    "mousemove", "--window", &self.window_id, &x1.to_string(), &y1.to_string(),
                    "mousedown", "--window", &self.window_id, "1",
                    "mousemove", "--window", &self.window_id, &x2.to_string(), &y2.to_string(),
                    "mouseup", "--window", &self.window_id, "1",
                ])
                .output();
            Ok(())
        }

        pub(super) fn scroll(&mut self, x: i32, y: i32, _delta_x: i32, delta_y: i32) -> Result<(), String> {
            if !self.is_x11 {
                return Err("Background scroll on an existing Wayland window requires `computer_open_app`.".to_owned());
            }
            let btn = if delta_y < 0 { "4" } else { "5" };
            let steps = (delta_y.abs() / 100).max(1).min(20);
            let _ = Command::new("xdotool")
                .args([
                    "mousemove", "--window", &self.window_id, &x.to_string(), &y.to_string(),
                    "click", "--window", &self.window_id, "--repeat", &steps.to_string(), btn,
                ])
                .output();
            Ok(())
        }

        pub(super) fn type_text(&mut self, text: &str) -> Result<(), String> {
            if !self.is_x11 {
                return Err("Background typing on an existing Wayland window requires `computer_open_app`.".to_owned());
            }
            let output = Command::new("xdotool")
                .args(["type", "--window", &self.window_id, "--clearmodifiers", "--", text])
                .output()
                .map_err(|error| format!("xdotool type failed: {error}"))?;
            if !output.status.success() {
                return Err(format!("xdotool failed: {}", String::from_utf8_lossy(&output.stderr).trim()));
            }
            Ok(())
        }

        pub(super) fn press_key(&mut self, key: &str) -> Result<(), String> {
            if !self.is_x11 {
                return Err("Background key press on an existing Wayland window requires `computer_open_app`.".to_owned());
            }
            let output = Command::new("xdotool")
                .args(["key", "--window", &self.window_id, key])
                .output()
                .map_err(|error| format!("xdotool key failed: {error}"))?;
            if !output.status.success() {
                return Err(format!("xdotool failed: {}", String::from_utf8_lossy(&output.stderr).trim()));
            }
            Ok(())
        }
    }

    pub(super) fn list_desktop_windows() -> Vec<WindowInfo> {
        // 1. Hyprland
        if std::env::var_os("HYPRLAND_INSTANCE_SIGNATURE").is_some() {
            if let Ok(output) = Command::new("hyprctl").args(["clients", "-j"]).output() {
                if output.status.success() {
                    if let Ok(clients) = serde_json::from_slice::<Vec<Value>>(&output.stdout) {
                        let mut out = Vec::new();
                        for client in clients {
                            let mapped = client["mapped"].as_bool().unwrap_or(true);
                            if !mapped {
                                continue;
                            }
                            let id = client["address"].as_str().unwrap_or_default().to_owned();
                            let app = client["class"].as_str().filter(|s| !s.is_empty()).unwrap_or("App").to_owned();
                            let title = client["title"].as_str().unwrap_or_default().to_owned();
                            let x = client["at"][0].as_i64().unwrap_or(0) as i32;
                            let y = client["at"][1].as_i64().unwrap_or(0) as i32;
                            let width = client["size"][0].as_u64().unwrap_or(0) as u32;
                            let height = client["size"][1].as_u64().unwrap_or(0) as u32;
                            if !id.is_empty() && width > 0 && height > 0 {
                                out.push(WindowInfo { id, app, title, x, y, width, height, background: false });
                            }
                        }
                        if !out.is_empty() {
                            return out;
                        }
                    }
                }
            }
        }
        // 2. Sway
        if std::env::var_os("SWAYSOCK").is_some() {
            if let Ok(output) = Command::new("swaymsg").args(["-t", "get_tree"]).output() {
                if output.status.success() {
                    if let Ok(tree) = serde_json::from_slice::<Value>(&output.stdout) {
                        let mut out = Vec::new();
                        collect_sway_windows(&tree, &mut out);
                        if !out.is_empty() {
                            return out;
                        }
                    }
                }
            }
        }
        // 3. X11 fallback via xdotool
        if std::env::var_os("DISPLAY").is_some() {
            if let Ok(output) = Command::new("xdotool").args(["search", "--onlyvisible", "--name", "."]).output() {
                if output.status.success() {
                    let mut out = Vec::new();
                    for line in String::from_utf8_lossy(&output.stdout).lines().take(50) {
                        let id = line.trim();
                        if id.is_empty() {
                            continue;
                        }
                        let title = Command::new("xdotool")
                            .args(["getwindowname", id])
                            .output()
                            .ok()
                            .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_owned())
                            .unwrap_or_default();
                        let app = Command::new("xdotool")
                            .args(["getwindowclassname", id])
                            .output()
                            .ok()
                            .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_owned())
                            .filter(|s| !s.is_empty())
                            .unwrap_or_else(|| "App".to_owned());
                        let (x, y, width, height) = xdotool_geometry(id).unwrap_or((0, 0, 800, 600));
                        out.push(WindowInfo { id: format!("x11:{id}"), app, title, x, y, width, height, background: true });
                    }
                    return out;
                }
            }
        }
        Vec::new()
    }

    fn xdotool_geometry(id: &str) -> Option<(i32, i32, u32, u32)> {
        let out = Command::new("xdotool").args(["getwindowgeometry", "--shell", id]).output().ok()?;
        let text = String::from_utf8_lossy(&out.stdout);
        let mut x = 0i32;
        let mut y = 0i32;
        let mut w = 0u32;
        let mut h = 0u32;
        for line in text.lines() {
            if let Some(v) = line.strip_prefix("X=") { x = v.parse().ok()?; }
            else if let Some(v) = line.strip_prefix("Y=") { y = v.parse().ok()?; }
            else if let Some(v) = line.strip_prefix("WIDTH=") { w = v.parse().ok()?; }
            else if let Some(v) = line.strip_prefix("HEIGHT=") { h = v.parse().ok()?; }
        }
        Some((x, y, w.max(1), h.max(1)))
    }

    fn collect_sway_windows(node: &Value, out: &mut Vec<WindowInfo>) {
        let is_leaf = node["nodes"].as_array().is_none_or(|a| a.is_empty())
            && node["floating_nodes"].as_array().is_none_or(|a| a.is_empty());
        let has_pid = node["pid"].as_i64().is_some_and(|p| p > 0);
        if is_leaf && has_pid {
            let id = node["id"].as_i64().map(|n| n.to_string()).unwrap_or_default();
            let app = node["app_id"]
                .as_str()
                .or_else(|| node["window_properties"]["class"].as_str())
                .unwrap_or("App")
                .to_owned();
            let title = node["name"].as_str().unwrap_or_default().to_owned();
            let rect = &node["rect"];
            let x = rect["x"].as_i64().unwrap_or(0) as i32;
            let y = rect["y"].as_i64().unwrap_or(0) as i32;
            let width = rect["width"].as_u64().unwrap_or(0) as u32;
            let height = rect["height"].as_u64().unwrap_or(0) as u32;
            if !id.is_empty() && width > 0 && height > 0 {
                out.push(WindowInfo { id, app, title, x, y, width, height, background: false });
            }
        }
        if let Some(nodes) = node["nodes"].as_array() {
            for child in nodes {
                collect_sway_windows(child, out);
            }
        }
        if let Some(nodes) = node["floating_nodes"].as_array() {
            for child in nodes {
                collect_sway_windows(child, out);
            }
        }
    }

    fn find_sway_app_window(node: &Value) -> Option<(i32, i32, u32, u32, Option<String>)> {
        let mut windows = Vec::new();
        collect_sway_windows(node, &mut windows);
        let chosen = windows.into_iter().next()?;
        let title = (!chosen.title.is_empty()).then_some(chosen.title);
        Some((chosen.x, chosen.y, chosen.width, chosen.height, title))
    }

    pub(super) fn attach_desktop_window(info: &WindowInfo) -> Result<Backend, String> {
        let (is_x11, window_id) = match info.id.strip_prefix("x11:") {
            Some(raw) => (true, raw.to_owned()),
            None => (false, info.id.clone()),
        };
        Ok(Backend::LinuxAttached(AttachedLinuxWindow {
            window_id,
            is_x11,
            x: info.x,
            y: info.y,
            width: info.width.max(1),
            height: info.height.max(1),
            title: info.title.clone(),
        }))
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) fn launch_background(
        _id: &str,
        tmp_root: &Path,
        session_dir: &Path,
        command: &str,
        args: &[String],
        _app_name: &str,
        cwd: Option<&Path>,
        extra_env: &HashMap<String, String>,
        width: u32,
        height: u32,
    ) -> Result<Backend, String> {
        std::fs::create_dir_all(session_dir).map_err(|error| format!("Could not create computer-use directory: {error}"))?;
        only_mine(session_dir);

        let config_path = session_dir.join("sway.cfg");
        let config = format!(
            "output HEADLESS-1 resolution {width}x{height} position 0,0\ndefault_border none\ngaps inner 0\nxwayland enable\n"
        );
        std::fs::write(&config_path, config).map_err(|error| format!("Could not write headless compositor config: {error}"))?;

        let mut comp_cmd = Command::new("sway");
        comp_cmd
            .args(["-c", &config_path.display().to_string()])
            .env("XDG_RUNTIME_DIR", session_dir)
            .env("WLR_BACKENDS", "headless")
            .env("WLR_LIBINPUT_NO_DEVICES", "1")
            .env("WLR_RENDERER", "pixman")
            .env_remove("WAYLAND_DISPLAY")
            .env_remove("DISPLAY")
            .env_remove("SWAYSOCK")
            .env_remove("I3SOCK")
            .env_remove("HYPRLAND_INSTANCE_SIGNATURE")
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null());
        let mut compositor = comp_cmd.spawn().map_err(|error| {
            crate::store::remove_own_folder(tmp_root, session_dir);
            format!("Could not start background headless compositor (`sway` is needed on Linux): {error}")
        })?;

        let deadline = Instant::now() + COMPOSITOR_READY_TIMEOUT;
        let mut wayland_display: Option<String> = None;
        let mut sway_sock: Option<PathBuf> = None;
        while Instant::now() < deadline {
            if let Ok(Some(status)) = compositor.try_wait() {
                crate::store::remove_own_folder(tmp_root, session_dir);
                return Err(format!("Headless sway exited early with status {status}."));
            }
            if let Ok(entries) = std::fs::read_dir(session_dir) {
                for entry in entries.flatten() {
                    let name = entry.file_name();
                    let name = name.to_string_lossy();
                    if wayland_display.is_none() && name.starts_with("wayland-") && !name.ends_with(".lock") {
                        wayland_display = Some(name.into_owned());
                    } else if sway_sock.is_none() && name.starts_with("sway-ipc.") && name.ends_with(".sock") {
                        sway_sock = Some(entry.path());
                    }
                }
            }
            if wayland_display.is_some() && sway_sock.is_some() {
                break;
            }
            std::thread::sleep(Duration::from_millis(80));
        }

        let (Some(wayland_display), Some(sway_sock)) = (wayland_display, sway_sock) else {
            let _ = compositor.kill();
            let _ = compositor.wait();
            crate::store::remove_own_folder(tmp_root, session_dir);
            return Err("Timed out waiting for background headless compositor to start.".to_owned());
        };

        // Register a virtual pointer on seat0 BEFORE launching the app so GTK/WebKit/Qt/XWayland
        // see `WL_SEAT_CAPABILITY_POINTER` immediately on startup.
        let pointer = VirtualPointer::connect(&session_dir.join(&wayland_display)).ok();

        let mut app_cmd = Command::new(command);
        app_cmd
            .args(args)
            .env("XDG_RUNTIME_DIR", session_dir)
            .env("WAYLAND_DISPLAY", &wayland_display)
            .env("SWAYSOCK", &sway_sock)
            .env("GDK_BACKEND", "wayland")
            .env("QT_QPA_PLATFORM", "wayland")
            .env("MOZ_ENABLE_WAYLAND", "1")
            .env("WEBKIT_DISABLE_DMABUF_RENDERER", "1")
            .env("XDG_CURRENT_DESKTOP", "sway")
            .env("XDG_SESSION_TYPE", "wayland")
            .env_remove("HYPRLAND_INSTANCE_SIGNATURE")
            .env_remove("DISPLAY")
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null());
        if let Some(dir) = cwd {
            app_cmd.current_dir(dir);
        }
        for (k, v) in extra_env {
            app_cmd.env(k, v);
        }
        let app = app_cmd.spawn().map_err(|error| {
            let _ = compositor.kill();
            let _ = compositor.wait();
            crate::store::remove_own_folder(tmp_root, session_dir);
            format!("Could not launch `{command}` in background window: {error}")
        })?;

        let session = HeadlessSway {
            tmp_root: tmp_root.to_owned(),
            session_dir: session_dir.to_owned(),
            wayland_display,
            sway_sock,
            width,
            height,
            pointer,
            compositor: Some(compositor),
            app: Some(app),
        };

        // Wait briefly for the app's window to appear and paint its first frame.
        let appear_deadline = Instant::now() + WINDOW_APPEAR_TIMEOUT;
        while Instant::now() < appear_deadline {
            if let Ok(out) = session.sway_ipc(&["-t", "get_tree"]) {
                if let Ok(tree) = serde_json::from_slice::<Value>(&out) {
                    if find_sway_app_window(&tree).is_some() {
                        std::thread::sleep(Duration::from_millis(350));
                        break;
                    }
                }
            }
            std::thread::sleep(Duration::from_millis(120));
        }

        Ok(Backend::LinuxHeadlessSway(session))
    }
}

#[cfg(target_os = "macos")]
mod platform {
    use super::*;

    pub(super) struct MacWindow {
        window_id: u32,
        pid: i32,
        app: String,
        title: String,
        x: i32,
        y: i32,
        width: u32,
        height: u32,
        launched: Option<Child>,
        tmp_root: Option<PathBuf>,
        session_dir: Option<PathBuf>,
    }

    impl MacWindow {
        fn refresh(&mut self) {
            for w in list_desktop_windows() {
                if w.id == self.window_id.to_string() {
                    self.x = w.x;
                    self.y = w.y;
                    self.width = w.width.max(1);
                    self.height = w.height.max(1);
                    self.title = w.title;
                    break;
                }
            }
        }

        pub(super) fn capture(&mut self) -> Result<RawCapture, String> {
            self.refresh();
            let tmp = std::env::temp_dir().join(format!("umbratic-cua-{}-{}.jpg", self.window_id, next_id()));
            let output = Command::new("screencapture")
                .args(["-l", &self.window_id.to_string(), "-x", "-o", "-t", "jpg", &tmp.display().to_string()])
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::piped())
                .output()
                .map_err(|error| format!("screencapture failed: {error}"))?;
            let bytes = std::fs::read(&tmp);
            let _ = std::fs::remove_file(&tmp);
            if !output.status.success() {
                return Err(format!("screencapture failed (check Screen Recording permission): {}", String::from_utf8_lossy(&output.stderr).trim()));
            }
            let jpeg = bytes.map_err(|error| format!("Could not read window capture: {error}"))?;
            Ok(RawCapture { jpeg, width: self.width, height: self.height, title: Some(self.title.clone()) })
        }

        pub(super) fn click(&mut self, x: i32, y: i32, button: MouseButton, clicks: u8) -> Result<(), String> {
            self.refresh();
            let sx = self.x + x;
            let sy = self.y + y;
            let (down, up, btn) = match button {
                MouseButton::Left => (1, 2, 0),
                MouseButton::Right => (3, 4, 1),
                MouseButton::Middle => (25, 26, 2),
            };
            let script = format!(
                "ObjC.import('ApplicationServices');\
                 var pt = $.CGPointMake({sx}, {sy});\
                 for (var i = 1; i <= {clicks}; i++) {{\
                   var d = $.CGEventCreateMouseEvent(null, {down}, pt, {btn});\
                   $.CGEventSetIntegerValueField(d, 1, i);\
                   $.CGEventPostToPid({pid}, d);\
                   var u = $.CGEventCreateMouseEvent(null, {up}, pt, {btn});\
                   $.CGEventSetIntegerValueField(u, 1, i);\
                   $.CGEventPostToPid({pid}, u);\
                 }}",
                pid = self.pid
            );
            run_jxa(&script).map(|_| ())
        }

        pub(super) fn move_cursor(&mut self, x: i32, y: i32) -> Result<(), String> {
            self.refresh();
            let sx = self.x + x;
            let sy = self.y + y;
            let script = format!(
                "ObjC.import('ApplicationServices');\
                 var m = $.CGEventCreateMouseEvent(null, 5, $.CGPointMake({sx}, {sy}), 0);\
                 $.CGEventPostToPid({}, m);",
                self.pid
            );
            run_jxa(&script).map(|_| ())
        }

        pub(super) fn drag(&mut self, x1: i32, y1: i32, x2: i32, y2: i32) -> Result<(), String> {
            self.refresh();
            let (sx1, sy1, sx2, sy2) = (self.x + x1, self.y + y1, self.x + x2, self.y + y2);
            let script = format!(
                "ObjC.import('ApplicationServices');\
                 var d = $.CGEventCreateMouseEvent(null, 1, $.CGPointMake({sx1}, {sy1}), 0);\
                 $.CGEventPostToPid({pid}, d);\
                 var m = $.CGEventCreateMouseEvent(null, 6, $.CGPointMake({sx2}, {sy2}), 0);\
                 $.CGEventPostToPid({pid}, m);\
                 var u = $.CGEventCreateMouseEvent(null, 2, $.CGPointMake({sx2}, {sy2}), 0);\
                 $.CGEventPostToPid({pid}, u);",
                pid = self.pid
            );
            run_jxa(&script).map(|_| ())
        }

        pub(super) fn scroll(&mut self, _x: i32, _y: i32, delta_x: i32, delta_y: i32) -> Result<(), String> {
            let script = format!(
                "ObjC.import('ApplicationServices');\
                 var e = $.CGEventCreateScrollWheelEvent(null, 0, 2, {}, {});\
                 $.CGEventPostToPid({}, e);",
                -delta_y, -delta_x, self.pid
            );
            run_jxa(&script).map(|_| ())
        }

        pub(super) fn type_text(&mut self, text: &str) -> Result<(), String> {
            let escaped = serde_json::to_string(text).unwrap_or_else(|_| "\"\"".to_owned());
            let script = format!(
                "ObjC.import('ApplicationServices');\
                 var s = {escaped};\
                 for (var i = 0; i < s.length; i++) {{\
                   var ch = s.charCodeAt(i);\
                   var d = $.CGEventCreateKeyboardEvent(null, 0, true);\
                   $.CGEventKeyboardSetUnicodeString(d, 1, Ref().ref(ch));\
                   $.CGEventPostToPid({pid}, d);\
                   var u = $.CGEventCreateKeyboardEvent(null, 0, false);\
                   $.CGEventKeyboardSetUnicodeString(u, 1, Ref().ref(ch));\
                   $.CGEventPostToPid({pid}, u);\
                 }}",
                pid = self.pid
            );
            run_jxa(&script).map(|_| ())
        }

        pub(super) fn press_key(&mut self, spec: &str) -> Result<(), String> {
            let (mods, key) = parse_key_chord(spec);
            let keycode = match key.as_str() {
                "Return" => 36,
                "Tab" => 48,
                "space" => 49,
                "BackSpace" => 51,
                "Escape" => 53,
                "Left" => 123,
                "Right" => 124,
                "Down" => 125,
                "Up" => 126,
                _ => 36,
            };
            let mut flags: u64 = 0;
            for m in mods {
                match m.as_str() {
                    "shift" => flags |= 0x20000,
                    "ctrl" => flags |= 0x40000,
                    "alt" => flags |= 0x80000,
                    "logo" => flags |= 0x100000,
                    _ => {}
                }
            }
            let script = format!(
                "ObjC.import('ApplicationServices');\
                 var d = $.CGEventCreateKeyboardEvent(null, {keycode}, true);\
                 $.CGEventSetFlags(d, {flags});\
                 $.CGEventPostToPid({pid}, d);\
                 var u = $.CGEventCreateKeyboardEvent(null, {keycode}, false);\
                 $.CGEventSetFlags(u, {flags});\
                 $.CGEventPostToPid({pid}, u);",
                pid = self.pid
            );
            run_jxa(&script).map(|_| ())
        }

        pub(super) fn cleanup(&mut self) {
            if let Some(mut child) = self.launched.take() {
                let _ = child.kill();
                let _ = child.wait();
            }
            if let (Some(root), Some(dir)) = (self.tmp_root.take(), self.session_dir.take()) {
                crate::store::remove_own_folder(&root, &dir);
            }
            let _ = &self.app;
        }
    }

    fn run_jxa(script: &str) -> Result<String, String> {
        let output = Command::new("osascript")
            .args(["-l", "JavaScript", "-e", script])
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .output()
            .map_err(|error| format!("osascript failed: {error}"))?;
        if !output.status.success() {
            return Err(format!("macOS computer-use action failed: {}", String::from_utf8_lossy(&output.stderr).trim()));
        }
        Ok(String::from_utf8_lossy(&output.stdout).trim().to_owned())
    }

    pub(super) fn list_desktop_windows() -> Vec<WindowInfo> {
        let script = r#"
ObjC.import('CoreGraphics');
var list = ObjC.deepUnwrap($.CGWindowListCopyWindowInfo($.kCGWindowListOptionOnScreenOnly | $.kCGWindowListExcludeDesktopElements, $.kCGNullWindowID)) || [];
var out = [];
for (var i = 0; i < list.length; i++) {
  var w = list[i];
  if ((w.kCGWindowLayer || 0) !== 0) continue;
  var b = w.kCGWindowBounds || {};
  if ((b.Width || 0) < 40 || (b.Height || 0) < 40) continue;
  out.push({
    id: String(w.kCGWindowNumber),
    pid: Number(w.kCGWindowOwnerPID || 0),
    app: String(w.kCGWindowOwnerName || 'App'),
    title: String(w.kCGWindowName || ''),
    x: Math.round(b.X || 0),
    y: Math.round(b.Y || 0),
    width: Math.round(b.Width || 0),
    height: Math.round(b.Height || 0)
  });
}
JSON.stringify(out);
"#;
        let Ok(raw) = run_jxa(script) else { return Vec::new() };
        let Ok(items) = serde_json::from_str::<Vec<Value>>(&raw) else { return Vec::new() };
        items
            .into_iter()
            .map(|w| WindowInfo {
                id: w["id"].as_str().unwrap_or_default().to_owned(),
                app: w["app"].as_str().unwrap_or("App").to_owned(),
                title: w["title"].as_str().unwrap_or_default().to_owned(),
                x: w["x"].as_i64().unwrap_or(0) as i32,
                y: w["y"].as_i64().unwrap_or(0) as i32,
                width: w["width"].as_u64().unwrap_or(0) as u32,
                height: w["height"].as_u64().unwrap_or(0) as u32,
                background: true,
            })
            .collect()
    }

    fn pid_for_window(window_id: u32) -> i32 {
        let script = format!(
            "ObjC.import('CoreGraphics');\
             var list = ObjC.deepUnwrap($.CGWindowListCopyWindowInfo($.kCGWindowListOptionIncludingWindow, {window_id})) || [];\
             list.length ? String(list[0].kCGWindowOwnerPID || 0) : '0';"
        );
        run_jxa(&script).ok().and_then(|s| s.parse().ok()).unwrap_or(0)
    }

    pub(super) fn attach_desktop_window(info: &WindowInfo) -> Result<Backend, String> {
        let window_id: u32 = info.id.parse().map_err(|_| format!("Invalid macOS window id `{}`.", info.id))?;
        let pid = pid_for_window(window_id);
        Ok(Backend::MacWindow(MacWindow {
            window_id,
            pid,
            app: info.app.clone(),
            title: info.title.clone(),
            x: info.x,
            y: info.y,
            width: info.width.max(1),
            height: info.height.max(1),
            launched: None,
            tmp_root: None,
            session_dir: None,
        }))
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) fn launch_background(
        _id: &str,
        tmp_root: &Path,
        session_dir: &Path,
        command: &str,
        args: &[String],
        app_name: &str,
        cwd: Option<&Path>,
        extra_env: &HashMap<String, String>,
        _width: u32,
        _height: u32,
    ) -> Result<Backend, String> {
        let launched = if Path::new(command).exists() && !command.ends_with(".app") {
            let mut cmd = Command::new(command);
            cmd.args(args).stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null());
            if let Some(dir) = cwd {
                cmd.current_dir(dir);
            }
            for (k, v) in extra_env {
                cmd.env(k, v);
            }
            Some(cmd.spawn().map_err(|error| format!("Could not launch `{command}`: {error}"))?)
        } else {
            let mut cmd = Command::new("open");
            cmd.args(["-g", "-a", command]);
            if !args.is_empty() {
                cmd.arg("--args").args(args);
            }
            let status = cmd.status().map_err(|error| format!("Could not open `{command}` in background: {error}"))?;
            if !status.success() {
                return Err(format!("`open -g -a {command}` exited with {status}."));
            }
            None
        };
        let deadline = Instant::now() + WINDOW_APPEAR_TIMEOUT;
        while Instant::now() < deadline {
            let windows = list_desktop_windows();
            if let Some(found) = match_window(&windows, None, Some(app_name), None) {
                let mut b = attach_desktop_window(&found)?;
                if let Backend::MacWindow(ref mut m) = b {
                    m.launched = launched;
                    m.tmp_root = Some(tmp_root.to_owned());
                    m.session_dir = Some(session_dir.to_owned());
                }
                return Ok(b);
            }
            std::thread::sleep(Duration::from_millis(150));
        }
        Err(format!("Launched `{command}`, but no window appeared within {}s.", WINDOW_APPEAR_TIMEOUT.as_secs()))
    }
}

#[cfg(target_os = "windows")]
mod platform {
    use super::*;

    pub(super) struct WinWindow {
        hwnd: isize,
        app: String,
        title: String,
        width: u32,
        height: u32,
        launched: Option<Child>,
    }

    fn run_ps(script: &str) -> Result<String, String> {
        let output = Command::new("powershell.exe")
            .args(["-NoProfile", "-NonInteractive", "-Command", script])
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .output()
            .map_err(|error| format!("PowerShell failed: {error}"))?;
        if !output.status.success() {
            return Err(format!("Windows computer-use failed: {}", String::from_utf8_lossy(&output.stderr).trim()));
        }
        Ok(String::from_utf8_lossy(&output.stdout).trim().to_owned())
    }

    impl WinWindow {
        pub(super) fn capture(&mut self) -> Result<RawCapture, String> {
            let script = format!(
                r#"
Add-Type -AssemblyName System.Drawing
Add-Type @"
using System;
using System.Runtime.InteropServices;
public struct RECT {{ public int Left, Top, Right, Bottom; }}
public static class WinCap {{
  [DllImport("user32.dll")] public static extern bool GetWindowRect(IntPtr h, out RECT r);
  [DllImport("user32.dll")] public static extern bool PrintWindow(IntPtr h, IntPtr hdc, uint flags);
}}
"@
$h = [IntPtr]{hwnd}
$r = New-Object RECT
[WinCap]::GetWindowRect($h, [ref]$r) | Out-Null
$w = [Math]::Max(1, $r.Right - $r.Left); $ht = [Math]::Max(1, $r.Bottom - $r.Top)
$bmp = New-Object System.Drawing.Bitmap($w, $ht)
$g = [System.Drawing.Graphics]::FromImage($bmp)
$hdc = $g.GetHdc()
[WinCap]::PrintWindow($h, $hdc, 2) | Out-Null
$g.ReleaseHdc($hdc); $g.Dispose()
$ms = New-Object System.IO.MemoryStream
$bmp.Save($ms, [System.Drawing.Imaging.ImageFormat]::Jpeg)
$bmp.Dispose()
Write-Output "$w|$ht|$([Convert]::ToBase64String($ms.ToArray()))"
"#,
                hwnd = self.hwnd
            );
            let out = run_ps(&script)?;
            let mut parts = out.splitn(3, '|');
            let width: u32 = parts.next().and_then(|s| s.parse().ok()).unwrap_or(self.width).max(1);
            let height: u32 = parts.next().and_then(|s| s.parse().ok()).unwrap_or(self.height).max(1);
            let b64 = parts.next().unwrap_or_default();
            let jpeg = BASE64.decode(b64.trim()).map_err(|error| format!("Invalid JPEG from PrintWindow: {error}"))?;
            self.width = width;
            self.height = height;
            Ok(RawCapture { jpeg, width, height, title: Some(self.title.clone()) })
        }

        pub(super) fn click(&mut self, x: i32, y: i32, button: MouseButton, clicks: u8) -> Result<(), String> {
            let (down, up, wparam) = match button {
                MouseButton::Left => (0x0201u32, 0x0202u32, 0x0001u32),
                MouseButton::Right => (0x0204u32, 0x0205u32, 0x0002u32),
                MouseButton::Middle => (0x0207u32, 0x0208u32, 0x0010u32),
            };
            let lparam = ((y & 0xffff) << 16) | (x & 0xffff);
            let script = format!(
                r#"
Add-Type @"
using System;
using System.Runtime.InteropServices;
public static class WinMsg {{
  [DllImport("user32.dll")] public static extern bool PostMessageW(IntPtr h, uint m, IntPtr w, IntPtr l);
}}
"@
$h = [IntPtr]{hwnd}
for ($i = 0; $i -lt {clicks}; $i++) {{
  [WinMsg]::PostMessageW($h, {down}, [IntPtr]{wparam}, [IntPtr]{lparam}) | Out-Null
  [WinMsg]::PostMessageW($h, {up}, [IntPtr]0, [IntPtr]{lparam}) | Out-Null
}}
"#,
                hwnd = self.hwnd
            );
            run_ps(&script).map(|_| ())
        }

        pub(super) fn move_cursor(&mut self, x: i32, y: i32) -> Result<(), String> {
            let lparam = ((y & 0xffff) << 16) | (x & 0xffff);
            let script = format!(
                r#"Add-Type 'using System; using System.Runtime.InteropServices; public static class WM {{ [DllImport("user32.dll")] public static extern bool PostMessageW(IntPtr h, uint m, IntPtr w, IntPtr l); }}'; [WM]::PostMessageW([IntPtr]{}, 0x0200, [IntPtr]0, [IntPtr]{lparam}) | Out-Null"#,
                self.hwnd
            );
            run_ps(&script).map(|_| ())
        }

        pub(super) fn drag(&mut self, x1: i32, y1: i32, x2: i32, y2: i32) -> Result<(), String> {
            let lp1 = ((y1 & 0xffff) << 16) | (x1 & 0xffff);
            let lp2 = ((y2 & 0xffff) << 16) | (x2 & 0xffff);
            let script = format!(
                r#"Add-Type 'using System; using System.Runtime.InteropServices; public static class WM {{ [DllImport("user32.dll")] public static extern bool PostMessageW(IntPtr h, uint m, IntPtr w, IntPtr l); }}'; $h=[IntPtr]{}; [WM]::PostMessageW($h,0x0201,[IntPtr]1,[IntPtr]{lp1}); [WM]::PostMessageW($h,0x0200,[IntPtr]1,[IntPtr]{lp2}); [WM]::PostMessageW($h,0x0202,[IntPtr]0,[IntPtr]{lp2}) | Out-Null"#,
                self.hwnd
            );
            run_ps(&script).map(|_| ())
        }

        pub(super) fn scroll(&mut self, x: i32, y: i32, _delta_x: i32, delta_y: i32) -> Result<(), String> {
            let lparam = ((y & 0xffff) << 16) | (x & 0xffff);
            let wheel = (-delta_y) << 16;
            let script = format!(
                r#"Add-Type 'using System; using System.Runtime.InteropServices; public static class WM {{ [DllImport("user32.dll")] public static extern bool PostMessageW(IntPtr h, uint m, IntPtr w, IntPtr l); }}'; [WM]::PostMessageW([IntPtr]{}, 0x020A, [IntPtr]{wheel}, [IntPtr]{lparam}) | Out-Null"#,
                self.hwnd
            );
            run_ps(&script).map(|_| ())
        }

        pub(super) fn type_text(&mut self, text: &str) -> Result<(), String> {
            let codes: Vec<String> = text.encode_utf16().map(|c| c.to_string()).collect();
            let script = format!(
                r#"Add-Type 'using System; using System.Runtime.InteropServices; public static class WM {{ [DllImport("user32.dll")] public static extern bool PostMessageW(IntPtr h, uint m, IntPtr w, IntPtr l); }}'; $h=[IntPtr]{}; foreach ($c in @({})) {{ [WM]::PostMessageW($h, 0x0102, [IntPtr]$c, [IntPtr]0) | Out-Null }}"#,
                self.hwnd,
                codes.join(",")
            );
            run_ps(&script).map(|_| ())
        }

        pub(super) fn press_key(&mut self, spec: &str) -> Result<(), String> {
            let (_mods, key) = parse_key_chord(spec);
            let vk: u32 = match key.as_str() {
                "Return" => 0x0D,
                "Tab" => 0x09,
                "Escape" => 0x1B,
                "space" => 0x20,
                "BackSpace" => 0x08,
                "Delete" => 0x2E,
                "Left" => 0x25,
                "Up" => 0x26,
                "Right" => 0x27,
                "Down" => 0x28,
                other => other.chars().next().map(|c| c.to_ascii_uppercase() as u32).unwrap_or(0x0D),
            };
            let script = format!(
                r#"Add-Type 'using System; using System.Runtime.InteropServices; public static class WM {{ [DllImport("user32.dll")] public static extern bool PostMessageW(IntPtr h, uint m, IntPtr w, IntPtr l); }}'; $h=[IntPtr]{}; [WM]::PostMessageW($h,0x0100,[IntPtr]{vk},[IntPtr]0); [WM]::PostMessageW($h,0x0101,[IntPtr]{vk},[IntPtr]0) | Out-Null"#,
                self.hwnd
            );
            run_ps(&script).map(|_| ())
        }

        pub(super) fn cleanup(&mut self) {
            if let Some(mut child) = self.launched.take() {
                let _ = child.kill();
                let _ = child.wait();
            }
            let _ = &self.app;
        }
    }

    pub(super) fn list_desktop_windows() -> Vec<WindowInfo> {
        let script = r#"
Get-Process | Where-Object { $_.MainWindowHandle -ne 0 -and $_.MainWindowTitle } | ForEach-Object {
  [PSCustomObject]@{ id = "$($_.MainWindowHandle)"; app = $_.ProcessName; title = $_.MainWindowTitle; x = 0; y = 0; width = 1280; height = 820; background = $true }
} | ConvertTo-Json -Compress
"#;
        let Ok(raw) = run_ps(script) else { return Vec::new() };
        if raw.is_empty() {
            return Vec::new();
        }
        if let Ok(list) = serde_json::from_str::<Vec<WindowInfo>>(&raw) {
            return list;
        }
        serde_json::from_str::<WindowInfo>(&raw).into_iter().collect()
    }

    pub(super) fn attach_desktop_window(info: &WindowInfo) -> Result<Backend, String> {
        let hwnd: isize = info.id.parse().map_err(|_| format!("Invalid HWND `{}`.", info.id))?;
        Ok(Backend::WinWindow(WinWindow {
            hwnd,
            app: info.app.clone(),
            title: info.title.clone(),
            width: info.width.max(1),
            height: info.height.max(1),
            launched: None,
        }))
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) fn launch_background(
        _id: &str,
        _tmp_root: &Path,
        _session_dir: &Path,
        command: &str,
        args: &[String],
        app_name: &str,
        cwd: Option<&Path>,
        extra_env: &HashMap<String, String>,
        _width: u32,
        _height: u32,
    ) -> Result<Backend, String> {
        let mut cmd = Command::new(command);
        cmd.args(args).stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null());
        if let Some(dir) = cwd {
            cmd.current_dir(dir);
        }
        for (k, v) in extra_env {
            cmd.env(k, v);
        }
        let launched = cmd.spawn().map_err(|error| format!("Could not launch `{command}`: {error}"))?;
        let deadline = Instant::now() + WINDOW_APPEAR_TIMEOUT;
        while Instant::now() < deadline {
            let windows = list_desktop_windows();
            if let Some(found) = match_window(&windows, None, Some(app_name), None) {
                let mut b = attach_desktop_window(&found)?;
                if let Backend::WinWindow(ref mut w) = b {
                    w.launched = Some(launched);
                }
                return Ok(b);
            }
            std::thread::sleep(Duration::from_millis(150));
        }
        Err(format!("Launched `{command}`, but no window appeared within {}s.", WINDOW_APPEAR_TIMEOUT.as_secs()))
    }
}

#[cfg(not(any(target_os = "linux", target_os = "macos", target_os = "windows")))]
mod platform {
    use super::*;

    pub(super) fn list_desktop_windows() -> Vec<WindowInfo> {
        Vec::new()
    }

    pub(super) fn attach_desktop_window(_info: &WindowInfo) -> Result<Backend, String> {
        Err("Computer use is not supported on this OS.".to_owned())
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) fn launch_background(
        _id: &str,
        _tmp_root: &Path,
        _session_dir: &Path,
        _command: &str,
        _args: &[String],
        _app_name: &str,
        _cwd: Option<&Path>,
        _extra_env: &HashMap<String, String>,
        _width: u32,
        _height: u32,
    ) -> Result<Backend, String> {
        Err("Computer use is not supported on this OS.".to_owned())
    }
}

/// Returns whether a tool step appears to belong to the `umbratic_computer` MCP server.
pub fn is_computer_step(body: &str, detail: Option<&str>) -> bool {
    let mentions = |text: &str| {
        let lower = text.to_ascii_lowercase();
        lower.contains("umbratic_computer") || lower.contains("computer_open_app") || lower.contains("computer_screenshot")
    };
    mentions(body) || detail.is_some_and(mentions)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn infers_readable_app_name_from_command() {
        assert_eq!(infer_app_name("/usr/bin/umbratic"), "Umbratic");
        assert_eq!(infer_app_name("firefox"), "Firefox");
        assert_eq!(infer_app_name("Calculator.app"), "Calculator");
        assert_eq!(infer_app_name("notepad.exe"), "Notepad");
        assert_eq!(infer_app_name(""), "App");
    }

    #[test]
    fn matches_windows_by_id_app_and_title() {
        let windows = vec![
            WindowInfo { id: "0x1".into(), app: "Umbratic".into(), title: "Umbratic — Dev".into(), x: 0, y: 0, width: 1280, height: 820, background: true },
            WindowInfo { id: "0x2".into(), app: "Firefox".into(), title: "Docs".into(), x: 10, y: 20, width: 1000, height: 700, background: false },
        ];
        assert_eq!(match_window(&windows, Some("0x2"), None, None).unwrap().app, "Firefox");
        assert_eq!(match_window(&windows, None, Some("umbratic"), None).unwrap().id, "0x1");
        assert_eq!(match_window(&windows, None, None, Some("docs")).unwrap().id, "0x2");
        assert_eq!(match_window(&windows, None, Some("umbratic"), Some("docs")), None);
        assert_eq!(match_window(&windows, None, None, None), None);
    }

    #[test]
    fn parses_key_chords_cleanly() {
        assert_eq!(parse_key_chord("Return"), (vec![], "Return".to_owned()));
        assert_eq!(parse_key_chord("enter"), (vec![], "Return".to_owned()));
        assert_eq!(parse_key_chord("ctrl+k"), (vec!["ctrl".to_owned()], "k".to_owned()));
        assert_eq!(parse_key_chord("cmd+shift+Tab"), (vec!["logo".to_owned(), "shift".to_owned()], "Tab".to_owned()));
        assert_eq!(parse_key_chord("alt+ArrowLeft"), (vec!["alt".to_owned()], "Left".to_owned()));
    }

    #[test]
    fn watch_guard_tracks_refcounts_cleanly() {
        let computers = Computers::default();
        let mut g1 = computers.register_watcher();
        let mut g2 = computers.register_watcher();
        assert_eq!(computers.inner.watcher_count("s1"), 0);
        g1.set(Some("s1".to_owned()));
        g2.set(Some("s1".to_owned()));
        assert_eq!(computers.inner.watcher_count("s1"), 2);
        drop(g1);
        assert_eq!(computers.inner.watcher_count("s1"), 1);
        g2.set(None);
        assert_eq!(computers.inner.watcher_count("s1"), 0);
    }
}
