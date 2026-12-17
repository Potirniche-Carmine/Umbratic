//! The engine's one door: a WebSocket on this computer only, on which everything is sealed with the key of this
//! launch (`link.rs`). With `--web` it also hands out the browser preview of the interface.

use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use axum::extract::ws::{Message, WebSocket, WebSocketUpgrade};
use axum::extract::State;
use axum::http::header::ORIGIN;
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::get;
use axum::Router;
use futures_util::{SinkExt, StreamExt};
use serde_json::{json, Value};
use tokio::net::TcpListener;
use tokio::sync::broadcast::error::RecvError;
use tokio::sync::mpsc;
use tower_http::services::ServeDir;

use crate::engine::{BroadcastEvent, Engine};
use crate::link::Key;

/// The longest frame the interface may send: a message with pasted screenshots or large text.
const LONGEST_FRAME: usize = 64 << 20;
/// How long a new connection has to say its opening line.
const OPENING: Duration = Duration::from_secs(10);

#[derive(Clone)]
struct Door {
    engine: Arc<Engine>,
    key: Arc<Key>,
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
    let mut router = Router::new().route("/ws", get(open)).with_state(Door { engine, key: Arc::new(key) });
    if let Some(web) = web {
        router = router.fallback_service(ServeDir::new(web));
    }
    axum::serve(NoDelayListener(listener), router).await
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

/// One window's conversation: its requests are answered as they finish, and it hears every event.
async fn talk(door: Door, socket: WebSocket) {
    let (mut out, mut incoming) = socket.split();
    let Ok(Some(Ok(Message::Text(opening)))) = tokio::time::timeout(OPENING, incoming.next()).await else { return };
    let Some((reply, mut sealer, mut opener, binary)) = door.key.accept_mode(opening.as_str()) else { return };
    if out.send(Message::Text(reply.into())).await.is_err() {
        return;
    }

    let seal_msg = |sealer: &mut crate::link::Sealer, payload: &str| -> Message {
        if binary {
            Message::Binary(sealer.seal_bytes(payload).into())
        } else {
            Message::Text(sealer.seal(payload).into())
        }
    };

    let engine = door.engine;
    // Events are for a window that has shown it holds the key: it starts hearing them with its first request.
    let mut events: Option<tokio::sync::broadcast::Receiver<BroadcastEvent>> = None;
    // Per-connection step filter set by `steps.watch`: `None` forwards all steps (default for legacy callers/tests),
    // and a list forwards only the steps of the agent logs it names, which is none while no log is open.
    let mut step_filter: Option<Vec<(String, String, String)>> = None;
    let mut step_watch: Option<crate::engine::StepWatchGuard> = None;
    // Per-connection browser frame filter set by `browser.watch`: `None` forwards no frames until a window watches one.
    let mut browser_filter: Option<String> = None;
    let mut browser_watch: Option<crate::browser::BrowserWatchGuard> = None;
    let (answered, mut answers) = mpsc::unbounded_channel::<String>();
    loop {
        let heard = async {
            match events.as_mut() {
                Some(events) => tokio::sync::broadcast::Receiver::recv(events).await,
                None => std::future::pending().await,
            }
        };
        let sealed = tokio::select! {
            event = heard => match event {
                Ok(event) => {
                    if let (Some(target), Some(wanted)) = (&event.step, &step_filter) {
                        if !wanted.contains(target) {
                            continue;
                        }
                    }
                    if let Some(browser_id) = &event.browser {
                        if browser_filter.as_deref() != Some(browser_id.as_str()) {
                            continue;
                        }
                    }
                    seal_msg(&mut sealer, &event.line)
                }
                // A window that fell behind gets told to ask for everything again.
                Err(RecvError::Lagged(skipped)) => {
                    crate::log_warn!("server", "websocket client lagged behind by {skipped} event(s); sending resync");
                    let behind = json!({"event": "behind", "data": null}).to_string();
                    seal_msg(&mut sealer, &behind)
                }
                Err(RecvError::Closed) => break,
            },
            Some(answer) = answers.recv() => seal_msg(&mut sealer, &answer),
            frame = incoming.next() => match frame {
                Some(Ok(Message::Text(_))) | Some(Ok(Message::Binary(_))) => {
                    // A frame that does not open was not sealed by the holder of the key: the conversation is over.
                    let opened = match frame {
                        Some(Ok(Message::Text(frame))) => opener.open(frame.as_str()),
                        Some(Ok(Message::Binary(frame))) => opener.open_bytes(&frame),
                        _ => None,
                    };
                    let Some(request) = opened else { break };
                    let request: Value = serde_json::from_slice(&request).unwrap_or_default();
                    if events.is_none() {
                        events = Some(engine.events());
                        step_watch = Some(engine.register_step_watcher());
                        browser_watch = Some(engine.register_browser_watcher());
                    }
                    let method = request["method"].as_str().unwrap_or_default();
                    if method == "steps.watch" {
                        let targets = watched(&request["params"]["targets"]);
                        if let Some(guard) = step_watch.as_mut() {
                            guard.set(Some(&targets));
                        }
                        step_filter = Some(targets);
                        let reply = json!({"id": request["id"], "ok": true, "result": null}).to_string();
                        if out.send(seal_msg(&mut sealer, &reply)).await.is_err() {
                            break;
                        }
                        continue;
                    }
                    if method == "browser.watch" {
                        let id = request["params"]["id"].as_str().filter(|value| !value.is_empty()).map(str::to_owned);
                        browser_filter = id.clone();
                        let cached = browser_watch.as_mut().and_then(|guard| guard.set(id));
                        let reply = json!({"id": request["id"], "ok": true, "result": null}).to_string();
                        if out.send(seal_msg(&mut sealer, &reply)).await.is_err() {
                            break;
                        }
                        if let Some(cached) = cached {
                            let event = json!({"event": "browserframe", "data": cached}).to_string();
                            if out.send(seal_msg(&mut sealer, &event)).await.is_err() {
                                break;
                            }
                        }
                        continue;
                    }
                    let (engine, answered) = (engine.clone(), answered.clone());
                    tokio::spawn(async move {
                        let wire = engine.call_wire(&request["id"], request["method"].as_str().unwrap_or_default(), &request["params"]).await;
                        let _ = answered.send(wire);
                    });
                    continue;
                }
                Some(Ok(Message::Ping(_) | Message::Pong(_))) => continue,
                _ => break,
            },
        };
        if out.send(sealed).await.is_err() {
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
}
