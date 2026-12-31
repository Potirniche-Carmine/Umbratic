//! The engine's one door: a WebSocket on this computer only, opened only to who holds the key of this launch
//! (`link.rs`). With `--web` it also hands out the browser preview of the interface.

use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use axum::extract::ws::{Message, WebSocket, WebSocketUpgrade};
use axum::extract::{Query, State};
use axum::http::header::{CACHE_CONTROL, CONTENT_SECURITY_POLICY, CONTENT_TYPE, ORIGIN, REFERRER_POLICY, X_CONTENT_TYPE_OPTIONS};
use axum::http::{HeaderMap, HeaderName, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::get;
use axum::Router;
use futures_util::{SinkExt, StreamExt};
use serde::Deserialize;
use tokio::net::TcpListener;
use tower_http::services::ServeDir;

use crate::engine::Engine;
use crate::link::Key;

mod frames;
mod session;
mod streams;

pub use session::converse;
use session::Session;

/// The longest frame the interface may send: a message with pasted screenshots or large text.
const LONGEST_FRAME: usize = 64 << 20;
/// How long a new connection has to say its opening line.
const OPENING: Duration = Duration::from_secs(10);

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
    raw(axum::body::Bytes::copy_from_slice(&bytes), media_type)
}

/// A picture as the answer to a request, for this computer's own pages alone to draw.
fn raw(bytes: axum::body::Bytes, media_type: &'static str) -> Response {
    let headers = [
        (CONTENT_TYPE, media_type),
        (CACHE_CONTROL, "private, max-age=31536000, immutable"),
        (HeaderName::from_static("cross-origin-resource-policy"), "same-origin"),
        (X_CONTENT_TYPE_OPTIONS, "nosniff"),
        (REFERRER_POLICY, "no-referrer"),
        (CONTENT_SECURITY_POLICY, "default-src 'none'; sandbox"),
    ];
    (headers, bytes).into_response()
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
    raw(axum::body::Bytes::from(bytes), media_type)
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
    // The events it wants, when it names them.
    #[derive(Default, Deserialize)]
    struct Opening {
        events: Option<Vec<String>>,
    }
    let Opening { events } = serde_json::from_str(opening.as_str()).unwrap_or_default();
    Session::new(door.engine, Role::Window, WindowOut(out), events).run(WindowIn(incoming)).await;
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

#[cfg(test)]
mod tests {
    use serde_json::{json, Value};
    use tokio::sync::mpsc;
    use tokio::time::Instant;

    use super::frames::{Frames, LONGEST_REST, UNANSWERED};
    use super::session::watched;
    use super::streams::STREAM_PACE;
    use super::*;
    use crate::engine::{stream_line, LogTarget, Words};

    #[test]
    fn a_window_hears_the_steps_of_the_logs_it_has_open() {
        let targets = json!([
            {"channelId": "w1", "runId": "r1", "handle": "lead"},
            {"channelId": "w1", "runId": "r1", "handle": "subagent-2"},
            {"channelId": "w2", "runId": "r9"},
        ]);
        let step = |channel: &str, run: &str, handle: &str| LogTarget { channel_id: channel.to_owned(), run_id: run.to_owned(), handle: handle.to_owned() };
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
            Query(PreviewQuery { p: path_str.clone(), t: "00".repeat(32), d: Some(0) }),
        )
        .await;
        assert_eq!(bad_token.status(), StatusCode::FORBIDDEN);

        // Cross-origin request even with valid token -> 403.
        let cross_origin = HeaderMap::from_iter([(ORIGIN, "https://evil.example".parse().unwrap())]);
        let bad_origin = preview(
            State(door.clone()),
            cross_origin,
            Query(PreviewQuery { p: path_str.clone(), t: token.clone(), d: Some(0) }),
        )
        .await;
        assert_eq!(bad_origin.status(), StatusCode::FORBIDDEN);

        // Outside artifacts/ -> 404.
        let outside = data.path().join("outside.html");
        std::fs::write(&outside, "<h1>No</h1>").unwrap();
        let escaped = preview(
            State(door.clone()),
            HeaderMap::new(),
            Query(PreviewQuery { p: outside.display().to_string(), t: token.clone(), d: Some(0) }),
        )
        .await;
        assert_eq!(escaped.status(), StatusCode::NOT_FOUND);

        // Valid token + cached artifact preview -> 200 with raw bytes and security headers.
        let ok = preview(
            State(door),
            HeaderMap::new(),
            Query(PreviewQuery { p: path_str, t: token, d: Some(0) }),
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

    struct TestIn(mpsc::UnboundedReceiver<Vec<u8>>);

    impl Inbound for TestIn {
        async fn receive(&mut self) -> Option<Vec<u8>> {
            self.0.recv().await
        }
    }

    #[derive(Debug)]
    struct Sent {
        answer: bool,
        line: String,
        subject: Option<String>,
    }

    struct TestOut(mpsc::UnboundedSender<Sent>);

    impl Outbound for TestOut {
        async fn send(&mut self, message: Outgoing<'_>) -> bool {
            let item = match message {
                Outgoing::Answer(line) => Sent { answer: true, line: line.to_owned(), subject: None },
                Outgoing::Event { line, subject } => Sent { answer: false, line: line.to_owned(), subject },
            };
            self.0.send(item).is_ok()
        }
    }

    fn spawn_session(engine: Arc<Engine>, role: Role) -> (mpsc::UnboundedSender<Vec<u8>>, mpsc::UnboundedReceiver<Sent>, tokio::task::JoinHandle<()>) {
        let (in_tx, in_rx) = mpsc::unbounded_channel();
        let (out_tx, out_rx) = mpsc::unbounded_channel();
        let task = tokio::spawn(converse(engine, role, TestIn(in_rx), TestOut(out_tx)));
        (in_tx, out_rx, task)
    }

    fn req(id: u64, method: &str, params: Value) -> Vec<u8> {
        json!({"id": id, "method": method, "params": params}).to_string().into_bytes()
    }

    async fn next_sent(out: &mut mpsc::UnboundedReceiver<Sent>) -> Sent {
        tokio::time::timeout(Duration::from_secs(5), out.recv()).await.expect("timed out waiting for outbound message").expect("session closed")
    }

    #[tokio::test(start_paused = true)]
    async fn stream_deltas_utf16_emoji_and_whole_fallback() {
        let data = tempfile::tempdir().unwrap();
        let engine = Engine::start(data.path(), false).unwrap();
        let (in_tx, mut out_rx, task) = spawn_session(Arc::clone(&engine), Role::Computer);

        in_tx.send(req(1, "streams.watch", json!({"channelId": "c1", "delta": true}))).unwrap();
        let reply = next_sent(&mut out_rx).await;
        assert!(reply.answer);

        // First stream after quiet time goes at once as whole text with pacing subject.
        engine.emit_stream("c1", "lead", "hi 😀");
        let first = next_sent(&mut out_rx).await;
        assert!(!first.answer);
        assert_eq!(first.subject.as_deref(), Some("stream\nc1\nlead"));
        assert_eq!(serde_json::from_str::<Value>(&first.line).unwrap(), json!({"event": "stream", "data": {"channelId": "c1", "handle": "lead", "text": "hi 😀"}}));

        // Rapid updates within 50 ms are held and coalesced into one UTF-16 delta ("hi 😀" = 5 UTF-16 code units).
        engine.emit_stream("c1", "lead", "hi 😀 wo");
        engine.emit_stream("c1", "lead", "hi 😀 world");
        tokio::task::yield_now().await;
        assert!(out_rx.try_recv().is_err(), "held within 50 ms");
        tokio::time::advance(STREAM_PACE).await;
        let delta = next_sent(&mut out_rx).await;
        assert_eq!(delta.subject, None, "deltas must have subject None");
        assert_eq!(serde_json::from_str::<Value>(&delta.line).unwrap(), json!({"event": "stream", "data": {"channelId": "c1", "handle": "lead", "at": 5, "add": " world"}}));

        // Non-prefix text falls back to whole text with subject.
        engine.emit_stream("c1", "lead", "rewritten");
        tokio::time::advance(STREAM_PACE).await;
        let whole = next_sent(&mut out_rx).await;
        assert_eq!(whole.subject.as_deref(), Some("stream\nc1\nlead"));
        assert_eq!(serde_json::from_str::<Value>(&whole.line).unwrap(), json!({"event": "stream", "data": {"channelId": "c1", "handle": "lead", "text": "rewritten"}}));

        // Empty text sends immediately without waiting 50 ms and drops remembered state.
        engine.emit_stream("c1", "lead", "rewritten more");
        engine.emit_stream("c1", "lead", "");
        let ended = next_sent(&mut out_rx).await;
        assert_eq!(serde_json::from_str::<Value>(&ended.line).unwrap(), json!({"event": "stream", "data": {"channelId": "c1", "handle": "lead", "text": ""}}));

        drop(in_tx);
        let _ = task.await;
    }

    #[tokio::test(start_paused = true)]
    async fn stream_order_flushes_before_other_events_and_channels_open() {
        let data = tempfile::tempdir().unwrap();
        let engine = Engine::start(data.path(), false).unwrap();
        let project = engine.call("projects.create", &json!({"name": "p1"})).await.unwrap();
        let project_id = project["id"].as_str().unwrap().to_owned();
        let ch = engine.call("channels.create", &json!({"projectId": project_id})).await.unwrap();
        let c1 = ch["id"].as_str().unwrap().to_owned();

        let (in_tx, mut out_rx, task) = spawn_session(Arc::clone(&engine), Role::Computer);
        in_tx.send(req(1, "streams.watch", json!({"channelId": c1, "delta": true}))).unwrap();
        assert!(next_sent(&mut out_rx).await.answer);

        // Send initial chunk (goes immediately), then hold a second chunk within 50 ms.
        engine.emit_stream(&c1, "lead", "hello");
        assert_eq!(serde_json::from_str::<Value>(&next_sent(&mut out_rx).await.line).unwrap()["data"]["text"], "hello");
        engine.emit_stream(&c1, "lead", "hello world");

        // Trigger another event (`channel` via rename) before 50 ms passes: held stream MUST arrive first.
        engine.call("channels.rename", &json!({"id": c1, "name": "Renamed"})).await.unwrap();
        let first = next_sent(&mut out_rx).await;
        let second = next_sent(&mut out_rx).await;
        assert_eq!(serde_json::from_str::<Value>(&first.line).unwrap()["event"], "stream");
        assert_eq!(serde_json::from_str::<Value>(&first.line).unwrap()["data"]["add"], " world");
        assert_eq!(serde_json::from_str::<Value>(&second.line).unwrap()["event"], "channel");

        // Hold another chunk within 50 ms, then ask `channels.open`: held stream MUST arrive before the answer.
        engine.emit_stream(&c1, "lead", "hello world!");
        in_tx.send(req(2, "channels.open", json!({"id": c1}))).unwrap();
        let before_open = next_sent(&mut out_rx).await;
        let open_reply = next_sent(&mut out_rx).await;
        assert!(!before_open.answer);
        assert_eq!(serde_json::from_str::<Value>(&before_open.line).unwrap()["data"]["add"], "!");
        assert!(open_reply.answer);
        assert_eq!(serde_json::from_str::<Value>(&open_reply.line).unwrap()["id"], 2);

        drop(in_tx);
        let _ = task.await;
    }

    #[tokio::test(start_paused = true)]
    async fn stream_open_chat_filter_and_replay_for_remote_roles() {
        let data = tempfile::tempdir().unwrap();
        let engine = Engine::start(data.path(), false).unwrap();
        let project = engine.call("projects.create", &json!({"name": "p1"})).await.unwrap();
        let project_id = project["id"].as_str().unwrap().to_owned();
        let c1 = engine.call("channels.create", &json!({"projectId": project_id})).await.unwrap()["id"].as_str().unwrap().to_owned();
        let project2 = engine.call("projects.create", &json!({"name": "p2"})).await.unwrap();
        let project2_id = project2["id"].as_str().unwrap().to_owned();
        let c2 = engine.call("channels.create", &json!({"projectId": project2_id})).await.unwrap()["id"].as_str().unwrap().to_owned();

        // Legacy Computer client (no `streams.watch`): filters to open chat once `channels.open` is called, gets whole texts.
        let (in_tx, mut out_rx, task) = spawn_session(Arc::clone(&engine), Role::Computer);
        in_tx.send(req(1, "channels.open", json!({"id": c1}))).unwrap();
        assert!(next_sent(&mut out_rx).await.answer);

        engine.emit_stream(&c2, "lead", "other chat");
        engine.emit_stream(&c1, "lead", "open chat");
        let got = next_sent(&mut out_rx).await;
        assert_eq!(serde_json::from_str::<Value>(&got.line).unwrap()["data"], json!({"channelId": c1, "handle": "lead", "text": "open chat"}));

        // Switching to `c2` via `channels.open` replays active stream of `c2` whole.
        in_tx.send(req(2, "channels.open", json!({"id": c2}))).unwrap();
        let replay = next_sent(&mut out_rx).await;
        let open_ans = next_sent(&mut out_rx).await;
        assert!(!replay.answer);
        assert_eq!(serde_json::from_str::<Value>(&replay.line).unwrap()["data"], json!({"channelId": c2, "handle": "lead", "text": "other chat"}));
        assert!(open_ans.answer);

        // `streams.watch {channelId: null}` silences all streams (background environment).
        in_tx.send(req(3, "streams.watch", json!({"channelId": null, "delta": true}))).unwrap();
        assert!(next_sent(&mut out_rx).await.answer);
        engine.emit_stream(&c1, "lead", "open chat 2");
        engine.emit_stream(&c2, "lead", "other chat 2");
        tokio::time::advance(STREAM_PACE * 2).await;
        assert!(out_rx.try_recv().is_err(), "no streams forwarded while channelId is null");

        // `streams.watch {channelId: c1, delta: true}` replays active stream of `c1` whole, then deltas.
        in_tx.send(req(4, "streams.watch", json!({"channelId": c1, "delta": true}))).unwrap();
        let replayed = next_sent(&mut out_rx).await;
        assert_eq!(serde_json::from_str::<Value>(&replayed.line).unwrap()["data"], json!({"channelId": c1, "handle": "lead", "text": "open chat 2"}));
        assert!(next_sent(&mut out_rx).await.answer);
        engine.emit_stream(&c1, "lead", "open chat 2 more");
        let delta = next_sent(&mut out_rx).await;
        assert_eq!(serde_json::from_str::<Value>(&delta.line).unwrap()["data"], json!({"channelId": c1, "handle": "lead", "at": 11, "add": " more"}));

        drop(in_tx);
        let _ = task.await;
    }

    #[tokio::test(start_paused = true)]
    async fn measure_20kb_stream_400_steps_before_and_after() {
        let data = tempfile::tempdir().unwrap();
        let engine = Engine::start(data.path(), false).unwrap();
        let chunk = "a".repeat(50); // 400 steps * 50 B = 20,000 B (~20 KB)
        let steps = 400usize;

        // Baseline ("before"): every step broadcasts the whole accumulated text unpaced.
        let mut before_bytes = 0usize;
        let mut acc = String::with_capacity(steps * chunk.len());
        for _ in 0..steps {
            acc.push_str(&chunk);
            before_bytes += stream_line("c1", "lead", Words::Whole { text: &acc }).len();
        }
        before_bytes += stream_line("c1", "lead", Words::Whole { text: "" }).len();

        // After (Computer with `streams.watch {delta: true}` + 50 ms pacing), 400 steps arriving every 10 ms.
        let (in_tx, mut out_rx, task) = spawn_session(Arc::clone(&engine), Role::Computer);
        in_tx.send(req(1, "streams.watch", json!({"channelId": "c1", "delta": true}))).unwrap();
        assert!(next_sent(&mut out_rx).await.answer);

        let mut text = String::with_capacity(steps * chunk.len());
        for _ in 0..steps {
            text.push_str(&chunk);
            engine.emit_stream("c1", "lead", &text);
            tokio::time::advance(Duration::from_millis(10)).await;
        }
        tokio::time::advance(STREAM_PACE).await;
        engine.emit_stream("c1", "lead", "");
        tokio::task::yield_now().await;
        drop(in_tx);
        let _ = task.await;

        let mut after_frames = 0usize;
        let mut after_bytes = 0usize;
        let mut rebuilt = String::new();
        while let Ok(sent) = out_rx.try_recv() {
            if sent.answer {
                continue;
            }
            after_frames += 1;
            after_bytes += sent.line.len();
            let v: Value = serde_json::from_str(&sent.line).unwrap();
            let d = &v["data"];
            if let Some(t) = d["text"].as_str() {
                if !t.is_empty() {
                    rebuilt = t.to_owned();
                }
            } else if let (Some(at), Some(add)) = (d["at"].as_u64(), d["add"].as_str()) {
                assert_eq!(rebuilt.encode_utf16().count(), at as usize);
                rebuilt.push_str(add);
            }
        }
        assert_eq!(rebuilt.len(), steps * chunk.len());
        eprintln!(
            "20 KB stream (400 steps @ 10 ms): before = {} frames, {} bytes; after (50 ms paced + delta) = {} frames, {} bytes ({:.1}x reduction)",
            steps + 1,
            before_bytes,
            after_frames,
            after_bytes,
            before_bytes as f64 / after_bytes as f64
        );
        assert!(after_bytes < 30_000, "expected < 30 KB with deltas, got {after_bytes}");
        assert!(before_bytes > 4_000_000, "expected > 4 MB before, got {before_bytes}");
    }
}
