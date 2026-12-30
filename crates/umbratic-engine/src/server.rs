//! The engine's one door: a WebSocket on this computer only, opened only to who holds the key of this launch
//! (`link.rs`). With `--web` it also hands out the browser preview of the interface.

use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use axum::extract::ws::{Message, WebSocket, WebSocketUpgrade};
use axum::extract::{Query, State};
use axum::http::header::{CACHE_CONTROL, CONTENT_SECURITY_POLICY, CONTENT_TYPE, ORIGIN, REFERRER_POLICY, X_CONTENT_TYPE_OPTIONS};
use axum::http::{HeaderMap, HeaderName, HeaderValue, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::get;
use axum::Router;
use futures_util::{SinkExt, StreamExt};
use serde::Deserialize;
use serde_json::{json, Value};
use tokio::net::TcpListener;
use tokio::sync::broadcast::error::RecvError;
use tokio::sync::mpsc;
use tokio::time::Instant;
use tower_http::services::ServeDir;

use crate::engine::{BroadcastEvent, Engine};
use crate::link::Key;

/// The longest frame the interface may send: a message with pasted screenshots or large text.
const LONGEST_FRAME: usize = 64 << 20;
/// How long a new connection has to say its opening line.
const OPENING: Duration = Duration::from_secs(10);
/// How often a viewer that never says it has shown a frame (an Umbratic from before it did) is sent one.
const UNANSWERED: Duration = Duration::from_secs(1);
/// The longest a viewer is left alone after a frame, however long it took over it.
const LONGEST_REST: Duration = Duration::from_secs(2);

#[derive(Clone)]
struct Door {
    engine: Arc<Engine>,
    key: Arc<Key>,
    media_token: Arc<String>,
}

/// Enables `TCP_NODELAY` on every accepted local socket so small RPC replies and delta events never wait on Nagle + delayed ACK.
struct NoDelayListener(TcpListener);

impl axum::serve::Listener for NoDelayListener {
    type Io = tokio::net::TcpStream;
    type Addr = std::net::SocketAddr;

    async fn accept(&mut self) -> (Self::Io, Self::Addr) {
        loop {
            match self.0.accept().await {
                Ok((stream, addr)) => {
                    let _ = stream.set_nodelay(true);
                    return (stream, addr);
                }
                Err(_) => tokio::time::sleep(Duration::from_millis(10)).await,
            }
        }
    }

    fn local_addr(&self) -> std::io::Result<Self::Addr> {
        self.0.local_addr()
    }
}

pub async fn serve(engine: Arc<Engine>, listener: TcpListener, key: Key, web: Option<PathBuf>) -> std::io::Result<()> {
    let media_token = Arc::new(key.media_token());
    let mut router = Router::new()
        .route("/ws", get(open))
        .route("/media", get(media))
        .route("/preview", get(preview))
        .with_state(Door { engine, key: Arc::new(key), media_token });
    if let Some(web) = web {
        router = router.fallback_service(ServeDir::new(web));
    }
    axum::serve(NoDelayListener(listener), router).await
}

#[derive(Deserialize)]
struct MediaQuery {
    p: String,
    t: String,
    w: Option<u32>,
}

#[derive(Deserialize)]
struct PreviewQuery {
    p: String,
    t: String,
    d: Option<u8>,
    #[allow(dead_code)]
    v: Option<String>,
}

/// Serves a kept picture inside Umbratic's `images/` folder directly as raw bytes over loopback HTTP, authenticated by
/// the HKDF-derived per-launch media token. Avoids base64, JSON wrapping, and WebSocket head-of-line blocking on web,
/// Linux, and SSH-tunneled windows while keeping cross-origin pages locked out.
async fn media(State(door): State<Door>, headers: HeaderMap, Query(query): Query<MediaQuery>) -> Response {
    if !local(&headers) || !crate::link::same(query.t.as_bytes(), door.media_token.as_bytes()) {
        return StatusCode::FORBIDDEN.into_response();
    }
    let engine = door.engine;
    let path = query.p;
    let max_px = query.w.filter(|&w| w > 0);
    let read = tokio::task::spawn_blocking(move || engine.read_image_bytes(&path, max_px)).await;
    let Ok(Ok((bytes, media_type))) = read else {
        return StatusCode::NOT_FOUND.into_response();
    };
    let mut resp_headers = HeaderMap::new();
    resp_headers.insert(CONTENT_TYPE, HeaderValue::from_static(media_type));
    resp_headers.insert(CACHE_CONTROL, HeaderValue::from_static("private, max-age=31536000, immutable"));
    resp_headers.insert(HeaderName::from_static("cross-origin-resource-policy"), HeaderValue::from_static("same-origin"));
    resp_headers.insert(X_CONTENT_TYPE_OPTIONS, HeaderValue::from_static("nosniff"));
    resp_headers.insert(REFERRER_POLICY, HeaderValue::from_static("no-referrer"));
    resp_headers.insert(CONTENT_SECURITY_POLICY, HeaderValue::from_static("default-src 'none'; sandbox"));
    (StatusCode::OK, resp_headers, axum::body::Bytes::copy_from_slice(&bytes)).into_response()
}

/// Serves an artifact preview thumbnail directly as raw bytes over loopback HTTP, authenticated by
/// the HKDF-derived per-launch media token.
async fn preview(State(door): State<Door>, headers: HeaderMap, Query(query): Query<PreviewQuery>) -> Response {
    if !local(&headers) || !crate::link::same(query.t.as_bytes(), door.media_token.as_bytes()) {
        return StatusCode::FORBIDDEN.into_response();
    }
    let dark = query.d == Some(1);
    let Some((bytes, media_type)) = door.engine.read_preview_bytes(&query.p, dark).await else {
        return StatusCode::NOT_FOUND.into_response();
    };
    let mut resp_headers = HeaderMap::new();
    resp_headers.insert(CONTENT_TYPE, HeaderValue::from_static(media_type));
    resp_headers.insert(CACHE_CONTROL, HeaderValue::from_static("private, max-age=31536000, immutable"));
    resp_headers.insert(HeaderName::from_static("cross-origin-resource-policy"), HeaderValue::from_static("same-origin"));
    resp_headers.insert(X_CONTENT_TYPE_OPTIONS, HeaderValue::from_static("nosniff"));
    resp_headers.insert(REFERRER_POLICY, HeaderValue::from_static("no-referrer"));
    resp_headers.insert(CONTENT_SECURITY_POLICY, HeaderValue::from_static("default-src 'none'; sandbox"));
    (StatusCode::OK, resp_headers, axum::body::Bytes::from(bytes)).into_response()
}

/// A page of some website, open in a browser on this computer, is turned away before it can say anything: the
/// browser names the page's site, and only this computer's own pages are let through.
fn local(headers: &HeaderMap) -> bool {
    let Some(origin) = headers.get(ORIGIN) else { return true };
    let Some(host) = origin.to_str().ok().and_then(|origin| origin.strip_prefix("http://")) else { return false };
    matches!(host.rsplit_once(':').map_or(host, |(name, _port)| name), "127.0.0.1" | "localhost")
}

async fn open(State(door): State<Door>, headers: HeaderMap, upgrade: WebSocketUpgrade) -> Response {
    if !local(&headers) {
        return StatusCode::FORBIDDEN.into_response();
    }
    upgrade.max_message_size(LONGEST_FRAME).max_frame_size(LONGEST_FRAME).on_upgrade(move |socket| talk(door, socket))
}

/// One window's conversation: the opening in which both prove they hold the key (`link.rs`), then the session.
async fn talk(door: Door, socket: WebSocket) {
    let (mut out, mut incoming) = socket.split();
    let Ok(Some(Ok(Message::Text(opening)))) = tokio::time::timeout(OPENING, incoming.next()).await else { return };
    let Some((reply, expected)) = door.key.accept(opening.as_str()) else { return };
    if out.send(Message::Text(reply.into())).await.is_err() {
        return;
    }
    let Ok(Some(Ok(Message::Text(proof)))) = tokio::time::timeout(OPENING, incoming.next()).await else { return };
    if !expected.is(proof.as_str()) {
        return;
    }
    let event_filter: Option<Vec<String>> = serde_json::from_str::<Value>(opening.as_str())
        .ok()
        .and_then(|value| value.get("events")?.as_array().map(|items| items.iter().filter_map(|item| item.as_str().map(str::to_owned)).collect()));
    converse_filtered(door.engine, Role::Window, WindowIn(incoming), WindowOut(out), event_filter).await;
}

/// Who is at the other end of a session: a window on this computer, another paired desktop computer
/// (`Role::Computer`), or a phone through the relay (`Role::Phone`), which may do and hear only what
/// `remote/role.rs` lists.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Role {
    Window,
    Computer,
    Phone,
}

/// What a session sends: an answer, which is never held, or an event, with the subject that pacing keeps only the
/// newest of (`remote.rs`).
pub enum Outgoing<'a> {
    Answer(&'a str),
    Event { line: &'a str, subject: Option<String> },
}

/// Where a session's requests come from, opened: `None` when the other end is gone, or sent what did not open.
pub trait Inbound: Send {
    fn receive(&mut self) -> impl std::future::Future<Output = Option<Vec<u8>>> + Send;
}

/// Where a session's answers and events go: false when the other end is gone.
pub trait Outbound: Send {
    fn send(&mut self, message: Outgoing<'_>) -> impl std::future::Future<Output = bool> + Send;
}

struct WindowIn(futures_util::stream::SplitStream<WebSocket>);

impl Inbound for WindowIn {
    async fn receive(&mut self) -> Option<Vec<u8>> {
        loop {
            return match self.0.next().await {
                Some(Ok(Message::Text(frame))) => Some(frame.as_bytes().to_vec()),
                Some(Ok(Message::Ping(_) | Message::Pong(_))) => continue,
                _ => None,
            };
        }
    }
}

struct WindowOut(futures_util::stream::SplitSink<WebSocket, Message>);

impl Outbound for WindowOut {
    async fn send(&mut self, message: Outgoing<'_>) -> bool {
        let line = match message {
            Outgoing::Answer(line) | Outgoing::Event { line, .. } => line,
        };
        self.0.send(Message::Text(line.into())).await.is_ok()
    }
}

/// The live frames one connection watches. A frame is large, and an app may need longer to open and draw it than the
/// next takes to come: they would pile up on the way, with everything after them, until that app stands still. So one
/// is on its way at a time, the newest waits for the viewer to have shown it (it asks for the same session again), and
/// the viewer then gets as long for everything else as the frame took it.
#[derive(Default)]
struct Frames {
    id: Option<String>,
    sent: Option<Instant>,
    answers: bool,
    rest: Option<Instant>,
    held: Option<Arc<String>>,
}

impl Frames {
    /// The viewer watches `id`, or nothing; the same one again says the last frame is shown.
    fn watch(&mut self, id: Option<String>) {
        if id.is_none() || self.id != id {
            *self = Self { id, ..Self::default() };
            return;
        }
        self.answers = true;
        if let Some(sent) = self.sent.take() {
            self.rest = Some(Instant::now() + sent.elapsed().min(LONGEST_REST));
        }
    }

    /// When the next frame may go; `None` while the viewer has yet to show the last.
    fn free_at(&self) -> Option<Instant> {
        match self.sent {
            Some(_) if self.answers => None,
            Some(sent) => Some(sent + UNANSWERED),
            None => Some(self.rest.unwrap_or_else(Instant::now)),
        }
    }

    /// Resolves with the newest frame once it may go.
    async fn next(&mut self) -> Arc<String> {
        match (self.held.is_some(), self.free_at()) {
            (true, Some(at)) => tokio::time::sleep_until(at).await,
            _ => std::future::pending().await,
        }
        self.sent = Some(Instant::now());
        self.held.take().unwrap_or_default()
    }
}

enum Next {
    Event(Result<BroadcastEvent, RecvError>),
    Frame(Arc<String>),
    Answer(String),
    Request(Option<Vec<u8>>),
}

/// One session, a window's or a phone's: its requests are answered as they finish, and it hears every event it may.
pub async fn converse<I: Inbound, O: Outbound>(engine: Arc<Engine>, role: Role, inbound: I, outbound: O) {
    converse_filtered(engine, role, inbound, outbound, None).await;
}

async fn converse_filtered<I: Inbound, O: Outbound>(
    engine: Arc<Engine>,
    role: Role,
    mut inbound: I,
    mut outbound: O,
    event_filter: Option<Vec<String>>,
) {
    let wants_event = |name: &str| event_filter.as_ref().is_none_or(|allowed| allowed.iter().any(|item| item == name));
    // Events are for a window that has shown it holds the key: it starts hearing them with its first request.
    let mut events: Option<tokio::sync::broadcast::Receiver<BroadcastEvent>> = None;
    // Per-connection step filter set by `steps.watch`: `None` forwards all steps (default for legacy callers/tests),
    // and a list forwards only the steps of the agent logs it names, which is none while no log is open.
    let mut step_filter: Option<Vec<(String, String, String)>> = None;
    let mut step_watch: Option<crate::engine::StepWatchGuard> = None;
    // The browser this connection watches, set by `browser.watch`: no frames until a window watches one.
    let mut browser_frames = Frames::default();
    let mut browser_watch: Option<crate::browser::BrowserWatchGuard> = None;
    // The same for computer use, set by `computer.watch`.
    let mut computer_frames = Frames::default();
    let mut computer_watch: Option<crate::computer::ComputerWatchGuard> = None;
    // Last channel opened by this local window so background `stream` frames are skipped until switched to.
    let mut open_channel: Option<String> = None;
    let (answered, mut answers) = mpsc::unbounded_channel::<String>();
    loop {
        let heard = async {
            match events.as_mut() {
                Some(events) => tokio::sync::broadcast::Receiver::recv(events).await,
                None => std::future::pending().await,
            }
        };
        // Prioritize RPC replies and incoming requests (such as `channels.open`) over buffered broadcast events.
        let next = tokio::select! {
            biased;
            Some(answer) = answers.recv() => Next::Answer(answer),
            request = inbound.receive() => Next::Request(request),
            frame = browser_frames.next() => Next::Frame(frame),
            frame = computer_frames.next() => Next::Frame(frame),
            event = heard => Next::Event(event),
        };
        let sent = match next {
            Next::Event(Ok(event)) => {
                if !wants_event(event.name) {
                    continue;
                }
                if role == Role::Window && event.name == "stream" {
                    if let (Some(open), Some(channel_id)) = (open_channel.as_deref(), event.channel_id.as_deref()) {
                        if channel_id != open {
                            continue;
                        }
                    }
                }
                if let (Some(target), Some(wanted)) = (&event.step, &step_filter) {
                    if !wanted.contains(target) {
                        continue;
                    }
                }
                if let Some((frames, id)) = event.browser.as_ref().map(|id| (&mut browser_frames, id)).or(event.computer.as_ref().map(|id| (&mut computer_frames, id))) {
                    if frames.id.as_ref() == Some(id) {
                        frames.held = Some(event.line);
                    }
                    continue;
                }
                match role {
                    Role::Window => outbound.send(Outgoing::Event { line: &event.line, subject: None }).await,
                    Role::Computer => match crate::remote::role::computer_event(&event.line) {
                        Some((line, subject)) => outbound.send(Outgoing::Event { line: &line, subject }).await,
                        None => continue,
                    },
                    Role::Phone => match crate::remote::role::event(&event.line) {
                        Some((line, subject)) => outbound.send(Outgoing::Event { line: &line, subject }).await,
                        None => continue,
                    },
                }
            }
            Next::Frame(line) => outbound.send(Outgoing::Event { line: &line, subject: None }).await,
            // A window that fell behind gets told to ask for everything again.
            Next::Event(Err(RecvError::Lagged(skipped))) => {
                crate::log_warn!("server", "websocket client lagged behind by {skipped} event(s); sending resync");
                let behind = json!({"event": "behind", "data": null}).to_string();
                outbound.send(Outgoing::Event { line: &behind, subject: None }).await
            }
            Next::Event(Err(RecvError::Closed)) => break,
            Next::Answer(answer) => outbound.send(Outgoing::Answer(&answer)).await,
            Next::Request(None) => break,
            Next::Request(Some(request)) => {
                let request: Value = serde_json::from_slice(&request).unwrap_or_default();
                if events.is_none() {
                    events = Some(engine.events());
                    if wants_event("step") {
                        step_watch = Some(engine.register_step_watcher());
                    } else {
                        step_filter = Some(Vec::new());
                    }
                    if wants_event("browserframe") {
                        browser_watch = Some(engine.register_browser_watcher());
                    }
                    if wants_event("computerframe") {
                        computer_watch = Some(engine.register_computer_watcher());
                    }
                }
                let method = request["method"].as_str().unwrap_or_default();
                let denied = match role {
                    Role::Window => false,
                    Role::Computer => !crate::remote::role::computer_allowed(method),
                    Role::Phone => !crate::remote::role::allowed(method),
                };
                if denied {
                    let refused = crate::remote::role::refusal(&request["id"]);
                    if !outbound.send(Outgoing::Answer(&refused)).await {
                        break;
                    }
                    continue;
                }
                if method == "steps.watch" {
                    let targets = watched(&request["params"]["targets"]);
                    if let Some(guard) = step_watch.as_mut() {
                        guard.set(Some(&targets));
                    }
                    step_filter = Some(targets);
                    let reply = json!({"id": request["id"], "ok": true, "result": null}).to_string();
                    if !outbound.send(Outgoing::Answer(&reply)).await {
                        break;
                    }
                    continue;
                }
                if method == "browser.watch" {
                    let id = request["params"]["id"].as_str().filter(|value| !value.is_empty()).map(str::to_owned);
                    browser_frames.watch(id.clone());
                    if let Some(cached) = browser_watch.as_mut().and_then(|guard| guard.set(id)) {
                        browser_frames.held = Some(Arc::new(json!({"event": "browserframe", "data": cached}).to_string()));
                    }
                    let reply = json!({"id": request["id"], "ok": true, "result": null}).to_string();
                    if !outbound.send(Outgoing::Answer(&reply)).await {
                        break;
                    }
                    continue;
                }
                if method == "computer.watch" {
                    let id = request["params"]["id"].as_str().filter(|value| !value.is_empty()).map(str::to_owned);
                    computer_frames.watch(id.clone());
                    if let Some(cached) = computer_watch.as_mut().and_then(|guard| guard.set(id)) {
                        computer_frames.held = Some(Arc::new(json!({"event": "computerframe", "data": cached}).to_string()));
                    }
                    let reply = json!({"id": request["id"], "ok": true, "result": null}).to_string();
                    if !outbound.send(Outgoing::Answer(&reply)).await {
                        break;
                    }
                    continue;
                }
                if role == Role::Window && method == "channels.open" {
                    if let Some(id) = request["params"]["id"].as_str().filter(|value| !value.is_empty()) {
                        if open_channel.as_deref() != Some(id) {
                            open_channel = Some(id.to_owned());
                            if wants_event("stream") {
                                for line in engine.active_streams(id) {
                                    if !outbound.send(Outgoing::Event { line: &line, subject: None }).await {
                                        return;
                                    }
                                }
                            }
                        }
                    }
                }
                let (engine, answered) = (engine.clone(), answered.clone());
                tokio::spawn(async move {
                    let method = request["method"].as_str().unwrap_or_default();
                    let wire = match role {
                        Role::Window => engine.call_wire(&request["id"], method, &request["params"]).await,
                        Role::Computer => {
                            let params = crate::remote::role::computer_narrow(method, &request["params"]);
                            crate::remote::role::computer_answer(engine.call_wire(&request["id"], method, &params).await)
                        }
                        Role::Phone => match crate::remote::role::narrow(&engine, method, &request["params"]).await {
                            Ok(params) => crate::remote::role::answer(method, engine.call_wire(&request["id"], method, &params).await),
                            Err(error) => json!({"id": request["id"], "ok": false, "error": error}).to_string(),
                        },
                    };
                    let _ = answered.send(wire);
                });
                continue;
            }
        };
        if !sent {
            break;
        }
    }
}

/// The agent logs a window asks to hear the steps of: each a channel, a run in it and an agent's handle.
fn watched(targets: &Value) -> Vec<(String, String, String)> {
    let target = |target: &Value| Some((target["channelId"].as_str()?.to_owned(), target["runId"].as_str()?.to_owned(), target["handle"].as_str()?.to_owned()));
    targets.as_array().map(|targets| targets.iter().filter_map(target).collect()).unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_window_hears_the_steps_of_the_logs_it_has_open() {
        let targets = json!([
            {"channelId": "w1", "runId": "r1", "handle": "lead"},
            {"channelId": "w1", "runId": "r1", "handle": "subagent-2"},
            {"channelId": "w2", "runId": "r9"},
        ]);
        let step = |channel: &str, run: &str, handle: &str| (channel.to_owned(), run.to_owned(), handle.to_owned());
        assert_eq!(watched(&targets), [step("w1", "r1", "lead"), step("w1", "r1", "subagent-2")]);
        assert!(watched(&json!([])).is_empty());
        assert!(watched(&Value::Null).is_empty());
    }

    #[test]
    fn only_this_computers_pages_may_connect() {
        let from = |origin: &str| HeaderMap::from_iter([(ORIGIN, origin.parse().unwrap())]);
        assert!(local(&HeaderMap::new()));
        assert!(local(&from("http://127.0.0.1:4317")));
        assert!(local(&from("http://localhost:4317")));
        assert!(!local(&from("https://example.com")));
        assert!(!local(&from("http://example.com:4317")));
        assert!(!local(&from("http://127.0.0.1.example.com")));
        assert!(!local(&from("null")));
    }

    #[tokio::test(start_paused = true)]
    async fn a_viewer_gets_the_newest_frame_once_it_has_shown_the_last() {
        let line = |text: &str| Some(Arc::new(text.to_owned()));
        let soon = Duration::from_millis(1);
        let mut frames = Frames::default();
        frames.watch(Some("b1".to_owned()));
        frames.held = line("one");
        assert_eq!(*frames.next().await, "one");
        // The two that came while it was shown are one: the newest.
        frames.held = line("two");
        frames.held = line("three");
        frames.watch(Some("b1".to_owned()));
        assert_eq!(*frames.next().await, "three");
        frames.held = line("four");
        assert!(tokio::time::timeout(Duration::from_secs(60), frames.next()).await.is_err(), "the last is not shown yet");
        frames.watch(Some("b1".to_owned()));
        assert!(tokio::time::timeout(LONGEST_REST - soon, frames.next()).await.is_err(), "the viewer has its rest");
        assert_eq!(*frames.next().await, "four");
        // Another session starts over; nothing watched, nothing waits.
        frames.held = line("five");
        frames.watch(None);
        assert!(frames.held.is_none() && frames.sent.is_none());
    }

    #[tokio::test(start_paused = true)]
    async fn a_viewer_that_never_answers_gets_a_frame_a_second() {
        let mut frames = Frames::default();
        frames.watch(Some("b1".to_owned()));
        for _ in 0..3 {
            frames.held = Some(Arc::new("frame".to_owned()));
            frames.next().await;
        }
        frames.held = Some(Arc::new("frame".to_owned()));
        let asked = Instant::now();
        frames.next().await;
        assert_eq!(asked.elapsed(), UNANSWERED);
    }

    #[tokio::test]
    async fn media_route_requires_valid_token_and_serves_kept_images() {
        let data = tempfile::tempdir().unwrap();
        let engine = Engine::start(data.path(), false).unwrap();
        let key = Key::new();
        let token = key.media_token();
        let door = Door { engine: Arc::clone(&engine), key: Arc::new(key), media_token: Arc::new(token.clone()) };

        // Save a valid PNG inside the engine's images/ folder.
        let mut png_bytes = Vec::new();
        {
            let mut enc = png::Encoder::new(&mut png_bytes, 4, 2);
            enc.set_color(png::ColorType::Rgb);
            enc.set_depth(png::BitDepth::Eight);
            let mut writer = enc.write_header().unwrap();
            writer.write_image_data(&vec![128u8; 4 * 2 * 3]).unwrap();
        }
        let img_dir = data.path().join("images/ch1");
        std::fs::create_dir_all(&img_dir).unwrap();
        let img_path = img_dir.join("shot.png");
        std::fs::write(&img_path, &png_bytes).unwrap();
        let path_str = img_path.display().to_string();

        // Wrong token -> 403.
        let bad_token = media(
            State(door.clone()),
            HeaderMap::new(),
            Query(MediaQuery { p: path_str.clone(), t: "00".repeat(32), w: None }),
        )
        .await;
        assert_eq!(bad_token.status(), StatusCode::FORBIDDEN);

        // Cross-origin request even with valid token -> 403.
        let cross_origin = HeaderMap::from_iter([(ORIGIN, "https://evil.example".parse().unwrap())]);
        let bad_origin = media(
            State(door.clone()),
            cross_origin,
            Query(MediaQuery { p: path_str.clone(), t: token.clone(), w: None }),
        )
        .await;
        assert_eq!(bad_origin.status(), StatusCode::FORBIDDEN);

        // Outside images/ -> 404.
        let outside = data.path().join("outside.png");
        std::fs::write(&outside, &png_bytes).unwrap();
        let escaped = media(
            State(door.clone()),
            HeaderMap::new(),
            Query(MediaQuery { p: outside.display().to_string(), t: token.clone(), w: None }),
        )
        .await;
        assert_eq!(escaped.status(), StatusCode::NOT_FOUND);

        // Valid token + kept image -> 200 with raw bytes and immutable/same-origin headers.
        let ok = media(
            State(door),
            HeaderMap::new(),
            Query(MediaQuery { p: path_str, t: token, w: Some(512) }),
        )
        .await;
        assert_eq!(ok.status(), StatusCode::OK);
        assert_eq!(ok.headers().get(CONTENT_TYPE).and_then(|v| v.to_str().ok()), Some("image/png"));
        assert_eq!(ok.headers().get("cross-origin-resource-policy").and_then(|v| v.to_str().ok()), Some("same-origin"));
        assert!(ok.headers().get(CACHE_CONTROL).and_then(|v| v.to_str().ok()).is_some_and(|v| v.contains("immutable")));
        let body = axum::body::to_bytes(ok.into_body(), 1 << 20).await.unwrap();
        assert_eq!(body.as_ref(), png_bytes.as_slice());
    }

    #[tokio::test]
    async fn preview_route_requires_valid_token_and_serves_artifact_previews() {
        let data = tempfile::tempdir().unwrap();
        let engine = Engine::start(data.path(), false).unwrap();
        let key = Key::new();
        let token = key.media_token();
        let door = Door { engine: Arc::clone(&engine), key: Arc::new(key), media_token: Arc::new(token.clone()) };

        // Save a valid PNG preview fixture inside artifacts/p1/a1/.
        let mut png_bytes = Vec::new();
        {
            let mut enc = png::Encoder::new(&mut png_bytes, 4, 2);
            enc.set_color(png::ColorType::Rgb);
            enc.set_depth(png::BitDepth::Eight);
            let mut writer = enc.write_header().unwrap();
            writer.write_image_data(&vec![99u8; 4 * 2 * 3]).unwrap();
        }
        let art_dir = data.path().join("artifacts/p1/a1");
        std::fs::create_dir_all(&art_dir).unwrap();
        let art_path = art_dir.join("page.html");
        std::fs::write(&art_path, "<h1>Hi</h1>").unwrap();
        let preview_path = art_dir.join(".preview-light.png");
        std::fs::write(&preview_path, &png_bytes).unwrap();
        let path_str = art_path.display().to_string();

        // Wrong token -> 403.
        let bad_token = preview(
            State(door.clone()),
            HeaderMap::new(),
            Query(PreviewQuery { p: path_str.clone(), t: "00".repeat(32), d: Some(0), v: None }),
        )
        .await;
        assert_eq!(bad_token.status(), StatusCode::FORBIDDEN);

        // Cross-origin request even with valid token -> 403.
        let cross_origin = HeaderMap::from_iter([(ORIGIN, "https://evil.example".parse().unwrap())]);
        let bad_origin = preview(
            State(door.clone()),
            cross_origin,
            Query(PreviewQuery { p: path_str.clone(), t: token.clone(), d: Some(0), v: None }),
        )
        .await;
        assert_eq!(bad_origin.status(), StatusCode::FORBIDDEN);

        // Outside artifacts/ -> 404.
        let outside = data.path().join("outside.html");
        std::fs::write(&outside, "<h1>No</h1>").unwrap();
        let escaped = preview(
            State(door.clone()),
            HeaderMap::new(),
            Query(PreviewQuery { p: outside.display().to_string(), t: token.clone(), d: Some(0), v: None }),
        )
        .await;
        assert_eq!(escaped.status(), StatusCode::NOT_FOUND);

        // Valid token + cached artifact preview -> 200 with raw bytes and security headers.
        let ok = preview(
            State(door),
            HeaderMap::new(),
            Query(PreviewQuery { p: path_str, t: token, d: Some(0), v: Some("1".to_owned()) }),
        )
        .await;
        assert_eq!(ok.status(), StatusCode::OK);
        assert_eq!(ok.headers().get(CONTENT_TYPE).and_then(|v| v.to_str().ok()), Some("image/png"));
        assert_eq!(ok.headers().get("cross-origin-resource-policy").and_then(|v| v.to_str().ok()), Some("same-origin"));
        assert_eq!(ok.headers().get(X_CONTENT_TYPE_OPTIONS).and_then(|v| v.to_str().ok()), Some("nosniff"));
        assert_eq!(ok.headers().get(REFERRER_POLICY).and_then(|v| v.to_str().ok()), Some("no-referrer"));
        assert_eq!(ok.headers().get(CONTENT_SECURITY_POLICY).and_then(|v| v.to_str().ok()), Some("default-src 'none'; sandbox"));
        assert!(ok.headers().get(CACHE_CONTROL).and_then(|v| v.to_str().ok()).is_some_and(|v| v.contains("immutable")));
        let body = axum::body::to_bytes(ok.into_body(), 1 << 20).await.unwrap();
        assert_eq!(body.as_ref(), png_bytes.as_slice());
    }
}
