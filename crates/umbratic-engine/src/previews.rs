//! Ahead-of-time preview thumbnails for artifacts and Claude account pages.
//!
//! Previews are stored beside each artifact as `.preview-light.<ext>` or `.preview-dark.<ext>` and reused while newer
//! than the artifact file. At most two renders run at once, concurrent requests for the same file and theme share one
//! render, and failures are remembered until the file changes or the engine restarts.

use std::collections::HashMap;
use std::future::Future;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use futures_util::{SinkExt, StreamExt};
use serde_json::{json, Value};
use tokio::io::{AsyncBufReadExt, BufReader};
use tokio::net::TcpStream;
use tokio::sync::Semaphore;
use tokio_tungstenite::tungstenite::Message as WsMessage;
use tokio_tungstenite::{MaybeTlsStream, WebSocketStream};

use crate::artifacts::{b64_decode, data_url, modified_nanos, write_atomic, Inflight};
use crate::model::{Artifact, Browser, ClaudeArtifact, Theme};
use crate::providers::{browser_program, chromium_in, playwright_browsers};

const PREVIEW_PREFIX: &str = ".preview-";
const WINDOW_WIDTH: u32 = 1280;
const WINDOW_HEIGHT: u32 = 800;
const OUT_WIDTH: u32 = 640;
const OUT_HEIGHT: u32 = 400;
const MAX_CONCURRENT: usize = 2;
const MAX_CLAUDE_WARM: usize = 12;
const RENDER_LIMIT: Duration = Duration::from_secs(15);
const CDP_START_LIMIT: Duration = Duration::from_secs(5);
const CDP_LOAD_LIMIT: Duration = Duration::from_secs(4);
const CDP_CMD_LIMIT: Duration = Duration::from_secs(8);
const BROWSER_IDLE_TIMEOUT: Duration = Duration::from_secs(30);
const PREVIEW_EXTS: [(&str, &str); 4] = [("png", "image/png"), ("jpg", "image/jpeg"), ("webp", "image/webp"), ("gif", "image/gif")];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct FileStamp {
    size: u64,
    modified_nanos: u128,
}

impl FileStamp {
    fn of(path: &Path) -> Option<Self> {
        let meta = std::fs::metadata(path).ok()?;
        Some(Self { size: meta.len(), modified_nanos: modified_nanos(&meta) })
    }
}

type RenderPayload = Arc<(Vec<u8>, &'static str)>;

fn kill_child_group(child: &mut tokio::process::Child) {
    #[cfg(unix)]
    if let Some(pid) = child.id() {
        // SAFETY: the child leads its own process group created by `plain_command`.
        unsafe { libc::kill(-(pid as libc::pid_t), libc::SIGKILL) };
    }
    let _ = child.start_kill();
}

/// Manages a small pool of persistent headless Chromium CDP processes for fast batch preview rendering.
#[derive(Default)]
struct BrowserPool {
    idle: Arc<tokio::sync::Mutex<Vec<PooledBrowser>>>,
    reaper_running: Arc<AtomicBool>,
}

impl BrowserPool {
    async fn render(&self, browser_path: &Path, source: &Path, dark: bool) -> Option<(Vec<u8>, &'static str)> {
        let mut browser = match self.take(browser_path).await {
            Some(b) => b,
            None => PooledBrowser::spawn(browser_path).await?,
        };
        let bytes = browser.capture(source, dark).await?;
        browser.last_used = Instant::now();
        self.put_back(browser).await;
        Some((bytes, "image/png"))
    }

    async fn take(&self, browser_path: &Path) -> Option<PooledBrowser> {
        let mut idle = self.idle.lock().await;
        while let Some(browser) = idle.pop() {
            if browser.path == browser_path && browser.last_used.elapsed() < BROWSER_IDLE_TIMEOUT {
                return Some(browser);
            }
        }
        None
    }

    async fn put_back(&self, browser: PooledBrowser) {
        {
            let mut idle = self.idle.lock().await;
            if idle.len() >= MAX_CONCURRENT {
                return;
            }
            idle.push(browser);
        }
        if !self.reaper_running.swap(true, Ordering::AcqRel) {
            tokio::spawn(reap_idle_browsers(self.idle.clone(), self.reaper_running.clone()));
        }
    }
}

async fn reap_idle_browsers(idle: Arc<tokio::sync::Mutex<Vec<PooledBrowser>>>, running: Arc<AtomicBool>) {
    loop {
        tokio::time::sleep(Duration::from_secs(10)).await;
        let mut guard = idle.lock().await;
        guard.retain(|b| b.last_used.elapsed() < BROWSER_IDLE_TIMEOUT);
        if guard.is_empty() {
            running.store(false, Ordering::Release);
            break;
        }
    }
}

struct PooledBrowser {
    path: PathBuf,
    _scratch: ScratchDir,
    child: tokio::process::Child,
    ws: WebSocketStream<MaybeTlsStream<TcpStream>>,
    session_id: String,
    last_source: Option<(PathBuf, Option<FileStamp>)>,
    last_dark: Option<bool>,
    next_id: u64,
    last_used: Instant,
}

impl Drop for PooledBrowser {
    fn drop(&mut self) {
        kill_child_group(&mut self.child);
    }
}

impl PooledBrowser {
    async fn spawn(browser: &Path) -> Option<Self> {
        let scratch = ScratchDir::new()?;
        let profile = scratch.path().join("profile");
        let _ = std::fs::create_dir_all(&profile);

        let mut command = crate::providers::plain_command(browser);
        command
            .args([
                "--headless",
                "--remote-debugging-port=0",
                "--hide-scrollbars",
                "--force-device-scale-factor=1",
                &format!("--window-size={WINDOW_WIDTH},{WINDOW_HEIGHT}"),
                "--no-first-run",
                "--no-default-browser-check",
                "--disable-extensions",
                "--disable-sync",
                "--mute-audio",
                &format!("--user-data-dir={}", profile.display()),
            ])
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::piped());

        let mut child = command.spawn().ok()?;
        let stderr = child.stderr.take()?;
        let ws_url = tokio::time::timeout(CDP_START_LIMIT, read_devtools_ws_url(stderr)).await.ok().flatten();

        let Some(ws_url) = ws_url else {
            kill_child_group(&mut child);
            let _ = child.kill().await;
            return None;
        };
        let Ok(Ok((ws, _))) = tokio::time::timeout(CDP_START_LIMIT, tokio_tungstenite::connect_async(&ws_url)).await else {
            kill_child_group(&mut child);
            let _ = child.kill().await;
            return None;
        };

        let mut pooled = Self {
            path: browser.to_path_buf(),
            _scratch: scratch,
            child,
            ws,
            session_id: String::new(),
            last_source: None,
            last_dark: None,
            next_id: 1,
            last_used: Instant::now(),
        };
        let context_id = pooled.send_cmd(None, "Target.createBrowserContext", json!({})).await?.get("browserContextId")?.as_str()?.to_owned();
        let target_id = pooled
            .send_cmd(
                None,
                "Target.createTarget",
                json!({ "url": "about:blank", "width": WINDOW_WIDTH, "height": WINDOW_HEIGHT, "browserContextId": context_id }),
            )
            .await?
            .get("targetId")?
            .as_str()?
            .to_owned();
        let sid =
            pooled.send_cmd(None, "Target.attachToTarget", json!({ "targetId": target_id, "flatten": true })).await?.get("sessionId")?.as_str()?.to_owned();
        pooled.send_cmd(Some(&sid), "Page.enable", json!({})).await?;
        pooled
            .send_cmd(
                Some(&sid),
                "Emulation.setDeviceMetricsOverride",
                json!({ "width": WINDOW_WIDTH, "height": WINDOW_HEIGHT, "deviceScaleFactor": 1, "mobile": false }),
            )
            .await?;
        pooled.session_id = sid;
        Some(pooled)
    }

    async fn send_cdp(&mut self, session_id: Option<&str>, method: &str, params: Value) -> Option<u64> {
        let id = self.next_id;
        self.next_id += 1;
        let mut msg = json!({ "id": id, "method": method, "params": params });
        if let Some(sid) = session_id {
            msg["sessionId"] = Value::String(sid.to_owned());
        }
        let text = serde_json::to_string(&msg).ok()?;
        tokio::time::timeout(CDP_CMD_LIMIT, self.ws.send(WsMessage::Text(text.into()))).await.ok()?.ok()?;
        Some(id)
    }

    async fn send_cmd(&mut self, session_id: Option<&str>, method: &str, params: Value) -> Option<Value> {
        let id = self.send_cdp(session_id, method, params).await?;
        tokio::time::timeout(CDP_CMD_LIMIT, async {
            while let Some(Ok(frame)) = self.ws.next().await {
                let WsMessage::Text(body) = frame else { continue };
                let Ok(value) = serde_json::from_str::<Value>(&body) else { continue };
                if value.get("id").and_then(Value::as_u64) == Some(id) {
                    return value.get("error").is_none().then(|| value.get("result").cloned().unwrap_or(Value::Null));
                }
            }
            None
        })
        .await
        .ok()
        .flatten()
    }

    async fn navigate_and_wait_load(&mut self, url: &str) -> bool {
        let sid = self.session_id.clone();
        let Some(id) = self.send_cdp(Some(&sid), "Page.navigate", json!({ "url": url })).await else { return false };
        let (mut got_reply, mut got_load) = (false, false);
        let fut = wait_for_cdp_load(&mut self.ws, id, &self.session_id, &mut got_reply, &mut got_load);
        tokio::time::timeout(CDP_LOAD_LIMIT, fut).await.unwrap_or(got_reply)
    }

    async fn capture(&mut self, source: &Path, dark: bool) -> Option<Vec<u8>> {
        let sid = self.session_id.clone();
        if self.last_dark != Some(dark) {
            self.send_cmd(
                Some(&sid),
                "Emulation.setEmulatedMedia",
                json!({ "features": [{ "name": "prefers-color-scheme", "value": if dark { "dark" } else { "light" } }] }),
            )
            .await?;
            self.last_dark = Some(dark);
        }
        let source_key = (source.to_path_buf(), FileStamp::of(source));
        if self.last_source.as_ref() != Some(&source_key) {
            if !self.navigate_and_wait_load(&file_url(source)).await {
                self.last_source = None;
                return None;
            }
            self.wait_for_paint(&sid).await;
            self.last_source = Some(source_key);
        }
        let shot = self
            .send_cmd(
                Some(&sid),
                "Page.captureScreenshot",
                json!({ "format": "png", "clip": { "x": 0, "y": 0, "width": WINDOW_WIDTH, "height": WINDOW_HEIGHT, "scale": 0.5 } }),
            )
            .await?;
        let bytes = b64_decode(shot.get("data")?.as_str()?)?;
        (!bytes.is_empty()).then_some(bytes)
    }

    async fn wait_for_paint(&mut self, sid: &str) {
        let script = r#"Promise.race([(async()=>{if(document.fonts&&document.fonts.ready){try{await document.fonts.ready}catch{}}const imgs=Array.from(document.images||[]);for(const img of imgs){if(img.loading==='lazy'){const r=img.getBoundingClientRect();if(r.top<window.innerHeight&&r.bottom>0&&r.left<window.innerWidth&&r.right>0)img.loading='eager'}}await Promise.all(imgs.map(img=>{const r=img.getBoundingClientRect();if(r.top>=window.innerHeight||r.bottom<=0||r.left>=window.innerWidth||r.right<=0)return Promise.resolve();if(img.complete)return img.naturalWidth>0&&img.decode?img.decode().catch(()=>{}):Promise.resolve();return new Promise(res=>{img.addEventListener('load',()=>(img.decode?img.decode().catch(()=>{}).finally(res):res()),{once:true});img.addEventListener('error',res,{once:true})})}));await new Promise(r=>requestAnimationFrame(()=>requestAnimationFrame(r)))})(),new Promise(r=>setTimeout(r,2500))])"#;
        let _ = self.send_cmd(Some(sid), "Runtime.evaluate", json!({ "expression": script, "awaitPromise": true, "returnByValue": true })).await;
    }
}

async fn read_devtools_ws_url(stderr: tokio::process::ChildStderr) -> Option<String> {
    let mut lines = BufReader::new(stderr).lines();
    while let Ok(Some(line)) = lines.next_line().await {
        if let Some(url) = line.split_once("DevTools listening on ").map(|(_, a)| a.trim()).filter(|u| u.starts_with("ws://127.0.0.1:")) {
            return Some(url.to_owned());
        }
    }
    None
}

async fn wait_for_cdp_load(ws: &mut WebSocketStream<MaybeTlsStream<TcpStream>>, id: u64, session_id: &str, got_reply: &mut bool, got_load: &mut bool) -> bool {
    while let Some(Ok(frame)) = ws.next().await {
        let WsMessage::Text(body) = frame else { continue };
        let Ok(value) = serde_json::from_str::<Value>(&body) else { continue };
        if value.get("id").and_then(Value::as_u64) == Some(id) {
            if value.get("error").is_some() {
                return false;
            }
            *got_reply = true;
        } else if value.get("method").and_then(Value::as_str) == Some("Page.loadEventFired")
            && value.get("sessionId").and_then(Value::as_str) == Some(session_id)
        {
            *got_load = true;
        }
        if *got_reply && *got_load {
            return true;
        }
    }
    false
}

/// Manages concurrent rendering, deduplication, and failure caching for artifact previews.
pub struct Previews {
    limit: Arc<Semaphore>,
    inflight: Inflight<(PathBuf, bool), Option<RenderPayload>>,
    failed: Mutex<HashMap<(PathBuf, bool), FileStamp>>,
    pool: Arc<BrowserPool>,
}

impl Default for Previews {
    fn default() -> Self {
        Self::new()
    }
}

impl Previews {
    pub fn new() -> Self {
        Self {
            limit: Arc::new(Semaphore::new(MAX_CONCURRENT)),
            inflight: Inflight::default(),
            failed: Mutex::new(HashMap::new()),
            pool: Arc::new(BrowserPool::default()),
        }
    }

    pub async fn render(&self, data_dir: &Path, source: &Path, dark: bool) -> Option<String> {
        let (bytes, mime) = self.render_bytes(data_dir, source, dark).await?;
        Some(data_url(mime, &bytes))
    }

    pub async fn render_bytes(&self, data_dir: &Path, source: &Path, dark: bool) -> Option<(Vec<u8>, &'static str)> {
        let (data_dir, pool) = (data_dir.to_path_buf(), self.pool.clone());
        self.render_bytes_with(source, dark, move |path, is_dark| {
            let (data_dir, path, pool) = (data_dir.clone(), path.to_path_buf(), pool.clone());
            async move { render_source(&pool, &data_dir, &path, is_dark).await }
        })
        .await
    }

    #[cfg(test)]
    async fn render_with<F, Fut>(&self, source: &Path, dark: bool, renderer: F) -> Option<String>
    where
        F: FnOnce(&Path, bool) -> Fut,
        Fut: Future<Output = Option<(Vec<u8>, &'static str)>>,
    {
        let (bytes, mime) = self.render_bytes_with(source, dark, renderer).await?;
        Some(data_url(mime, &bytes))
    }

    async fn render_bytes_with<F, Fut>(&self, source: &Path, dark: bool, renderer: F) -> Option<(Vec<u8>, &'static str)>
    where
        F: FnOnce(&Path, bool) -> Fut,
        Fut: Future<Output = Option<(Vec<u8>, &'static str)>>,
    {
        if !supported(source) {
            return None;
        }
        let stamp = FileStamp::of(source)?;
        let cache_src = source.to_path_buf();
        if let Ok(Some(cached)) = tokio::task::spawn_blocking(move || read_cached_bytes(&cache_src, dark, stamp)).await {
            return Some(cached);
        }
        let key = (std::fs::canonicalize(source).unwrap_or_else(|_| source.to_path_buf()), dark);
        if self.failed.lock().unwrap_or_else(std::sync::PoisonError::into_inner).get(&key) == Some(&stamp) {
            return None;
        }

        let result = self
            .inflight
            .run(
                key.clone(),
                || None,
                || async {
                    let cache_src = source.to_path_buf();
                    if let Ok(Some(cached)) = tokio::task::spawn_blocking(move || read_cached_bytes(&cache_src, dark, stamp)).await {
                        return Some(Arc::new(cached));
                    }
                    let _permit = self.limit.clone().acquire_owned().await.ok()?;
                    match renderer(source, dark).await {
                        Some((bytes, mime)) => {
                            let (write_src, write_bytes) = (source.to_path_buf(), bytes.clone());
                            let _ = tokio::task::spawn_blocking(move || write_cached(&write_src, dark, &write_bytes, mime)).await;
                            Some(Arc::new((bytes, mime)))
                        }
                        None => {
                            self.failed.lock().unwrap_or_else(std::sync::PoisonError::into_inner).insert(key, stamp);
                            None
                        }
                    }
                },
            )
            .await;
        result.map(|payload| (*payload).clone())
    }
}

pub fn themes_for(theme: Theme) -> &'static [bool] {
    match theme {
        Theme::Light => &[false],
        Theme::Dark => &[true],
        Theme::System => &[false, true],
    }
}

pub fn clear(folder: &Path) {
    let Ok(entries) = std::fs::read_dir(folder) else { return };
    for entry in entries.flatten() {
        if entry.file_name().to_string_lossy().starts_with(PREVIEW_PREFIX) {
            let _ = std::fs::remove_file(entry.path());
        }
    }
}

pub fn warm_file(previews: Arc<Previews>, data_dir: PathBuf, path: PathBuf, themes: Vec<bool>) {
    tokio::spawn(async move {
        for dark in themes {
            let _ = previews.render(&data_dir, &path, dark).await;
        }
    });
}

pub fn warm_project(previews: Arc<Previews>, data_dir: PathBuf, items: Vec<Artifact>, themes: Vec<bool>) {
    tokio::spawn(async move {
        let mut todo = Vec::new();
        for &dark in &themes {
            for item in &items {
                let path = PathBuf::from(&item.path);
                if supported(&path) && FileStamp::of(&path).is_some_and(|s| find_fresh_cache(&path, dark, s).is_none()) {
                    todo.push((path, dark));
                }
            }
        }
        let (previews, data_dir) = (&previews, &data_dir);
        futures_util::stream::iter(todo)
            .for_each_concurrent(MAX_CONCURRENT, |(path, dark)| async move {
                let _ = previews.render_bytes(data_dir, &path, dark).await;
            })
            .await;
    });
}

pub fn newest_pages(items: Vec<ClaudeArtifact>) -> Vec<ClaudeArtifact> {
    let mut pages: Vec<ClaudeArtifact> = items.into_iter().filter(|item| item.page).collect();
    pages.sort_by(|a, b| b.updated_at.cmp(&a.updated_at));
    pages.truncate(MAX_CLAUDE_WARM);
    pages
}

pub fn warm_claude<F, Fut>(previews: Arc<Previews>, data_dir: PathBuf, items: Vec<ClaudeArtifact>, themes: Vec<bool>, read: F)
where
    F: Fn(String, String) -> Fut + Send + Sync + 'static,
    Fut: Future<Output = Result<PathBuf, String>> + Send + 'static,
{
    tokio::spawn(async move {
        let mut todo = newest_pages(items);
        todo.retain(|item| !crate::artifacts::claude_has_version(&data_dir, &item.url, &item.updated_at));
        let stopped = AtomicBool::new(false);
        let (previews, data_dir, themes, read, stopped) = (&previews, &data_dir, &themes, &read, &stopped);
        futures_util::stream::iter(todo)
            .for_each_concurrent(MAX_CONCURRENT, |item| async move {
                if stopped.load(Ordering::Acquire) {
                    return;
                }
                let file = match read(item.url.clone(), item.updated_at).await {
                    Ok(file) => file,
                    Err(error) => {
                        crate::log_debug!("previews", "claude artifact prefetch failed for {}: {error}", item.url);
                        if crate::artifacts::is_claude_unreachable(&error) {
                            stopped.store(true, Ordering::Release);
                        }
                        return;
                    }
                };
                for &dark in themes {
                    let _ = previews.render(data_dir, &file, dark).await;
                }
            })
            .await;
    });
}

pub fn find_browser() -> Option<PathBuf> {
    browser_program(Browser::Chrome).or_else(|| browser_program(Browser::Edge)).or_else(|| chromium_in(&playwright_browsers()))
}

fn extension_of(path: &Path) -> Option<String> {
    Some(path.extension()?.to_str()?.to_ascii_lowercase())
}

fn supported(path: &Path) -> bool {
    extension_of(path).is_some_and(|ext| matches!(ext.as_str(), "html" | "htm" | "svg" | "png" | "jpg" | "jpeg" | "gif" | "webp" | "pdf"))
}

fn cache_path(source: &Path, dark: bool, ext: &str) -> PathBuf {
    source.parent().unwrap_or_else(|| Path::new(".")).join(format!("{PREVIEW_PREFIX}{}.{ext}", if dark { "dark" } else { "light" }))
}

fn find_fresh_cache(source: &Path, dark: bool, source_stamp: FileStamp) -> Option<(PathBuf, &'static str)> {
    PREVIEW_EXTS.into_iter().find_map(|(ext, mime)| {
        let candidate = cache_path(source, dark, ext);
        FileStamp::of(&candidate).filter(|s| s.modified_nanos >= source_stamp.modified_nanos).map(|_| (candidate, mime))
    })
}

fn read_cached_bytes(source: &Path, dark: bool, source_stamp: FileStamp) -> Option<(Vec<u8>, &'static str)> {
    let (path, mime) = find_fresh_cache(source, dark, source_stamp)?;
    let bytes = std::fs::read(&path).ok()?;
    (!bytes.is_empty()).then_some((bytes, mime))
}

fn write_cached(source: &Path, dark: bool, bytes: &[u8], mime: &str) {
    let ext = PREVIEW_EXTS.iter().find(|(_, m)| *m == mime).map_or("png", |(e, _)| *e);
    let _ = write_atomic(&cache_path(source, dark, ext), bytes);
}

fn decode_data_url(url: &str) -> Option<(Vec<u8>, &'static str)> {
    let (header, data) = url.strip_prefix("data:")?.split_once(";base64,")?;
    let (_, mime) = PREVIEW_EXTS.iter().find(|(_, m)| *m == header)?;
    Some((b64_decode(data)?, *mime))
}

async fn render_source(pool: &BrowserPool, data_dir: &Path, source: &Path, dark: bool) -> Option<(Vec<u8>, &'static str)> {
    let ext = extension_of(source)?;
    match ext.as_str() {
        "html" | "htm" | "svg" => {
            if let Some(browser) = find_browser() {
                if let Some(rendered) = Box::pin(pool.render(&browser, source, dark)).await {
                    return Some(rendered);
                }
                Box::pin(render_browser(&browser, source, dark)).await
            } else if cfg!(target_os = "macos") {
                render_qlmanage(source).await
            } else {
                crate::log_debug!("previews", "no browser available to preview {}", source.display());
                None
            }
        }
        "png" | "jpg" | "jpeg" | "gif" | "webp" => {
            let source = source.to_path_buf();
            let mime = match ext.as_str() {
                "png" => "image/png",
                "jpg" | "jpeg" => "image/jpeg",
                "gif" => "image/gif",
                _ => "image/webp",
            };
            tokio::task::spawn_blocking(move || {
                let bytes = std::fs::read(&source).ok()?;
                Some(crate::images::thumbnail(&bytes, mime, OUT_WIDTH).unwrap_or((bytes, mime)))
            })
            .await
            .ok()
            .flatten()
        }
        "pdf" => {
            let size = std::fs::metadata(source).ok()?.len();
            match crate::documents::page(crate::documents::Kind::Pdf, source, size, &data_dir.join("documents"), (0, OUT_WIDTH)).await {
                Ok(page) => decode_data_url(&page.url),
                Err(error) => {
                    crate::log_debug!("previews", "pdf preview failed for {}: {error}", source.display());
                    None
                }
            }
        }
        _ => None,
    }
}

fn file_url(path: &Path) -> String {
    url_of(&std::fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf()).to_string_lossy())
}

fn url_of(path: &str) -> String {
    let text = match path.strip_prefix(r"\\?\UNC\") {
        Some(shared) => format!("//{shared}"),
        None => path.strip_prefix(r"\\?\").unwrap_or(path).to_owned(),
    }
    .replace('\\', "/");
    let mut url = String::from(if text.starts_with("//") {
        "file:"
    } else if text.starts_with('/') {
        "file://"
    } else {
        "file:///"
    });
    for byte in text.bytes() {
        if byte.is_ascii_alphanumeric() || b"/-_.~:".contains(&byte) {
            url.push(byte as char);
        } else {
            url.push_str(&format!("%{byte:02X}"));
        }
    }
    url
}

fn browser_args(screenshot: &Path, user_data_dir: &Path, source: &Path, dark: bool) -> Vec<String> {
    vec![
        "--headless".to_owned(),
        format!("--screenshot={}", screenshot.display()),
        format!("--window-size={WINDOW_WIDTH},{WINDOW_HEIGHT}"),
        "--hide-scrollbars".to_owned(),
        "--force-device-scale-factor=1".to_owned(),
        "--virtual-time-budget=4000".to_owned(),
        "--run-all-compositor-stages-before-draw".to_owned(),
        "--no-first-run".to_owned(),
        "--no-default-browser-check".to_owned(),
        "--disable-extensions".to_owned(),
        "--disable-sync".to_owned(),
        "--mute-audio".to_owned(),
        format!("--blink-settings=preferredColorScheme={}", if dark { "0" } else { "1" }),
        format!("--user-data-dir={}", user_data_dir.display()),
        file_url(source),
    ]
}

struct ScratchDir {
    parent: PathBuf,
    path: PathBuf,
}

impl ScratchDir {
    fn new() -> Option<Self> {
        let parent = std::env::temp_dir();
        let path = parent.join(format!("umbratic-preview-{}", crate::store::random_id(8)));
        std::fs::create_dir_all(&path).ok()?;
        Some(Self { parent, path })
    }

    fn path(&self) -> &Path {
        &self.path
    }
}

impl Drop for ScratchDir {
    fn drop(&mut self) {
        crate::store::remove_own_folder(&self.parent, &self.path);
    }
}

pub async fn render_browser(browser: &Path, source: &Path, dark: bool) -> Option<(Vec<u8>, &'static str)> {
    let scratch = ScratchDir::new()?;
    let (screenshot, profile) = (scratch.path().join("preview.png"), scratch.path().join("profile"));
    let _ = std::fs::create_dir_all(&profile);

    let mut command = crate::providers::plain_command(browser);
    command.args(browser_args(&screenshot, &profile, source, dark));
    let mut child = command.spawn().map_err(|e| crate::log_debug!("previews", "preview browser failed to start for {}: {e}", source.display())).ok()?;
    let status = match tokio::time::timeout(RENDER_LIMIT, child.wait()).await {
        Ok(Ok(status)) => status,
        Ok(Err(error)) => {
            crate::log_debug!("previews", "preview browser wait failed for {}: {error}", source.display());
            return None;
        }
        Err(_) => {
            kill_child_group(&mut child);
            let _ = child.kill().await;
            crate::log_debug!("previews", "preview browser timed out for {}", source.display());
            return None;
        }
    };
    if !status.success() {
        crate::log_debug!("previews", "preview browser exited with {status} for {}", source.display());
        return None;
    }
    let raw = std::fs::read(&screenshot).ok()?;
    let scaled = tokio::task::spawn_blocking(move || crate::images::scale_png(&raw, OUT_WIDTH, OUT_HEIGHT, false)).await.ok().flatten()?;
    Some((scaled, "image/png"))
}

#[cfg(target_os = "macos")]
async fn render_qlmanage(source: &Path) -> Option<(Vec<u8>, &'static str)> {
    let scratch = ScratchDir::new()?;
    let mut command = crate::providers::plain_command(Path::new("/usr/bin/qlmanage"));
    command.args(["-t", "-s", "1280", "-o"]).arg(scratch.path()).arg(source);
    let mut child = command.spawn().ok()?;
    let Ok(Ok(status)) = tokio::time::timeout(RENDER_LIMIT, child.wait()).await else {
        let _ = child.kill().await;
        crate::log_debug!("previews", "qlmanage preview failed or timed out for {}", source.display());
        return None;
    };
    if !status.success() {
        return None;
    }
    let out = scratch.path().join(format!("{}.png", source.file_name()?.to_string_lossy()));
    let raw = std::fs::read(&out).ok()?;
    let scaled = tokio::task::spawn_blocking(move || crate::images::scale_png(&raw, OUT_WIDTH, OUT_HEIGHT, true)).await.ok().flatten()?;
    Some((scaled, "image/png"))
}

#[cfg(not(target_os = "macos"))]
async fn render_qlmanage(_source: &Path) -> Option<(Vec<u8>, &'static str)> {
    None
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::AtomicUsize;

    #[test]
    fn a_page_is_addressed_by_its_path_on_every_system() {
        for (input, expected) in [
            ("/home/me/a page.html", "file:///home/me/a%20page.html"),
            (r"\\?\C:\Users\me\page.html", "file:///C:/Users/me/page.html"),
            (r"\\?\UNC\server\share\page.html", "file://server/share/page.html"),
        ] {
            assert_eq!(url_of(input), expected);
        }
    }

    #[tokio::test]
    async fn kept_reused_remade_removed_and_refused_by_holds() {
        let scratch = tempfile::tempdir().unwrap();
        let (data, work) = (scratch.path().join("data"), scratch.path().join("work"));
        std::fs::create_dir_all(&work).unwrap();
        let src = work.join("page.html");
        std::fs::write(&src, "<h1>One</h1>").unwrap();
        let within = [work.clone()];
        let saved = crate::artifacts::save(&data, ("p1", "c1", None), ("Page", None), &src, &within).unwrap();
        let artifact_path = PathBuf::from(&saved.path);
        let folder = artifact_path.parent().unwrap().to_path_buf();

        let previews = Previews::new();
        let calls = Arc::new(AtomicUsize::new(0));
        let make = |calls: Arc<AtomicUsize>, byte: u8| {
            move |_path: &Path, _dark: bool| async move {
                calls.fetch_add(1, Ordering::SeqCst);
                Some((vec![byte; 8], "image/png"))
            }
        };

        let first = previews.render_with(&artifact_path, false, make(calls.clone(), 1)).await.unwrap();
        assert!(first.starts_with("data:image/png;base64,"));
        assert_eq!(calls.load(Ordering::SeqCst), 1);

        let preview_file = folder.join(".preview-light.png");
        assert!(preview_file.is_file());
        assert!(!crate::artifacts::holds(&data, &preview_file), "holds must refuse .preview-* files");
        assert_eq!(crate::artifacts::list(&data, "p1").len(), 1);

        let second = previews.render_with(&artifact_path, false, make(calls.clone(), 2)).await.unwrap();
        assert_eq!(first, second);
        assert_eq!(calls.load(Ordering::SeqCst), 1);

        std::thread::sleep(Duration::from_millis(20));
        std::fs::write(&src, "<h1>Two</h1>").unwrap();
        let updated = crate::artifacts::save(&data, ("p1", "c1", None), ("Page", Some(&saved.id)), &src, &within).unwrap();
        assert!(!preview_file.exists(), "saving a new version removes old previews");

        let third = previews.render_with(Path::new(&updated.path), false, make(calls.clone(), 3)).await.unwrap();
        assert_ne!(first, third);
        assert_eq!(calls.load(Ordering::SeqCst), 2);

        crate::artifacts::remove(&data, "p1", &saved.id).unwrap();
        assert!(!preview_file.exists());
    }

    #[tokio::test]
    async fn two_concurrent_requests_render_once() {
        let scratch = tempfile::tempdir().unwrap();
        let file = scratch.path().join("page.html");
        std::fs::write(&file, "<h1>Hi</h1>").unwrap();

        let previews = Arc::new(Previews::new());
        let calls = Arc::new(AtomicUsize::new(0));
        let (p1, p2, f1, f2, c1, c2) = (previews.clone(), previews.clone(), file.clone(), file.clone(), calls.clone(), calls.clone());

        let t1 = tokio::spawn(async move {
            p1.render_with(&f1, true, move |_path, _dark| async move {
                c1.fetch_add(1, Ordering::SeqCst);
                tokio::time::sleep(Duration::from_millis(60)).await;
                Some((vec![7u8; 4], "image/png"))
            })
            .await
        });
        let t2 = tokio::spawn(async move {
            p2.render_with(&f2, true, move |_path, _dark| async move {
                c2.fetch_add(1, Ordering::SeqCst);
                tokio::time::sleep(Duration::from_millis(60)).await;
                Some((vec![9u8; 4], "image/png"))
            })
            .await
        });

        let (r1, r2) = (t1.await.unwrap(), t2.await.unwrap());
        assert!(r1.is_some());
        assert_eq!(r1, r2);
        assert_eq!(calls.load(Ordering::SeqCst), 1);
    }

    #[test]
    fn only_the_newest_pages_of_the_claude_account_are_read_ahead() {
        let item = |day: usize, page| ClaudeArtifact {
            title: String::new(),
            url: format!("u{day}"),
            updated_at: format!("2026-12-{day:02}T00:00:00Z"),
            page,
            kind: String::new(),
        };
        let newest = newest_pages((1..=20).map(|day| item(day, day != 20)).collect());
        assert_eq!(newest.len(), MAX_CLAUDE_WARM);
        assert_eq!((newest[0].url.as_str(), newest[11].url.as_str()), ("u19", "u8"));
    }

    #[tokio::test]
    async fn whole_page_does_not_reuse_plain_page_preview() {
        let scratch = tempfile::tempdir().unwrap();
        let folder = scratch.path().join("artifact");
        std::fs::create_dir_all(&folder).unwrap();
        let plain = folder.join("v1.html");
        std::fs::write(&plain, "<link rel=\"stylesheet\" href=\"site.css\"><h1>Hi</h1>").unwrap();

        let previews = Previews::new();
        let calls = Arc::new(AtomicUsize::new(0));
        let make = |calls: Arc<AtomicUsize>, byte: u8| {
            move |_path: &Path, _dark: bool| async move {
                calls.fetch_add(1, Ordering::SeqCst);
                Some((vec![byte; 8], "image/png"))
            }
        };

        let first = previews.render_with(&plain, false, make(calls.clone(), 1)).await.unwrap();
        assert_eq!(calls.load(Ordering::SeqCst), 1);

        std::thread::sleep(Duration::from_millis(20));
        let whole = folder.join("v1.whole.html");
        std::fs::write(&whole, "<style>h1{color:red}</style><h1>Hi</h1>").unwrap();

        let second = previews.render_with(&whole, false, make(calls.clone(), 2)).await.unwrap();
        assert_ne!(first, second);
        assert_eq!(calls.load(Ordering::SeqCst), 2);
    }

    #[tokio::test]
    async fn unsupported_kind_returns_none() {
        let scratch = tempfile::tempdir().unwrap();
        let md = scratch.path().join("notes.md");
        std::fs::write(&md, "# Hello").unwrap();
        let previews = Previews::new();
        assert!(previews.render(scratch.path(), &md, false).await.is_none());
        assert!(previews.render(scratch.path(), &md, true).await.is_none());
    }

    #[test]
    fn browser_args_never_include_unsafe_flags() {
        let args = browser_args(Path::new("/tmp/p.png"), Path::new("/tmp/u"), Path::new("/tmp/a.html"), true);
        assert!(args.iter().any(|a| a == "--blink-settings=preferredColorScheme=0"));
        assert!(!args.iter().any(|a| a == "--no-sandbox" || a == "--allow-file-access-from-files"));
        let light = browser_args(Path::new("/tmp/p.png"), Path::new("/tmp/u"), Path::new("/tmp/a.html"), false);
        assert!(light.iter().any(|a| a == "--blink-settings=preferredColorScheme=1"));
    }

    #[tokio::test]
    async fn real_browser_render_light_and_dark() {
        let Some(browser) = find_browser() else {
            eprintln!("skipping real_browser_render_light_and_dark: no browser found");
            return;
        };
        let scratch = tempfile::tempdir().unwrap();
        let html = scratch.path().join("theme.html");
        std::fs::write(
            &html,
            "<!doctype html><html><head><style>body{margin:0;height:100vh;background:#ffffff;color:#111111}@media (prefers-color-scheme:dark){body{background:#10141c;color:#f3f4f6}}</style></head><body><h1>Preview</h1></body></html>",
        )
        .unwrap();
        let (Some((light_bytes, _)), Some((dark_bytes, _))) = (render_browser(&browser, &html, false).await, render_browser(&browser, &html, true).await)
        else {
            eprintln!("skipping real_browser_render_light_and_dark: browser sandbox unavailable in this environment");
            return;
        };
        assert_eq!(crate::images::dimensions(&light_bytes), Some((OUT_WIDTH, OUT_HEIGHT)));
        assert_eq!(crate::images::dimensions(&dark_bytes), Some((OUT_WIDTH, OUT_HEIGHT)));
        assert_ne!(light_bytes, dark_bytes, "light and dark renders must differ");
    }
}
