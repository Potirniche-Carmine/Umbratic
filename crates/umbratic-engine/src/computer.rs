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
    /// Process ID owning this window when the platform reports it (never sent over MCP).
    #[serde(skip)]
    pub pid: Option<u32>,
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

    /// Lists currently open desktop windows plus active background computer-use sessions owned by `lease_id`.
    pub async fn list_windows(&self, lease_id: &str) -> Result<Vec<WindowInfo>, String> {
        let active: Vec<WindowInfo> = self.list_for_lease(lease_id)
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
                pid: None,
            })
            .collect();
        let desktop = tokio::task::spawn_blocking(platform::list_desktop_windows)
            .await
            .map_err(|error| format!("Could not list windows: {error}"))?;
        let mut combined = active;
        combined.extend(desktop);
        Ok(combined)
    }

    fn list_for_lease(&self, lease_id: &str) -> Vec<ComputerSession> {
        let state = held(&self.inner.state);
        let mut list: Vec<ComputerSession> = state
            .sessions
            .values()
            .filter(|entry| entry.lease_id == lease_id)
            .map(|entry| entry.snapshot())
            .collect();
        list.sort_by(|a, b| a.started_at.cmp(&b.started_at).then_with(|| a.id.cmp(&b.id)));
        list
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
        match self.capture_entry(&entry).await {
            Ok(captured) => Ok(captured),
            Err(error) => {
                let _ = self.close_session(lease_id, &entry.id);
                Err(error)
            }
        }
    }

    /// Attaches to an existing desktop window by `window_id` or `app`/`title` filter without capturing the full desktop.
    #[allow(clippy::too_many_arguments)]
    /// Whether `session_id` is a window this lease has already.
    pub fn has_session(&self, lease_id: &str, session_id: &str) -> bool {
        self.session_for_lease(lease_id, session_id).is_some()
    }

    /// Lets an agent see and control `matched`, a window found by `find_window`.
    pub async fn attach_window(
        &self,
        lease_id: &str,
        channel_id: &str,
        handle: &str,
        matched: WindowInfo,
    ) -> Result<CapturedWindow, String> {
        let id = next_id();
        let backend = platform::attach_desktop_window(&matched)?;
        let background = backend.is_background();
        let entry = self.register_session(id, lease_id, channel_id, handle, matched.app.clone(), matched.width.max(1), matched.height.max(1), background, backend);
        {
            held(&entry.meta).title = matched.title;
        }
        match self.capture_entry(&entry).await {
            Ok(captured) => Ok(captured),
            Err(error) => {
                let _ = self.close_session(lease_id, &entry.id);
                Err(error)
            }
        }
    }

    pub async fn screenshot(&self, lease_id: &str, session_id: &str) -> Result<CapturedWindow, String> {
        let entry = self.require_session(lease_id, session_id)?;
        self.capture_entry(&entry).await
    }

    #[allow(clippy::too_many_arguments)]
    pub async fn click(&self, lease_id: &str, session_id: &str, x: i32, y: i32, button: MouseButton, clicks: u8, capture: bool) -> Result<Option<CapturedWindow>, String> {
        let entry = self.require_session(lease_id, session_id)?;
        let target = Arc::clone(&entry);
        tokio::task::spawn_blocking(move || held(&target.backend).click(x, y, button, clicks.clamp(1, 3)))
            .await
            .map_err(|error| format!("Click failed: {error}"))??;
        tokio::time::sleep(Duration::from_millis(80)).await;
        if capture { Ok(Some(self.capture_entry(&entry).await?)) } else { self.refresh_if_watched(&entry).await; Ok(None) }
    }

    pub async fn move_cursor(&self, lease_id: &str, session_id: &str, x: i32, y: i32, capture: bool) -> Result<Option<CapturedWindow>, String> {
        let entry = self.require_session(lease_id, session_id)?;
        let target = Arc::clone(&entry);
        tokio::task::spawn_blocking(move || held(&target.backend).move_cursor(x, y))
            .await
            .map_err(|error| format!("Cursor move failed: {error}"))??;
        tokio::time::sleep(Duration::from_millis(60)).await;
        if capture { Ok(Some(self.capture_entry(&entry).await?)) } else { self.refresh_if_watched(&entry).await; Ok(None) }
    }

    #[allow(clippy::too_many_arguments)]
    pub async fn drag(&self, lease_id: &str, session_id: &str, x1: i32, y1: i32, x2: i32, y2: i32, capture: bool) -> Result<Option<CapturedWindow>, String> {
        let entry = self.require_session(lease_id, session_id)?;
        let target = Arc::clone(&entry);
        tokio::task::spawn_blocking(move || held(&target.backend).drag(x1, y1, x2, y2))
            .await
            .map_err(|error| format!("Drag failed: {error}"))??;
        tokio::time::sleep(Duration::from_millis(80)).await;
        if capture { Ok(Some(self.capture_entry(&entry).await?)) } else { self.refresh_if_watched(&entry).await; Ok(None) }
    }

    #[allow(clippy::too_many_arguments)]
    pub async fn scroll(&self, lease_id: &str, session_id: &str, x: i32, y: i32, delta_x: i32, delta_y: i32, capture: bool) -> Result<Option<CapturedWindow>, String> {
        let entry = self.require_session(lease_id, session_id)?;
        let target = Arc::clone(&entry);
        tokio::task::spawn_blocking(move || held(&target.backend).scroll(x, y, delta_x, delta_y))
            .await
            .map_err(|error| format!("Scroll failed: {error}"))??;
        tokio::time::sleep(Duration::from_millis(80)).await;
        if capture { Ok(Some(self.capture_entry(&entry).await?)) } else { self.refresh_if_watched(&entry).await; Ok(None) }
    }

    pub async fn type_text(&self, lease_id: &str, session_id: &str, text: String, capture: bool) -> Result<Option<CapturedWindow>, String> {
        let entry = self.require_session(lease_id, session_id)?;
        let target = Arc::clone(&entry);
        tokio::task::spawn_blocking(move || held(&target.backend).type_text(&text))
            .await
            .map_err(|error| format!("Typing failed: {error}"))??;
        tokio::time::sleep(Duration::from_millis(80)).await;
        if capture { Ok(Some(self.capture_entry(&entry).await?)) } else { self.refresh_if_watched(&entry).await; Ok(None) }
    }

    pub async fn press_key(&self, lease_id: &str, session_id: &str, key: String, capture: bool) -> Result<Option<CapturedWindow>, String> {
        let entry = self.require_session(lease_id, session_id)?;
        let target = Arc::clone(&entry);
        tokio::task::spawn_blocking(move || held(&target.backend).press_key(&key))
            .await
            .map_err(|error| format!("Key press failed: {error}"))??;
        tokio::time::sleep(Duration::from_millis(80)).await;
        if capture { Ok(Some(self.capture_entry(&entry).await?)) } else { self.refresh_if_watched(&entry).await; Ok(None) }
    }

    pub async fn wait(&self, lease_id: &str, session_id: &str, ms: u64) -> Result<CapturedWindow, String> {
        let entry = self.require_session(lease_id, session_id)?;
        tokio::time::sleep(Duration::from_millis(ms.min(MAX_WAIT_MS))).await;
        self.capture_entry(&entry).await
    }

    pub fn close_session(&self, lease_id: &str, session_id: &str) -> Result<String, String> {
        let removed = {
            let mut state = held(&self.inner.state);
            if state.sessions.get(session_id).is_some_and(|entry| entry.lease_id == lease_id) {
                state.sessions.remove(session_id)
            } else {
                None
            }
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

    fn session_for_lease(&self, lease_id: &str, id: &str) -> Option<Arc<SessionEntry>> {
        held(&self.inner.state)
            .sessions
            .get(id)
            .filter(|entry| entry.lease_id == lease_id)
            .cloned()
    }

    fn require_session(&self, lease_id: &str, id: &str) -> Result<Arc<SessionEntry>, String> {
        self.session_for_lease(lease_id, id)
            .ok_or_else(|| format!("No active computer-use session `{id}`. Call `computer_open_app` or `computer_attach_window` first."))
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
        let (jpeg_base64, width, height, title) = tokio::task::spawn_blocking(move || {
            let shot = held(&target.backend).capture()?;
            Ok::<_, String>((BASE64.encode(&shot.jpeg), shot.width, shot.height, shot.title))
        })
        .await
        .map_err(|error| format!("Screenshot failed: {error}"))??;
        let mut meta_changed = false;
        let (session, frame) = {
            let mut meta = held(&entry.meta);
            if let Some(title) = title.filter(|t| !t.trim().is_empty()) {
                if meta.title != title {
                    meta.title = title;
                    meta_changed = true;
                }
            }
            if width > 0 && (meta.width != width || meta.height != height) {
                meta.width = width;
                meta.height = height;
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
        let shot = tokio::task::spawn_blocking(move || {
            let shot = held(&target.backend).capture()?;
            Ok::<_, String>((BASE64.encode(&shot.jpeg), shot.width, shot.height, shot.title))
        })
        .await;
        if let Ok(Ok((jpeg_base64, width, height, title))) = shot {
            let mut meta_changed = false;
            let frame = {
                let mut meta = held(&entry.meta);
                if let Some(title) = title.filter(|t| !t.trim().is_empty()) {
                    if meta.title != title {
                        meta.title = title;
                        meta_changed = true;
                    }
                }
                if width > 0 && (meta.width != width || meta.height != height) {
                    meta.width = width;
                    meta.height = height;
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

/// Finds an open window on the desktop as `match_window` does.
pub async fn find_window(window_id: Option<String>, app: Option<String>, title: Option<String>) -> Result<WindowInfo, String> {
    let windows = tokio::task::spawn_blocking(platform::list_desktop_windows).await.map_err(|error| format!("Could not list windows: {error}"))?;
    match_window(&windows, window_id.as_deref(), app.as_deref(), title.as_deref())
        .ok_or_else(|| "No matching desktop window was found. Call `computer_list_windows` to inspect open windows, or use `computer_open_app` to launch an app in the background.".to_owned())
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

#[cfg(unix)]
fn kill_process_group(child: &mut Child) {
    let pid = child.id() as libc::pid_t;
    if pid > 0 {
        // SAFETY: `child` was spawned with `.process_group(0)`, so `-pid` targets only its own process group.
        unsafe {
            let _ = libc::kill(-pid, libc::SIGTERM);
        }
        let deadline = Instant::now() + Duration::from_millis(400);
        let mut reaped = false;
        while Instant::now() < deadline {
            if !reaped && matches!(child.try_wait(), Ok(Some(_))) {
                reaped = true;
            }
            if reaped {
                // SAFETY: `kill(-pid, 0)` checks whether any descendant remains in the process group.
                let group_alive = unsafe { libc::kill(-pid, 0) == 0 };
                if !group_alive {
                    return;
                }
            }
            std::thread::sleep(Duration::from_millis(25));
        }
        // SAFETY: Force-kill any surviving processes in the group.
        unsafe {
            let _ = libc::kill(-pid, libc::SIGKILL);
        }
        if reaped {
            return;
        }
    }
    let _ = child.kill();
    let _ = child.wait();
}

/// Maps a normalized key name from `parse_key_chord` to a macOS virtual keycode and whether Shift is implied.
#[cfg(any(target_os = "macos", test))]
pub(crate) fn mac_keycode(key: &str) -> Option<(u16, bool)> {
    match key {
        "Return" => return Some((36, false)),
        "Tab" => return Some((48, false)),
        "space" => return Some((49, false)),
        "BackSpace" => return Some((51, false)),
        "Escape" => return Some((53, false)),
        "Delete" => return Some((117, false)),
        "Home" => return Some((115, false)),
        "End" => return Some((119, false)),
        "Prior" => return Some((116, false)),
        "Next" => return Some((121, false)),
        "Left" => return Some((123, false)),
        "Right" => return Some((124, false)),
        "Down" => return Some((125, false)),
        "Up" => return Some((126, false)),
        _ => {}
    }
    match key.to_ascii_lowercase().as_str() {
        "f1" => return Some((122, false)),
        "f2" => return Some((120, false)),
        "f3" => return Some((99, false)),
        "f4" => return Some((118, false)),
        "f5" => return Some((96, false)),
        "f6" => return Some((97, false)),
        "f7" => return Some((98, false)),
        "f8" => return Some((100, false)),
        "f9" => return Some((101, false)),
        "f10" => return Some((109, false)),
        "f11" => return Some((103, false)),
        "f12" => return Some((111, false)),
        _ => {}
    }
    let mut chars = key.chars();
    let (Some(ch), None) = (chars.next(), chars.next()) else {
        return None;
    };
    let shifted = ch.is_ascii_uppercase();
    let code = match ch.to_ascii_lowercase() {
        'a' => 0,
        's' => 1,
        'd' => 2,
        'f' => 3,
        'h' => 4,
        'g' => 5,
        'z' => 6,
        'x' => 7,
        'c' => 8,
        'v' => 9,
        'b' => 11,
        'q' => 12,
        'w' => 13,
        'e' => 14,
        'r' => 15,
        'y' => 16,
        't' => 17,
        '1' => 18,
        '2' => 19,
        '3' => 20,
        '4' => 21,
        '6' => 22,
        '5' => 23,
        '=' => 24,
        '9' => 25,
        '7' => 26,
        '-' => 27,
        '8' => 28,
        '0' => 29,
        ']' => 30,
        'o' => 31,
        'u' => 32,
        '[' => 33,
        'i' => 34,
        'p' => 35,
        'l' => 37,
        'j' => 38,
        '\'' => 39,
        'k' => 40,
        ';' => 41,
        '\\' => 42,
        ',' => 43,
        '/' => 44,
        'n' => 45,
        'm' => 46,
        '.' => 47,
        '`' => 50,
        '!' => return Some((18, true)),
        '@' => return Some((19, true)),
        '#' => return Some((20, true)),
        '$' => return Some((21, true)),
        '%' => return Some((23, true)),
        '^' => return Some((22, true)),
        '&' => return Some((26, true)),
        '*' => return Some((28, true)),
        '(' => return Some((25, true)),
        ')' => return Some((29, true)),
        '_' => return Some((27, true)),
        '+' => return Some((24, true)),
        '{' => return Some((33, true)),
        '}' => return Some((30, true)),
        '|' => return Some((42, true)),
        ':' => return Some((41, true)),
        '"' => return Some((39, true)),
        '<' => return Some((43, true)),
        '>' => return Some((47, true)),
        '?' => return Some((44, true)),
        '~' => return Some((50, true)),
        _ => return None,
    };
    Some((code, shifted))
}

/// Maps a normalized key name from `parse_key_chord` to a Windows virtual-key code, `(vk, extended, needs_shift)`.
#[cfg(any(target_os = "windows", test))]
pub(crate) fn win_vk(key: &str) -> Option<(u16, bool, bool)> {
    match key {
        "Return" => return Some((0x0D, false, false)),
        "Tab" => return Some((0x09, false, false)),
        "Escape" => return Some((0x1B, false, false)),
        "space" => return Some((0x20, false, false)),
        "BackSpace" => return Some((0x08, false, false)),
        "Delete" => return Some((0x2E, true, false)),
        "Left" => return Some((0x25, true, false)),
        "Up" => return Some((0x26, true, false)),
        "Right" => return Some((0x27, true, false)),
        "Down" => return Some((0x28, true, false)),
        "Home" => return Some((0x24, true, false)),
        "End" => return Some((0x23, true, false)),
        "Prior" => return Some((0x21, true, false)),
        "Next" => return Some((0x22, true, false)),
        _ => {}
    }
    match key.to_ascii_lowercase().as_str() {
        "f1" => return Some((0x70, false, false)),
        "f2" => return Some((0x71, false, false)),
        "f3" => return Some((0x72, false, false)),
        "f4" => return Some((0x73, false, false)),
        "f5" => return Some((0x74, false, false)),
        "f6" => return Some((0x75, false, false)),
        "f7" => return Some((0x76, false, false)),
        "f8" => return Some((0x77, false, false)),
        "f9" => return Some((0x78, false, false)),
        "f10" => return Some((0x79, false, false)),
        "f11" => return Some((0x7A, false, false)),
        "f12" => return Some((0x7B, false, false)),
        _ => {}
    }
    let mut chars = key.chars();
    let (Some(ch), None) = (chars.next(), chars.next()) else {
        return None;
    };
    if ch.is_ascii_alphabetic() {
        return Some((ch.to_ascii_uppercase() as u16, false, ch.is_ascii_uppercase()));
    }
    if ch.is_ascii_digit() {
        return Some((ch as u16, false, false));
    }
    let (vk, shifted) = match ch {
        ';' => (0xBA, false),
        ':' => (0xBA, true),
        '=' => (0xBB, false),
        '+' => (0xBB, true),
        ',' => (0xBC, false),
        '<' => (0xBC, true),
        '-' => (0xBD, false),
        '_' => (0xBD, true),
        '.' => (0xBE, false),
        '>' => (0xBE, true),
        '/' => (0xBF, false),
        '?' => (0xBF, true),
        '`' => (0xC0, false),
        '~' => (0xC0, true),
        '[' => (0xDB, false),
        '{' => (0xDB, true),
        '\\' => (0xDC, false),
        '|' => (0xDC, true),
        ']' => (0xDD, false),
        '}' => (0xDD, true),
        '\'' => (0xDE, false),
        '"' => (0xDE, true),
        '!' => (0x31, true),
        '@' => (0x32, true),
        '#' => (0x33, true),
        '$' => (0x34, true),
        '%' => (0x35, true),
        '^' => (0x36, true),
        '&' => (0x37, true),
        '*' => (0x38, true),
        '(' => (0x39, true),
        ')' => (0x30, true),
        _ => return None,
    };
    Some((vk, false, shifted))
}

#[cfg(any(target_os = "windows", test))]
pub(crate) fn win_modifier_vk(modifier: &str) -> Option<(u16, bool)> {
    match modifier {
        "ctrl" => Some((0x11, false)),
        "shift" => Some((0x10, false)),
        "alt" => Some((0x12, false)),
        "logo" => Some((0x5B, true)),
        _ => None,
    }
}

/// Converts pixel scroll delta into Win32 `WHEEL_DELTA` (120) multiples.
/// When `invert` is true (vertical scroll), positive pixel deltas (scroll down) map to negative wheel deltas.
#[cfg(any(target_os = "windows", test))]
pub(crate) fn win_wheel_delta(delta: i32, invert: bool) -> i16 {
    const WHEEL_DELTA: i32 = 120;
    if delta == 0 {
        return 0;
    }
    let detents = (delta.abs() / 100).clamp(1, 20);
    let signed = if (delta > 0) ^ invert { detents * WHEEL_DELTA } else { -(detents * WHEEL_DELTA) };
    signed.clamp(i16::MIN as i32, i16::MAX as i32) as i16
}

#[cfg(any(target_os = "windows", test))]
pub(crate) fn win_key_lparam(scancode: u32, extended: bool, alt_down: bool, key_up: bool) -> isize {
    let mut lp: u32 = 1 | ((scancode & 0xff) << 16);
    if extended {
        lp |= 1 << 24;
    }
    if alt_down {
        lp |= 1 << 29;
    }
    if key_up {
        lp |= (1 << 30) | (1 << 31);
    }
    lp as usize as isize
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
    #[cfg(test)]
    Dummy,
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
            #[cfg(test)]
            Backend::Dummy => true,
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
            #[cfg(test)]
            Backend::Dummy => Ok(RawCapture { jpeg: vec![0xff, 0xd8, 0xff, 0xd9], width: 800, height: 600, title: None }),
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
            #[cfg(test)]
            Backend::Dummy => Ok(()),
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
            #[cfg(test)]
            Backend::Dummy => Ok(()),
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
            #[cfg(test)]
            Backend::Dummy => Ok(()),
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
            #[cfg(test)]
            Backend::Dummy => Ok(()),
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
            #[cfg(test)]
            Backend::Dummy => Ok(()),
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
            #[cfg(test)]
            Backend::Dummy => Ok(()),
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
            #[cfg(test)]
            Backend::Dummy => {}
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
                kill_process_group(&mut app);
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
                            let pid = client["pid"].as_u64().filter(|p| *p > 0).map(|p| p as u32);
                            if !id.is_empty() && width > 0 && height > 0 {
                                out.push(WindowInfo { id, app, title, x, y, width, height, background: false, pid });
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
                        let pid = Command::new("xdotool")
                            .args(["getwindowpid", id])
                            .output()
                            .ok()
                            .filter(|o| o.status.success())
                            .and_then(|o| String::from_utf8_lossy(&o.stdout).trim().parse::<u32>().ok())
                            .filter(|p| *p > 0);
                        out.push(WindowInfo { id: format!("x11:{id}"), app, title, x, y, width, height, background: true, pid });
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
            let pid = node["pid"].as_u64().filter(|p| *p > 0).map(|p| p as u32);
            if !id.is_empty() && width > 0 && height > 0 {
                out.push(WindowInfo { id, app, title, x, y, width, height, background: false, pid });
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

        use std::os::unix::process::CommandExt;

        let mut app_cmd = Command::new(command);
        app_cmd
            .process_group(0)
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
    use std::os::unix::process::CommandExt;

    use super::*;

    #[repr(C)]
    #[derive(Clone, Copy)]
    struct CGPoint {
        x: f64,
        y: f64,
    }

    type CGEventRef = *mut std::ffi::c_void;
    type CGEventSourceRef = *const std::ffi::c_void;

    #[link(name = "CoreGraphics", kind = "framework")]
    extern "C" {
        fn CGEventCreateMouseEvent(
            source: CGEventSourceRef,
            mouse_type: u32,
            mouse_cursor_position: CGPoint,
            mouse_button: u32,
        ) -> CGEventRef;
        fn CGEventSetIntegerValueField(event: CGEventRef, field: u32, value: i64);
        fn CGEventCreateScrollWheelEvent2(
            source: CGEventSourceRef,
            units: u32,
            wheel_count: u32,
            wheel1: i32,
            wheel2: i32,
            wheel3: i32,
        ) -> CGEventRef;
        fn CGEventCreateKeyboardEvent(source: CGEventSourceRef, virtual_key: u16, key_down: bool) -> CGEventRef;
        fn CGEventKeyboardSetUnicodeString(event: CGEventRef, string_length: usize, unicode_string: *const u16);
        fn CGEventSetFlags(event: CGEventRef, flags: u64);
        fn CGEventPostToPid(pid: i32, event: CGEventRef);
    }

    #[link(name = "CoreFoundation", kind = "framework")]
    extern "C" {
        fn CFRelease(cf: *const std::ffi::c_void);
    }

    fn post_cg_event(pid: i32, event: CGEventRef) -> Result<(), String> {
        if event.is_null() {
            return Err("Could not create macOS CoreGraphics event (check Accessibility permission).".to_owned());
        }
        // SAFETY: `event` is a valid non-null `CGEventRef` owned by this caller; `CFRelease` frees it after posting.
        unsafe {
            CGEventPostToPid(pid, event);
            CFRelease(event as *const std::ffi::c_void);
        }
        Ok(())
    }

    fn post_unicode_char(pid: i32, ch: char, flags: u64) -> Result<(), String> {
        let mut buf = [0u16; 2];
        let units = ch.encode_utf16(&mut buf);
        for key_down in [true, false] {
            // SAFETY: CoreGraphics copies the UTF-16 buffer during `CGEventKeyboardSetUnicodeString`.
            let event = unsafe { CGEventCreateKeyboardEvent(std::ptr::null(), 0, key_down) };
            if event.is_null() {
                return Err("Could not create macOS keyboard event (check Accessibility permission).".to_owned());
            }
            unsafe {
                if flags != 0 {
                    CGEventSetFlags(event, flags);
                }
                CGEventKeyboardSetUnicodeString(event, units.len(), units.as_ptr());
            }
            post_cg_event(pid, event)?;
        }
        Ok(())
    }

    fn post_keycode(pid: i32, keycode: u16, flags: u64) -> Result<(), String> {
        for key_down in [true, false] {
            // SAFETY: CoreGraphics allocates a new `CGEventRef` freed by `post_cg_event`.
            let event = unsafe { CGEventCreateKeyboardEvent(std::ptr::null(), keycode, key_down) };
            if event.is_null() {
                return Err("Could not create macOS keyboard event (check Accessibility permission).".to_owned());
            }
            if flags != 0 {
                unsafe {
                    CGEventSetFlags(event, flags);
                }
            }
            post_cg_event(pid, event)?;
        }
        Ok(())
    }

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
            let pt = CGPoint { x: (self.x + x) as f64, y: (self.y + y) as f64 };
            let (down, up, btn) = match button {
                MouseButton::Left => (1, 2, 0),
                MouseButton::Right => (3, 4, 1),
                MouseButton::Middle => (25, 26, 2),
            };
            for i in 1..=clicks {
                let d = unsafe { CGEventCreateMouseEvent(std::ptr::null(), down, pt, btn) };
                if !d.is_null() {
                    unsafe { CGEventSetIntegerValueField(d, 1, i as i64) };
                }
                post_cg_event(self.pid, d)?;
                let u = unsafe { CGEventCreateMouseEvent(std::ptr::null(), up, pt, btn) };
                if !u.is_null() {
                    unsafe { CGEventSetIntegerValueField(u, 1, i as i64) };
                }
                post_cg_event(self.pid, u)?;
            }
            Ok(())
        }

        pub(super) fn move_cursor(&mut self, x: i32, y: i32) -> Result<(), String> {
            self.refresh();
            let pt = CGPoint { x: (self.x + x) as f64, y: (self.y + y) as f64 };
            let m = unsafe { CGEventCreateMouseEvent(std::ptr::null(), 5, pt, 0) };
            post_cg_event(self.pid, m)
        }

        pub(super) fn drag(&mut self, x1: i32, y1: i32, x2: i32, y2: i32) -> Result<(), String> {
            self.refresh();
            let pt1 = CGPoint { x: (self.x + x1) as f64, y: (self.y + y1) as f64 };
            let pt2 = CGPoint { x: (self.x + x2) as f64, y: (self.y + y2) as f64 };
            post_cg_event(self.pid, unsafe { CGEventCreateMouseEvent(std::ptr::null(), 1, pt1, 0) })?;
            post_cg_event(self.pid, unsafe { CGEventCreateMouseEvent(std::ptr::null(), 6, pt2, 0) })?;
            post_cg_event(self.pid, unsafe { CGEventCreateMouseEvent(std::ptr::null(), 2, pt2, 0) })
        }

        pub(super) fn scroll(&mut self, _x: i32, _y: i32, delta_x: i32, delta_y: i32) -> Result<(), String> {
            let e = unsafe { CGEventCreateScrollWheelEvent2(std::ptr::null(), 0, 2, -delta_y, -delta_x, 0) };
            post_cg_event(self.pid, e)
        }

        pub(super) fn type_text(&mut self, text: &str) -> Result<(), String> {
            let mut chars = text.chars().peekable();
            while let Some(ch) = chars.next() {
                if ch == '\r' {
                    if chars.peek() == Some(&'\n') {
                        chars.next();
                    }
                    post_keycode(self.pid, 36, 0)?;
                } else if ch == '\n' {
                    post_keycode(self.pid, 36, 0)?;
                } else {
                    post_unicode_char(self.pid, ch, 0)?;
                }
            }
            Ok(())
        }

        pub(super) fn press_key(&mut self, spec: &str) -> Result<(), String> {
            let (mods, key) = parse_key_chord(spec);
            if key.is_empty() {
                return Err("Key cannot be empty.".to_owned());
            }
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
            if let Some((keycode, needs_shift)) = mac_keycode(&key) {
                if needs_shift {
                    flags |= 0x20000;
                }
                return post_keycode(self.pid, keycode, flags);
            }
            let mut chars = key.chars();
            if let (Some(ch), None) = (chars.next(), chars.next()) {
                return post_unicode_char(self.pid, ch, flags);
            }
            Err(format!("Unsupported macOS key `{key}`."))
        }

        pub(super) fn cleanup(&mut self) {
            if let Some(mut child) = self.launched.take() {
                kill_process_group(&mut child);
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

    fn list_desktop_windows_with_pids() -> Vec<(WindowInfo, i32)> {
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
            .map(|w| {
                let pid = w["pid"].as_i64().unwrap_or(0) as i32;
                let info = WindowInfo {
                    id: w["id"].as_str().unwrap_or_default().to_owned(),
                    app: w["app"].as_str().unwrap_or("App").to_owned(),
                    title: w["title"].as_str().unwrap_or_default().to_owned(),
                    x: w["x"].as_i64().unwrap_or(0) as i32,
                    y: w["y"].as_i64().unwrap_or(0) as i32,
                    width: w["width"].as_u64().unwrap_or(0) as u32,
                    height: w["height"].as_u64().unwrap_or(0) as u32,
                    background: true,
                    pid: (pid > 0).then_some(pid as u32),
                };
                (info, pid)
            })
            .collect()
    }

    pub(super) fn list_desktop_windows() -> Vec<WindowInfo> {
        list_desktop_windows_with_pids().into_iter().map(|(info, _)| info).collect()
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
        let mut launched = if Path::new(command).exists() && !command.ends_with(".app") {
            let mut cmd = Command::new(command);
            cmd.process_group(0)
                .args(args)
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::null());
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
        let launched_pid = launched.as_ref().map(|child| child.id() as i32);
        let deadline = Instant::now() + WINDOW_APPEAR_TIMEOUT;
        while Instant::now() < deadline {
            let windows = list_desktop_windows_with_pids();
            let found = if let Some(pid) = launched_pid {
                windows.into_iter().find(|(_, p)| *p == pid).map(|(w, _)| w)
            } else {
                let plain: Vec<WindowInfo> = windows.into_iter().map(|(w, _)| w).collect();
                match_window(&plain, None, Some(app_name), None)
            };
            if let Some(found) = found {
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
        if let Some(ref mut child) = launched {
            kill_process_group(child);
        }
        crate::store::remove_own_folder(tmp_root, session_dir);
        Err(format!("Launched `{command}`, but no window appeared within {}s.", WINDOW_APPEAR_TIMEOUT.as_secs()))
    }
}

#[cfg(target_os = "windows")]
mod platform {
    use std::os::windows::io::AsRawHandle;
    use std::sync::OnceLock;

    use super::*;

    type HWND = *mut std::ffi::c_void;
    type HDC = *mut std::ffi::c_void;
    type HBITMAP = *mut std::ffi::c_void;
    type HGDIOBJ = *mut std::ffi::c_void;
    type HANDLE = *mut std::ffi::c_void;
    type HGLOBAL = *mut std::ffi::c_void;
    type BOOL = i32;

    const WM_MOUSEMOVE: u32 = 0x0200;
    const WM_LBUTTONDOWN: u32 = 0x0201;
    const WM_LBUTTONUP: u32 = 0x0202;
    const WM_RBUTTONDOWN: u32 = 0x0204;
    const WM_RBUTTONUP: u32 = 0x0205;
    const WM_MBUTTONDOWN: u32 = 0x0207;
    const WM_MBUTTONUP: u32 = 0x0208;
    const WM_MOUSEWHEEL: u32 = 0x020A;
    const WM_MOUSEHWHEEL: u32 = 0x020E;
    const WM_KEYDOWN: u32 = 0x0100;
    const WM_KEYUP: u32 = 0x0101;
    const WM_CHAR: u32 = 0x0102;
    const WM_SYSKEYDOWN: u32 = 0x0104;
    const WM_SYSKEYUP: u32 = 0x0105;
    const PW_RENDERFULLCONTENT: u32 = 0x0000_0002;
    const PROCESS_QUERY_LIMITED_INFORMATION: u32 = 0x1000;

    #[repr(C)]
    #[derive(Default)]
    struct RECT {
        left: i32,
        top: i32,
        right: i32,
        bottom: i32,
    }

    #[repr(C)]
    #[derive(Default)]
    struct POINT {
        x: i32,
        y: i32,
    }

    #[repr(C)]
    struct GUID {
        data1: u32,
        data2: u16,
        data3: u16,
        data4: [u8; 8],
    }

    #[repr(C)]
    struct GdiplusStartupInput {
        gdiplus_version: u32,
        debug_event_callback: usize,
        suppress_background_thread: BOOL,
        suppress_external_codecs: BOOL,
    }

    #[repr(C)]
    struct EncoderParameter {
        guid: GUID,
        number_of_values: u32,
        value_type: u32,
        value: *const std::ffi::c_void,
    }

    #[repr(C)]
    struct EncoderParameters {
        count: u32,
        parameter: [EncoderParameter; 1],
    }

    const JPEG_ENCODER_CLSID: GUID = GUID {
        data1: 0x557C_F401,
        data2: 0x1A04,
        data3: 0x11D3,
        data4: [0x9A, 0x73, 0x00, 0x00, 0xF8, 0x1E, 0xF3, 0x2E],
    };

    const ENCODER_QUALITY_GUID: GUID = GUID {
        data1: 0x1D5B_E4B5,
        data2: 0xFA4A,
        data3: 0x452D,
        data4: [0x9C, 0xDD, 0x5D, 0xB3, 0x51, 0x05, 0xE7, 0xEB],
    };

    #[link(name = "user32")]
    extern "system" {
        fn EnumWindows(lp_enum_func: unsafe extern "system" fn(HWND, isize) -> BOOL, lparam: isize) -> BOOL;
        fn IsWindow(hwnd: HWND) -> BOOL;
        fn IsWindowVisible(hwnd: HWND) -> BOOL;
        fn GetWindowTextLengthW(hwnd: HWND) -> i32;
        fn GetWindowTextW(hwnd: HWND, lp_string: *mut u16, n_max_count: i32) -> i32;
        fn GetWindowThreadProcessId(hwnd: HWND, lpdw_process_id: *mut u32) -> u32;
        fn GetWindowRect(hwnd: HWND, lp_rect: *mut RECT) -> BOOL;
        fn ClientToScreen(hwnd: HWND, lp_point: *mut POINT) -> BOOL;
        fn PrintWindow(hwnd: HWND, hdc_blt: HDC, n_flags: u32) -> BOOL;
        fn PostMessageW(hwnd: HWND, msg: u32, wparam: usize, lparam: isize) -> BOOL;
        fn MapVirtualKeyW(u_code: u32, u_map_type: u32) -> u32;
        fn GetDC(hwnd: HWND) -> HDC;
        fn ReleaseDC(hwnd: HWND, hdc: HDC) -> i32;
    }

    #[link(name = "gdi32")]
    extern "system" {
        fn CreateCompatibleDC(hdc: HDC) -> HDC;
        fn DeleteDC(hdc: HDC) -> BOOL;
        fn CreateCompatibleBitmap(hdc: HDC, cx: i32, cy: i32) -> HBITMAP;
        fn SelectObject(hdc: HDC, h: HGDIOBJ) -> HGDIOBJ;
        fn DeleteObject(ho: HGDIOBJ) -> BOOL;
    }

    #[link(name = "kernel32")]
    extern "system" {
        fn OpenProcess(dw_desired_access: u32, b_inherit_handle: BOOL, dw_process_id: u32) -> HANDLE;
        fn QueryFullProcessImageNameW(h_process: HANDLE, dw_flags: u32, lp_exe_name: *mut u16, lpdw_size: *mut u32) -> BOOL;
        fn CloseHandle(h_object: HANDLE) -> BOOL;
        fn GlobalLock(h_mem: HGLOBAL) -> *const u8;
        fn GlobalUnlock(h_mem: HGLOBAL) -> BOOL;
        fn GlobalSize(h_mem: HGLOBAL) -> usize;
        fn IsProcessInJob(process_handle: HANDLE, job_handle: HANDLE, result: *mut BOOL) -> BOOL;
    }

    #[link(name = "ole32")]
    extern "system" {
        fn CreateStreamOnHGlobal(h_global: HGLOBAL, f_delete_on_release: BOOL, ppstm: *mut *mut std::ffi::c_void) -> i32;
        fn GetHGlobalFromStream(pstm: *mut std::ffi::c_void, phglobal: *mut HGLOBAL) -> i32;
    }

    #[link(name = "gdiplus")]
    extern "system" {
        fn GdiplusStartup(token: *mut usize, input: *const GdiplusStartupInput, output: *mut std::ffi::c_void) -> i32;
        fn GdipCreateBitmapFromHBITMAP(hbm: HBITMAP, hpal: HANDLE, bitmap: *mut *mut std::ffi::c_void) -> i32;
        fn GdipSaveImageToStream(
            image: *mut std::ffi::c_void,
            stream: *mut std::ffi::c_void,
            clsid_encoder: *const GUID,
            encoder_params: *const EncoderParameters,
        ) -> i32;
        fn GdipDisposeImage(image: *mut std::ffi::c_void) -> i32;
    }

    static GDIPLUS: OnceLock<Result<(), String>> = OnceLock::new();

    fn ensure_gdiplus() -> Result<(), String> {
        GDIPLUS
            .get_or_init(|| {
                let mut token: usize = 0;
                let input = GdiplusStartupInput {
                    gdiplus_version: 1,
                    debug_event_callback: 0,
                    suppress_background_thread: 0,
                    suppress_external_codecs: 0,
                };
                // SAFETY: Standard one-time GDI+ startup for the process lifetime.
                let status = unsafe { GdiplusStartup(&mut token, &input, std::ptr::null_mut()) };
                if status == 0 {
                    Ok(())
                } else {
                    Err(format!("GDI+ initialization failed (status {status})."))
                }
            })
            .clone()
    }

    unsafe fn com_release(obj: *mut std::ffi::c_void) {
        if !obj.is_null() {
            let vtable = *(obj as *const *const usize);
            let release: unsafe extern "system" fn(*mut std::ffi::c_void) -> u32 = std::mem::transmute(*vtable.add(2));
            let _ = release(obj);
        }
    }

    fn pack_coords(x: i32, y: i32) -> isize {
        ((((y as u16) as usize) << 16) | ((x as u16) as usize)) as isize
    }

    fn post_msg(hwnd: isize, msg: u32, wparam: usize, lparam: isize) -> Result<(), String> {
        let ok = unsafe { PostMessageW(hwnd as HWND, msg, wparam, lparam) };
        if ok == 0 {
            return Err("Could not post message to Windows target window (the window may have closed).".to_owned());
        }
        Ok(())
    }

    fn encode_hbitmap_jpeg(hbm: HBITMAP) -> Result<Vec<u8>, String> {
        ensure_gdiplus()?;
        let mut gp_bitmap: *mut std::ffi::c_void = std::ptr::null_mut();
        // SAFETY: `hbm` is a valid GDI bitmap handle while unselected from any DC.
        let status = unsafe { GdipCreateBitmapFromHBITMAP(hbm, std::ptr::null_mut(), &mut gp_bitmap) };
        if status != 0 || gp_bitmap.is_null() {
            return Err(format!("GDI+ bitmap conversion failed (status {status})."));
        }

        let mut stream: *mut std::ffi::c_void = std::ptr::null_mut();
        // SAFETY: `fDeleteOnRelease = 1` frees the backing HGLOBAL when `stream` is released.
        let hr = unsafe { CreateStreamOnHGlobal(std::ptr::null_mut(), 1, &mut stream) };
        if hr < 0 || stream.is_null() {
            unsafe { GdipDisposeImage(gp_bitmap) };
            return Err(format!("Could not allocate capture stream (HRESULT {hr:#x})."));
        }

        let quality: u32 = JPEG_QUALITY as u32;
        let params = EncoderParameters {
            count: 1,
            parameter: [EncoderParameter {
                guid: ENCODER_QUALITY_GUID,
                number_of_values: 1,
                value_type: 4, // EncoderParameterValueTypeLong
                value: (&quality as *const u32).cast(),
            }],
        };
        let save_status = unsafe { GdipSaveImageToStream(gp_bitmap, stream, &JPEG_ENCODER_CLSID, &params) };
        unsafe { GdipDisposeImage(gp_bitmap) };
        if save_status != 0 {
            unsafe { com_release(stream) };
            return Err(format!("GDI+ JPEG encoding failed (status {save_status})."));
        }

        let mut hglobal: HGLOBAL = std::ptr::null_mut();
        let hr = unsafe { GetHGlobalFromStream(stream, &mut hglobal) };
        if hr < 0 || hglobal.is_null() {
            unsafe { com_release(stream) };
            return Err(format!("Could not read JPEG stream handle (HRESULT {hr:#x})."));
        }

        let size = unsafe { GlobalSize(hglobal) };
        let ptr = unsafe { GlobalLock(hglobal) };
        if ptr.is_null() || size == 0 {
            unsafe { com_release(stream) };
            return Err("Encoded JPEG capture was empty.".to_owned());
        }
        let bytes = unsafe { std::slice::from_raw_parts(ptr, size) }.to_vec();
        unsafe {
            GlobalUnlock(hglobal);
            com_release(stream);
        }
        Ok(bytes)
    }

    struct WinJob(isize);

    impl WinJob {
        fn create_and_assign(child: &Child) -> Option<Self> {
            use windows_sys::Win32::System::JobObjects::{
                AssignProcessToJobObject, CreateJobObjectW, JobObjectExtendedLimitInformation,
                SetInformationJobObject, JOBOBJECT_EXTENDED_LIMIT_INFORMATION, JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
            };
            unsafe {
                let job = CreateJobObjectW(std::ptr::null(), std::ptr::null());
                if job.is_null() {
                    return None;
                }
                let mut info: JOBOBJECT_EXTENDED_LIMIT_INFORMATION = std::mem::zeroed();
                info.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
                let _ = SetInformationJobObject(
                    job,
                    JobObjectExtendedLimitInformation,
                    (&info as *const JOBOBJECT_EXTENDED_LIMIT_INFORMATION).cast(),
                    std::mem::size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>() as u32,
                );
                if AssignProcessToJobObject(job, child.as_raw_handle()) == 0 {
                    CloseHandle(job.cast());
                    return None;
                }
                Some(Self(job as isize))
            }
        }

        fn contains_pid(&self, pid: u32) -> bool {
            unsafe {
                let proc = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
                if proc.is_null() {
                    return false;
                }
                let mut inside: BOOL = 0;
                let ok = IsProcessInJob(proc, self.0 as HANDLE, &mut inside) != 0;
                CloseHandle(proc);
                ok && inside != 0
            }
        }

        fn terminate(&mut self) {
            if self.0 != 0 {
                unsafe {
                    windows_sys::Win32::System::JobObjects::TerminateJobObject(self.0 as _, 1);
                    CloseHandle(self.0 as HANDLE);
                }
                self.0 = 0;
            }
        }
    }

    impl Drop for WinJob {
        fn drop(&mut self) {
            self.terminate();
        }
    }

    pub(super) struct WinWindow {
        hwnd: isize,
        app: String,
        title: String,
        width: u32,
        height: u32,
        launched: Option<Child>,
        job: Option<WinJob>,
    }

    fn window_title(hwnd: HWND) -> String {
        let len = unsafe { GetWindowTextLengthW(hwnd) };
        if len <= 0 {
            return String::new();
        }
        let mut buf = vec![0u16; (len as usize) + 1];
        let written = unsafe { GetWindowTextW(hwnd, buf.as_mut_ptr(), buf.len() as i32) };
        if written <= 0 {
            return String::new();
        }
        String::from_utf16_lossy(&buf[..written as usize])
    }

    fn process_app_name(pid: u32) -> String {
        unsafe {
            let proc = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
            if proc.is_null() {
                return "App".to_owned();
            }
            let mut buf = vec![0u16; 1024];
            let mut size = buf.len() as u32;
            let ok = QueryFullProcessImageNameW(proc, 0, buf.as_mut_ptr(), &mut size) != 0;
            CloseHandle(proc);
            if !ok || size == 0 {
                return "App".to_owned();
            }
            let full = String::from_utf16_lossy(&buf[..size as usize]);
            infer_app_name(&full)
        }
    }

    impl WinWindow {
        pub(super) fn capture(&mut self) -> Result<RawCapture, String> {
            let hwnd = self.hwnd as HWND;
            if unsafe { IsWindow(hwnd) } == 0 {
                return Err("The target window is no longer open.".to_owned());
            }
            let mut rect = RECT::default();
            if unsafe { GetWindowRect(hwnd, &mut rect) } == 0 {
                return Err("Could not read target window bounds.".to_owned());
            }
            let width = (rect.right - rect.left).max(1) as u32;
            let height = (rect.bottom - rect.top).max(1) as u32;
            let title = window_title(hwnd);
            if !title.is_empty() {
                self.title = title;
            }

            let screen_dc = unsafe { GetDC(std::ptr::null_mut()) };
            if screen_dc.is_null() {
                return Err("Could not acquire screen device context.".to_owned());
            }
            let mem_dc = unsafe { CreateCompatibleDC(screen_dc) };
            let hbm = if mem_dc.is_null() {
                std::ptr::null_mut()
            } else {
                unsafe { CreateCompatibleBitmap(screen_dc, width as i32, height as i32) }
            };
            unsafe { ReleaseDC(std::ptr::null_mut(), screen_dc) };
            if mem_dc.is_null() || hbm.is_null() {
                if !hbm.is_null() {
                    unsafe { DeleteObject(hbm) };
                }
                if !mem_dc.is_null() {
                    unsafe { DeleteDC(mem_dc) };
                }
                return Err("Could not allocate offscreen bitmap for PrintWindow.".to_owned());
            }

            let prev = unsafe { SelectObject(mem_dc, hbm) };
            let mut printed = unsafe { PrintWindow(hwnd, mem_dc, PW_RENDERFULLCONTENT) };
            if printed == 0 {
                printed = unsafe { PrintWindow(hwnd, mem_dc, 0) };
            }
            // Deselect `hbm` before handing it to GDI+.
            unsafe {
                SelectObject(mem_dc, prev);
                DeleteDC(mem_dc);
            }
            let result = if printed == 0 {
                Err("PrintWindow failed for the target window.".to_owned())
            } else {
                encode_hbitmap_jpeg(hbm)
            };
            unsafe { DeleteObject(hbm) };
            let jpeg = result?;
            self.width = width;
            self.height = height;
            Ok(RawCapture { jpeg, width, height, title: Some(self.title.clone()) })
        }

        pub(super) fn click(&mut self, x: i32, y: i32, button: MouseButton, clicks: u8) -> Result<(), String> {
            let (down, up, wparam) = match button {
                MouseButton::Left => (WM_LBUTTONDOWN, WM_LBUTTONUP, 0x0001usize),
                MouseButton::Right => (WM_RBUTTONDOWN, WM_RBUTTONUP, 0x0002usize),
                MouseButton::Middle => (WM_MBUTTONDOWN, WM_MBUTTONUP, 0x0010usize),
            };
            let lp = pack_coords(x, y);
            for _ in 0..clicks {
                post_msg(self.hwnd, down, wparam, lp)?;
                post_msg(self.hwnd, up, 0, lp)?;
            }
            Ok(())
        }

        pub(super) fn move_cursor(&mut self, x: i32, y: i32) -> Result<(), String> {
            post_msg(self.hwnd, WM_MOUSEMOVE, 0, pack_coords(x, y))
        }

        pub(super) fn drag(&mut self, x1: i32, y1: i32, x2: i32, y2: i32) -> Result<(), String> {
            let lp1 = pack_coords(x1, y1);
            let lp2 = pack_coords(x2, y2);
            post_msg(self.hwnd, WM_LBUTTONDOWN, 0x0001, lp1)?;
            post_msg(self.hwnd, WM_MOUSEMOVE, 0x0001, lp2)?;
            post_msg(self.hwnd, WM_LBUTTONUP, 0, lp2)
        }

        pub(super) fn scroll(&mut self, x: i32, y: i32, delta_x: i32, delta_y: i32) -> Result<(), String> {
            let mut pt = POINT { x, y };
            unsafe {
                let _ = ClientToScreen(self.hwnd as HWND, &mut pt);
            }
            let lp = pack_coords(pt.x, pt.y);
            let vy = win_wheel_delta(delta_y, true);
            if vy != 0 {
                let wp = ((vy as u16) as usize) << 16;
                post_msg(self.hwnd, WM_MOUSEWHEEL, wp, lp)?;
            }
            let hx = win_wheel_delta(delta_x, false);
            if hx != 0 {
                let wp = ((hx as u16) as usize) << 16;
                post_msg(self.hwnd, WM_MOUSEHWHEEL, wp, lp)?;
            }
            Ok(())
        }

        pub(super) fn type_text(&mut self, text: &str) -> Result<(), String> {
            for unit in text.encode_utf16() {
                post_msg(self.hwnd, WM_CHAR, unit as usize, 1)?;
            }
            Ok(())
        }

        pub(super) fn press_key(&mut self, spec: &str) -> Result<(), String> {
            let (mods, key) = parse_key_chord(spec);
            if key.is_empty() {
                return Err("Key cannot be empty.".to_owned());
            }
            let (vk, extended, needs_shift) =
                win_vk(&key).ok_or_else(|| format!("Unsupported Windows key `{key}`."))?;
            let mut mod_vks: Vec<(u16, bool)> = Vec::new();
            let mut has_shift = false;
            let mut alt_down = false;
            for m in &mods {
                if let Some((mvk, mext)) = win_modifier_vk(m) {
                    if m == "shift" {
                        has_shift = true;
                    }
                    if m == "alt" {
                        alt_down = true;
                    }
                    if !mod_vks.iter().any(|(v, _)| *v == mvk) {
                        mod_vks.push((mvk, mext));
                    }
                }
            }
            if needs_shift && !has_shift {
                mod_vks.push((0x10, false));
            }
            for &(mvk, mext) in &mod_vks {
                let sc = unsafe { MapVirtualKeyW(mvk as u32, 0) };
                let is_alt = mvk == 0x12;
                let msg = if is_alt { WM_SYSKEYDOWN } else { WM_KEYDOWN };
                post_msg(self.hwnd, msg, mvk as usize, win_key_lparam(sc, mext, is_alt, false))?;
            }
            let sc = unsafe { MapVirtualKeyW(vk as u32, 0) };
            let (down_msg, up_msg) = if alt_down { (WM_SYSKEYDOWN, WM_SYSKEYUP) } else { (WM_KEYDOWN, WM_KEYUP) };
            post_msg(self.hwnd, down_msg, vk as usize, win_key_lparam(sc, extended, alt_down, false))?;
            post_msg(self.hwnd, up_msg, vk as usize, win_key_lparam(sc, extended, alt_down, true))?;
            for &(mvk, mext) in mod_vks.iter().rev() {
                let sc = unsafe { MapVirtualKeyW(mvk as u32, 0) };
                let is_alt = mvk == 0x12;
                let msg = if is_alt { WM_SYSKEYUP } else { WM_KEYUP };
                post_msg(self.hwnd, msg, mvk as usize, win_key_lparam(sc, mext, false, true))?;
            }
            Ok(())
        }

        pub(super) fn cleanup(&mut self) {
            if let Some(mut job) = self.job.take() {
                job.terminate();
            }
            if let Some(mut child) = self.launched.take() {
                let _ = child.kill();
                let _ = child.wait();
            }
            let _ = &self.app;
        }
    }

    unsafe extern "system" fn enum_windows_cb(hwnd: HWND, lparam: isize) -> BOOL {
        if IsWindowVisible(hwnd) == 0 {
            return 1;
        }
        let mut rect = RECT::default();
        if GetWindowRect(hwnd, &mut rect) == 0 {
            return 1;
        }
        let width = rect.right - rect.left;
        let height = rect.bottom - rect.top;
        if width < 40 || height < 40 {
            return 1;
        }
        let title = window_title(hwnd);
        let mut pid: u32 = 0;
        let _ = GetWindowThreadProcessId(hwnd, &mut pid);
        let app = if pid != 0 { process_app_name(pid) } else { "App".to_owned() };
        let list = &mut *(lparam as *mut Vec<(WindowInfo, u32)>);
        list.push((
            WindowInfo {
                id: (hwnd as isize).to_string(),
                app,
                title,
                x: rect.left,
                y: rect.top,
                width: width as u32,
                height: height as u32,
                background: true,
                pid: (pid > 0).then_some(pid),
            },
            pid,
        ));
        1
    }

    fn list_desktop_windows_with_pids() -> Vec<(WindowInfo, u32)> {
        let mut out: Vec<(WindowInfo, u32)> = Vec::new();
        // SAFETY: `out` lives for the duration of the synchronous `EnumWindows` callback.
        unsafe {
            EnumWindows(enum_windows_cb, (&mut out as *mut Vec<(WindowInfo, u32)>) as isize);
        }
        out
    }

    pub(super) fn list_desktop_windows() -> Vec<WindowInfo> {
        list_desktop_windows_with_pids()
            .into_iter()
            .filter(|(w, _)| !w.title.is_empty())
            .map(|(w, _)| w)
            .collect()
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
            job: None,
        }))
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) fn launch_background(
        _id: &str,
        _tmp_root: &Path,
        _session_dir: &Path,
        command: &str,
        args: &[String],
        _app_name: &str,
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
        let mut launched = cmd.spawn().map_err(|error| format!("Could not launch `{command}`: {error}"))?;
        let launched_pid = launched.id();
        let mut job = WinJob::create_and_assign(&launched);
        let deadline = Instant::now() + WINDOW_APPEAR_TIMEOUT;
        while Instant::now() < deadline {
            let windows = list_desktop_windows_with_pids();
            let found = windows
                .into_iter()
                .find(|(_, pid)| *pid == launched_pid || job.as_ref().is_some_and(|j| j.contains_pid(*pid)))
                .map(|(w, _)| w);
            if let Some(found) = found {
                let mut b = attach_desktop_window(&found)?;
                if let Backend::WinWindow(ref mut w) = b {
                    w.launched = Some(launched);
                    w.job = job;
                }
                return Ok(b);
            }
            std::thread::sleep(Duration::from_millis(120));
        }
        if let Some(ref mut j) = job {
            j.terminate();
        }
        let _ = launched.kill();
        let _ = launched.wait();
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
            WindowInfo { id: "0x1".into(), app: "Umbratic".into(), title: "Umbratic — Dev".into(), x: 0, y: 0, width: 1280, height: 820, background: true, pid: None },
            WindowInfo { id: "0x2".into(), app: "Firefox".into(), title: "Docs".into(), x: 10, y: 20, width: 1000, height: 700, background: false, pid: None },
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

    #[test]
    fn sessions_are_isolated_per_lease() {
        let computers = Computers::default();
        let make_entry = |id: &str, lease_id: &str, channel_id: &str| {
            Arc::new(SessionEntry {
                id: id.to_owned(),
                lease_id: lease_id.to_owned(),
                channel_id: channel_id.to_owned(),
                handle: "lead".to_owned(),
                started_at: 1,
                background: true,
                meta: Mutex::new(SessionMeta {
                    app: "TestApp".to_owned(),
                    title: id.to_owned(),
                    width: 800,
                    height: 600,
                    last_frame: None,
                }),
                backend: Mutex::new(Backend::Dummy),
                cancel: Arc::new(Notify::new()),
                watch: Arc::new(Notify::new()),
                task: Mutex::new(None),
            })
        };
        {
            let mut state = held(&computers.inner.state);
            state.sessions.insert("s-a".to_owned(), make_entry("s-a", "lease-a", "ch-a"));
            state.sessions.insert("s-b".to_owned(), make_entry("s-b", "lease-b", "ch-b"));
        }

        let a_list = computers.list_for_lease("lease-a");
        assert_eq!(a_list.iter().map(|s| s.id.as_str()).collect::<Vec<_>>(), vec!["s-a"]);
        assert!(computers.require_session("lease-a", "s-a").is_ok());
        assert!(computers.require_session("lease-a", "s-b").is_err());
        assert!(computers.close_session("lease-a", "s-b").is_err());
        // `s-b` must still be alive after cross-lease close attempt.
        assert!(computers.require_session("lease-b", "s-b").is_ok());
        assert!(computers.close_session("lease-b", "s-b").is_ok());
        assert!(computers.require_session("lease-b", "s-b").is_err());
    }

    #[test]
    fn mac_keycodes_cover_letters_digits_punctuation_and_named_keys() {
        assert_eq!(mac_keycode("Return"), Some((36, false)));
        assert_eq!(mac_keycode("Delete"), Some((117, false)));
        assert_eq!(mac_keycode("k"), Some((40, false)));
        assert_eq!(mac_keycode("K"), Some((40, true)));
        assert_eq!(mac_keycode("c"), Some((8, false)));
        assert_eq!(mac_keycode("0"), Some((29, false)));
        assert_eq!(mac_keycode("f12"), Some((111, false)));
        assert_eq!(mac_keycode("UnknownKeyName"), None);
    }

    #[test]
    fn win_key_and_scroll_mappings_handle_modifiers_and_wheel_delta() {
        assert_eq!(win_vk("Delete"), Some((0x2E, true, false)));
        assert_eq!(win_vk("k"), Some((0x4B, false, false)));
        assert_eq!(win_vk("K"), Some((0x4B, false, true)));
        assert_eq!(win_vk("F5"), Some((0x74, false, false)));
        assert_eq!(win_modifier_vk("ctrl"), Some((0x11, false)));
        assert_eq!(win_modifier_vk("alt"), Some((0x12, false)));
        assert_eq!(win_modifier_vk("logo"), Some((0x5B, true)));
        // Vertical scroll down (+delta_y) produces negative WHEEL_DELTA multiples.
        assert_eq!(win_wheel_delta(0, true), 0);
        assert_eq!(win_wheel_delta(1, true), -120);
        assert_eq!(win_wheel_delta(300, true), -360);
        assert_eq!(win_wheel_delta(-200, true), 240);
        // Horizontal scroll right (+delta_x) produces positive WHEEL_DELTA multiples.
        assert_eq!(win_wheel_delta(200, false), 240);
        assert_eq!(win_wheel_delta(-100, false), -120);
        // Key-up lParam sets repeat count + transition/previous state bits.
        let up = win_key_lparam(0x1E, false, true, true) as usize;
        assert_eq!(up & 0xffff, 1);
        assert_ne!(up & (1 << 29), 0);
        assert_ne!(up & (1 << 30), 0);
        assert_ne!(up & (1 << 31), 0);
    }

    #[cfg(unix)]
    #[test]
    fn kill_process_group_terminates_grandchild_processes() {
        use std::io::Read;
        use std::os::unix::process::CommandExt;

        let mut child = Command::new("sh")
            .process_group(0)
            .args(["-c", "sleep 60 & echo $!; wait"])
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .unwrap();
        let mut stdout = child.stdout.take().unwrap();
        let mut buf = [0u8; 32];
        let mut line = String::new();
        while !line.contains('\n') {
            let n = stdout.read(&mut buf).unwrap();
            if n == 0 {
                break;
            }
            line.push_str(&String::from_utf8_lossy(&buf[..n]));
        }
        let grandchild: libc::pid_t = line.trim().parse().expect("grandchild pid");
        assert_eq!(unsafe { libc::kill(grandchild, 0) }, 0, "grandchild should be alive before cleanup");

        kill_process_group(&mut child);

        // Once the grandchild exits, the kernel closes its inherited stdout fd even in container PID
        // namespaces where PID 1 leaves reparented children as zombies.
        let mut tail = Vec::new();
        let _ = stdout.read_to_end(&mut tail);

        let is_dead = |pid: libc::pid_t| -> bool {
            if unsafe { libc::kill(pid, 0) } != 0 {
                return true;
            }
            #[cfg(target_os = "linux")]
            if let Ok(status) = std::fs::read_to_string(format!("/proc/{pid}/status")) {
                return status.lines().any(|line| line.starts_with("State:") && line.contains('Z'));
            }
            false
        };
        let deadline = Instant::now() + Duration::from_secs(2);
        while Instant::now() < deadline {
            if is_dead(grandchild) {
                break;
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        assert!(is_dead(grandchild), "grandchild process {grandchild} survived process-group cleanup");
    }
}
