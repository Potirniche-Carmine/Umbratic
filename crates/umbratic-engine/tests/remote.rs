//! Remote control end to end (`docs/remote.md`): the engine with a stand-in CLI, a small relay written from the page
//! that records all it sees, and a phone scripted in Rust. The relay is taken by its address; the phone pairs, reads
//! the snapshot, chats, answers a permission prompt, is refused what is held back, reconnects, and is revoked; the
//! kill switch closes everything; and nothing the relay saw holds what was said. Then the same phone reaches the
//! engine with no relay at all, over the address Tailscale would give it.
#![cfg(unix)]

use std::collections::HashMap;
use std::net::SocketAddr;
use std::os::unix::fs::PermissionsExt;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use axum::extract::ws::{CloseFrame, Message as AxMessage, WebSocket, WebSocketUpgrade};
use axum::extract::{Path as UrlPath, Query, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::{delete, get, post};
use axum::Router;
use ed25519_dalek::{Signer, SigningKey, Verifier, VerifyingKey};
use futures_util::{SinkExt, StreamExt};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use tokio::sync::mpsc;
use tokio_tungstenite::tungstenite::Message;
use umbratic_engine::engine::Engine;
use umbratic_engine::remote::noise::{self, Channel};
use umbratic_engine::remote::{b64, phrase, unb64};

const BRAIN: &str = r#"
last_line=$(printf '%s\n' "$prompt" | tail -n 1)
case "$last_line" in
  *'Ask before writing the note'*)
    printf '%s\n' '{"type":"control_request","request_id":"ask-1","request":{"subtype":"can_use_tool","tool_name":"Write","display_name":"Write","input":{"file_path":"note.txt","content":"hi"},"description":"note.txt","tool_use_id":"toolu_1"}}'
    IFS= read -r answer
    case "$answer" in
      *'"behavior":"allow"'*) reply='Phone-approved note is written.' ;;
      *) reply='You did not allow the note.' ;;
    esac ;;
  *)
    reply='Answer for the phone: violet lighthouse.' ;;
esac
"#;

const CLAUDE_STAND_IN: &str = r#"#!/bin/sh
case "$1" in
  --version) echo "9.9.9 (stand-in)"; exit 0 ;;
  auth) echo '{"loggedIn": true, "authMethod": "claude.ai", "apiProvider": "firstParty", "email": "ada@example.com", "subscriptionType": "max"}'; exit 0 ;;
  plugin) echo '{"installed":[],"available":[]}'; exit 0 ;;
  mcp) echo '[]'; exit 0 ;;
esac
case "$*" in *--no-session-persistence*)
  echo '{"type":"system","subtype":"init","session_id":"asked"}'
  while read -r line; do
    case "$line" in
      *get_usage*) echo '{"type":"control_response","response":{"subtype":"success","request_id":"limits","response":{"subscription_type":"max","rate_limits_available":false}}}' ;;

      *initialize*) echo '{"type":"control_response","response":{"subtype":"success","request_id":"models","response":{"models":[{"value":"default","resolvedModel":"claude-opus-5-5","displayName":"Default (recommended)","description":"Use the default model (currently Opus 5.5) · $4/$20 per Mtok","supportsEffort":true,"supportedEffortLevels":["low","medium","high","xhigh","max"]},{"value":"opus","resolvedModel":"claude-opus-5-5","displayName":"Opus","description":"Opus 5.5 · Best for everyday, complex tasks · $4/$20 per Mtok","supportsEffort":true,"supportedEffortLevels":["low","medium","high","xhigh","max"],"supportsFastMode":true},{"value":"fable","resolvedModel":"claude-fable-5-2","displayName":"Fable","description":"Fable 5.2 · Most capable for your hardest and longest-running tasks","supportsEffort":true,"supportedEffortLevels":["low","medium","high","xhigh","max"]},{"value":"sonnet","resolvedModel":"claude-sonnet-5-5","displayName":"Sonnet","description":"Sonnet 5.5 · Efficient for routine tasks · $2/$10 per Mtok","supportsEffort":true,"supportedEffortLevels":["low","medium","high","xhigh","max"]},{"value":"haiku","resolvedModel":"claude-haiku-5-5","displayName":"Haiku","description":"Haiku 5.5 · Fastest for quick answers","supportsEffort":true,"supportedEffortLevels":["low","medium","high","xhigh","max"]}]}}}' ;;

    esac
  done
  exit 0 ;;
esac
streamed=; case "$*" in *--input-format*) streamed=1 ;; esac
session="claude-$$"
while [ $# -gt 0 ]; do
  if [ "$1" = --resume ]; then session=$2; fi
  shift
done
if [ -n "$streamed" ]; then
  IFS= read -r line
  prompt=$(printf '%s\n' "$line" | perl -ne 'if (/"text":"((?:[^"\\]|\\.)*)"/) { $s = $1; $s =~ s/\\(.)/$1 eq "n" ? "\n" : $1 eq "t" ? "\t" : $1/ge; print $s }')
else
  prompt=$(cat)
fi
. "$UMBRATIC_STAND_IN/brain"
printf '{"type":"system","subtype":"init","session_id":"%s"}\n' "$session"
printf '{"type":"assistant","message":{"content":[{"type":"text","text":"%s"}]}}\n' "$reply"
printf '{"type":"result","subtype":"success","is_error":false,"result":"%s","session_id":"%s"}\n' "$reply" "$session"
"#;

// ---- The relay, as the page describes it.

#[derive(Default)]
struct Pairing {
    claim_hash: String,
    expires_at: i64,
    phone_key: Option<[u8; 32]>,
    phone_name: String,
    paired_at: i64,
}

#[derive(Default)]
struct Room {
    desktop: Option<mpsc::UnboundedSender<AxMessage>>,
    phone: Option<mpsc::UnboundedSender<AxMessage>>,
    /// The last message 1 of a later session the phone sent, for a replay.
    hello: Option<Vec<u8>>,
}

#[derive(Default)]
struct Relay {
    /// The computer it answers to.
    owner: Option<[u8; 32]>,
    pairings: HashMap<String, Pairing>,
    rooms: HashMap<String, Room>,
    /// All the relay saw: every request's body and every frame, both ways.
    seen: Vec<Vec<u8>>,
    deletes: Vec<String>,
    /// Revocations fail, as when the relay cannot be reached.
    refuse_deletes: bool,
    pairing_lasts: i64,
    next: u64,
}

type Shared = Arc<Mutex<Relay>>;

fn lock(relay: &Shared) -> std::sync::MutexGuard<'_, Relay> {
    relay.lock().unwrap()
}

fn now() -> i64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_millis() as i64
}

fn reply(status: StatusCode, body: Value) -> Response {
    (status, body.to_string()).into_response()
}

fn error(status: StatusCode, code: &str) -> Response {
    reply(status, json!({"error": {"code": code, "message": format!("The relay says {code}.")}}))
}

/// Whether a request is signed by the computer the relay answers to, as the page says a computer signs.
fn signed(relay: &Shared, headers: &HeaderMap, method: &str, path: &str, body: &[u8]) -> bool {
    let Some(owner) = lock(relay).owner else { return false };
    let Some(proof) = headers.get("authorization").and_then(|value| value.to_str().ok()).and_then(|value| value.strip_prefix("Umbratic ")) else {
        return false;
    };
    let parts: Vec<&str> = proof.split('.').collect();
    let [key, time, signature] = parts.as_slice() else { return false };
    let (Some(key), Some(signature)) = (unb64(key), unb64(signature).and_then(|bytes| <[u8; 64]>::try_from(bytes).ok())) else { return false };
    let Ok(at) = time.parse::<i64>() else { return false };
    if key != owner || (now() - at).abs() > 5 * 60 * 1000 {
        return false;
    }
    let text = format!("umbratic-relay-api-v1\n{method}\n{path}\n{time}\n{}", b64(&Sha256::digest(body)));
    VerifyingKey::from_bytes(&owner).unwrap().verify(text.as_bytes(), &ed25519_dalek::Signature::from_bytes(&signature)).is_ok()
}

fn body(relay: &Shared, bytes: &[u8]) -> Value {
    lock(relay).seen.push(bytes.to_vec());
    serde_json::from_slice(bytes).unwrap_or_default()
}

async fn about(State(relay): State<Shared>, headers: HeaderMap) -> Response {
    if !signed(&relay, &headers, "GET", "/api/relay", b"") {
        return error(StatusCode::UNAUTHORIZED, "unauthorized");
    }
    reply(StatusCode::OK, json!({"version": 1, "limits": {}, "frames": 0}))
}

async fn new_pairing(State(relay): State<Shared>, headers: HeaderMap, bytes: axum::body::Bytes) -> Response {
    if !signed(&relay, &headers, "POST", "/api/pairings", &bytes) {
        return error(StatusCode::UNAUTHORIZED, "unauthorized");
    }
    let asked = body(&relay, &bytes);
    let mut relay = lock(&relay);
    relay.next += 1;
    let id = b64(&{
        let mut bytes = [0u8; 16];
        bytes[..8].copy_from_slice(&relay.next.to_be_bytes());
        bytes
    });
    let expires_at = now() + if relay.pairing_lasts > 0 { relay.pairing_lasts } else { 5 * 60 * 1000 };
    let pairing = Pairing { claim_hash: asked["claimHash"].as_str().unwrap().to_owned(), expires_at, ..Pairing::default() };
    relay.pairings.insert(id.clone(), pairing);
    reply(StatusCode::OK, json!({"pairingId": id, "expiresAt": expires_at}))
}

async fn pairings(State(relay): State<Shared>, headers: HeaderMap) -> Response {
    if !signed(&relay, &headers, "GET", "/api/pairings", b"") {
        return error(StatusCode::UNAUTHORIZED, "unauthorized");
    }
    let relay = lock(&relay);
    let claimed: Vec<Value> = relay
        .pairings
        .iter()
        .filter(|(_, pairing)| pairing.phone_key.is_some())
        .map(|(id, pairing)| json!({"pairingId": id, "phoneName": pairing.phone_name, "pairedAt": pairing.paired_at}))
        .collect();
    reply(StatusCode::OK, json!({"pairings": claimed}))
}

async fn remove_pairing(State(relay): State<Shared>, headers: HeaderMap, UrlPath(id): UrlPath<String>) -> Response {
    if !signed(&relay, &headers, "DELETE", &format!("/api/pairings/{id}"), b"") {
        return error(StatusCode::UNAUTHORIZED, "unauthorized");
    }
    let mut relay = lock(&relay);
    if relay.refuse_deletes {
        return error(StatusCode::SERVICE_UNAVAILABLE, "unavailable");
    }
    relay.deletes.push(id.clone());
    relay.pairings.remove(&id);
    if let Some(room) = relay.rooms.remove(&id) {
        for end in [room.desktop, room.phone].into_iter().flatten() {
            let _ = end.send(AxMessage::Close(Some(CloseFrame { code: 4403, reason: "".into() })));
        }
    }
    reply(StatusCode::OK, json!({}))
}

async fn claim(State(relay): State<Shared>, UrlPath(id): UrlPath<String>, bytes: axum::body::Bytes) -> Response {
    let asked = body(&relay, &bytes);
    let mut relay = lock(&relay);
    let Some(pairing) = relay.pairings.get_mut(&id) else { return error(StatusCode::NOT_FOUND, "not_found") };
    let key: [u8; 32] = unb64(asked["publicKey"].as_str().unwrap()).unwrap().try_into().unwrap();
    if pairing.phone_key == Some(key) {
        return reply(StatusCode::OK, json!({}));
    }
    let hash = b64(&Sha256::digest(unb64(asked["claim"].as_str().unwrap()).unwrap()));
    if pairing.phone_key.is_some() || pairing.expires_at < now() || hash != pairing.claim_hash {
        return error(StatusCode::FORBIDDEN, "claim_refused");
    }
    pairing.phone_key = Some(key);
    pairing.phone_name = asked["name"].as_str().unwrap_or_default().to_owned();
    pairing.paired_at = now();
    reply(StatusCode::OK, json!({}))
}

async fn room(State(relay): State<Shared>, UrlPath(id): UrlPath<String>, Query(query): Query<HashMap<String, String>>, upgrade: WebSocketUpgrade) -> Response {
    let role = query.get("role").cloned().unwrap_or_default();
    upgrade.on_upgrade(move |socket| in_room(relay, id, role, socket))
}

async fn in_room(relay: Shared, id: String, role: String, socket: WebSocket) {
    let (mut out, mut incoming) = socket.split();
    let (tx, mut rx) = mpsc::unbounded_channel::<AxMessage>();
    let writer = tokio::spawn(async move {
        while let Some(message) = rx.recv().await {
            let closing = matches!(message, AxMessage::Close(_));
            if out.send(message).await.is_err() || closing {
                break;
            }
        }
    });
    let nonce = b64(&rand32());
    let _ = tx.send(AxMessage::Text(json!({"type": "challenge", "nonce": nonce}).to_string().into()));
    let close = |code: u16| AxMessage::Close(Some(CloseFrame { code, reason: "".into() }));
    // The hello, and nothing else, until the device is proved.
    let proved = match incoming.next().await {
        Some(Ok(AxMessage::Text(text))) => {
            let hello: Value = serde_json::from_str(text.as_str()).unwrap_or_default();
            let key = {
                let relay = lock(&relay);
                relay.pairings.get(&id).and_then(|pairing| if role == "desktop" { relay.owner } else { pairing.phone_key })
            };
            let signature = hello["signature"].as_str().and_then(unb64).and_then(|bytes| <[u8; 64]>::try_from(bytes).ok());
            match (key, signature) {
                (Some(key), Some(signature)) if hello["type"] == "hello" => VerifyingKey::from_bytes(&key)
                    .unwrap()
                    .verify(noise::hello_text(&id, &role, &nonce).as_bytes(), &ed25519_dalek::Signature::from_bytes(&signature))
                    .is_ok(),
                _ => false,
            }
        }
        _ => false,
    };
    if !proved {
        let _ = tx.send(close(4401));
        let _ = writer.await;
        return;
    }
    {
        let mut relay = lock(&relay);
        let room = relay.rooms.entry(id.clone()).or_default();
        let (mine, other) = if role == "desktop" { (&mut room.desktop, &room.phone) } else { (&mut room.phone, &room.desktop) };
        if let Some(earlier) = mine.replace(tx.clone()) {
            let _ = earlier.send(close(4409));
        }
        let peer = other.is_some();
        if let Some(other) = other {
            let _ = other.send(AxMessage::Text(json!({"type": "peer", "here": true}).to_string().into()));
        }
        let limits = json!({"maxFrameBytes": 1 << 20, "dailyFrames": 1_600_000, "fastFrames": 800_000, "fastEveryMs": 100});
        let _ = tx.send(AxMessage::Text(json!({"type": "joined", "peer": peer, "limits": limits, "framesLeft": 1_600_000}).to_string().into()));
        // The computer's pace, as soon as both ends are here: what it holds back goes to the phone as batches.
        let desktop = if role == "desktop" { Some(&tx) } else { other.as_ref() };
        if let Some(desktop) = desktop.filter(|_| peer) {
            let _ = desktop.send(AxMessage::Text(json!({"type": "pace", "everyMs": 100}).to_string().into()));
        }
    }
    while let Some(Ok(message)) = incoming.next().await {
        match message {
            AxMessage::Binary(bytes) => {
                let mut relay = lock(&relay);
                relay.seen.push(bytes.to_vec());
                let Some(room) = relay.rooms.get_mut(&id) else { break };
                if role == "phone" && bytes.first() == Some(&noise::HELLO_SESSION) {
                    room.hello = Some(bytes.to_vec());
                }
                let other = if role == "desktop" { &room.phone } else { &room.desktop };
                match other {
                    Some(other) => drop(other.send(AxMessage::Binary(bytes))),
                    None => drop(tx.send(AxMessage::Text(json!({"type": "peer", "here": false}).to_string().into()))),
                }
            }
            AxMessage::Text(text) if text.as_str() == "ping" => drop(tx.send(AxMessage::Text("pong".into()))),
            AxMessage::Text(text) => lock(&relay).seen.push(text.as_bytes().to_vec()),
            AxMessage::Close(_) => break,
            _ => {}
        }
    }
    let mut relay = lock(&relay);
    if let Some(room) = relay.rooms.get_mut(&id) {
        let (mine, other) = if role == "desktop" { (&mut room.desktop, &room.phone) } else { (&mut room.phone, &room.desktop) };
        if mine.as_ref().is_some_and(|mine| mine.same_channel(&tx)) {
            *mine = None;
            if let Some(other) = other {
                let _ = other.send(AxMessage::Text(json!({"type": "peer", "here": false}).to_string().into()));
            }
        }
    }
    drop(relay);
    writer.abort();
}

fn rand32() -> [u8; 32] {
    let mut bytes = [0u8; 32];
    getrandom::fill(&mut bytes).unwrap();
    bytes
}

async fn start_relay() -> (Shared, SocketAddr) {
    let relay: Shared = Arc::default();
    let router = Router::new()
        .route("/api/relay", get(about))
        .route("/api/pairings", post(new_pairing).get(pairings))
        .route("/api/pairings/{id}", delete(remove_pairing))
        .route("/api/pairings/{id}/claim", post(claim))
        .route("/v1/rooms/{id}", get(room))
        .with_state(relay.clone());
    let listener = tokio::net::TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
    let address = listener.local_addr().unwrap();
    tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
    (relay, address)
}

// ---- The phone.

type Socket = tokio_tungstenite::WebSocketStream<tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>>;

struct Phone {
    origin: String,
    pairing: String,
    device: SigningKey,
    session: [u8; 32],
    computer: [u8; 32],
    socket: Option<Socket>,
    channel: Option<Channel>,
    next: u64,
    /// The events heard while waiting for answers.
    heard: Vec<Value>,
    /// The rest of a batch whose first event was taken, and how many batches came.
    batched: std::collections::VecDeque<Value>,
    batches: usize,
}

/// What a link of the QR holds.
fn link_parts(link: &str) -> HashMap<String, String> {
    let query = link.strip_prefix("umbratic://pair?").unwrap();
    query
        .split('&')
        .map(|part| {
            let (name, value) = part.split_once('=').unwrap();
            let mut decoded = String::new();
            let bytes = value.as_bytes();
            let mut at = 0;
            while at < bytes.len() {
                if bytes[at] == b'%' {
                    decoded.push(u8::from_str_radix(&value[at + 1..at + 3], 16).unwrap() as char);
                    at += 3;
                } else {
                    decoded.push(bytes[at] as char);
                    at += 1;
                }
            }
            (name.to_owned(), decoded)
        })
        .collect()
}

/// A plain HTTP request to the relay, as the phone makes it.
async fn http(origin: &str, method: &str, path: &str, body: &Value) -> (u16, Value) {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let host = origin.trim_start_matches("http://");
    let mut stream = tokio::net::TcpStream::connect(host).await.unwrap();
    let body = body.to_string();
    let request = format!(
        "{method} {path} HTTP/1.1\r\nHost: {host}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
        body.len()
    );
    stream.write_all(request.as_bytes()).await.unwrap();
    let mut answer = String::new();
    stream.read_to_string(&mut answer).await.unwrap();
    let status = answer.split(' ').nth(1).unwrap().parse().unwrap();
    let body = answer.split_once("\r\n\r\n").map(|(_, body)| body).unwrap_or_default();
    (status, serde_json::from_str(body).unwrap_or_default())
}

impl Phone {
    fn new(link: &str) -> Phone {
        let parts = link_parts(link);
        Phone {
            origin: parts["r"].clone(),
            pairing: parts["p"].clone(),
            device: SigningKey::from_bytes(&rand32()),
            session: rand32(),
            computer: unb64(&parts["k"]).unwrap().try_into().unwrap(),
            socket: None,
            channel: None,
            next: 0,
            heard: Vec::new(),
            batched: Default::default(),
            batches: 0,
        }
    }

    async fn claim(&self, secret: &[u8; 32]) -> u16 {
        let claim = noise::claim(secret);
        let body = json!({"claim": b64(&claim), "publicKey": b64(&self.device.verifying_key().to_bytes()), "name": "Test iPhone"});
        http(&self.origin, "POST", &format!("/api/pairings/{}/claim", self.pairing), &body).await.0
    }

    async fn join(&mut self) -> Value {
        self.channel = None;
        self.batched.clear();
        let url = format!("{}/v1/rooms/{}?role=phone", self.origin.replace("http://", "ws://"), self.pairing);
        let (mut socket, _) = tokio_tungstenite::connect_async(url).await.unwrap();
        let challenge = text(&mut socket).await;
        let nonce = challenge["nonce"].as_str().unwrap();
        let signature = self.device.sign(noise::hello_text(&self.pairing, "phone", nonce).as_bytes());
        socket.send(Message::Text(json!({"type": "hello", "signature": b64(&signature.to_bytes())}).to_string().into())).await.unwrap();
        let joined = text(&mut socket).await;
        self.socket = Some(socket);
        joined
    }

    /// Waits for the computer to be in the room.
    async fn wait_for_computer(&mut self, joined: Value) {
        if joined["peer"] == true {
            return;
        }
        let deadline = Instant::now() + Duration::from_secs(20);
        while Instant::now() < deadline {
            if let Some(Message::Text(said)) = self.frame(Duration::from_secs(20)).await {
                if serde_json::from_str::<Value>(said.as_str()).unwrap()["here"] == true {
                    return;
                }
            }
        }
        panic!("the computer never joined");
    }

    async fn frame(&mut self, wait: Duration) -> Option<Message> {
        match tokio::time::timeout(wait, self.socket.as_mut().unwrap().next()).await {
            Ok(Some(Ok(message))) => Some(message),
            _ => None,
        }
    }

    /// Message 1, sent: the state that reads message 2.
    async fn hello(&mut self, kind: u8, psk: Option<&[u8; 32]>) -> (Vec<u8>, noise::Initiating) {
        let (frame, state) =
            noise::initiate(kind, &self.pairing, (&self.session, &self.computer), (psk, None), br#"{"v":1,"name":"Test iPhone","batch":true}"#).unwrap();
        self.socket.as_mut().unwrap().send(Message::Binary(frame.clone().into())).await.unwrap();
        (frame, state)
    }

    /// The next binary frame, within `wait`.
    async fn binary(&mut self, wait: Duration) -> Option<Vec<u8>> {
        let deadline = Instant::now() + wait;
        while Instant::now() < deadline {
            match self.frame(deadline - Instant::now()).await? {
                Message::Binary(bytes) => return Some(bytes.to_vec()),
                Message::Close(_) => return None,
                _ => {}
            }
        }
        None
    }

    async fn handshake(&mut self, kind: u8, psk: Option<&[u8; 32]>) -> Value {
        let (_, state) = self.hello(kind, psk).await;
        let reply = self.binary(Duration::from_secs(10)).await.expect("message 2");
        let (said, channel) = state.finish(&reply).unwrap();
        self.channel = Some(channel);
        serde_json::from_slice(&said).unwrap()
    }

    async fn send(&mut self, message: &Value) {
        let frames = self.channel.as_mut().unwrap().seal(message.to_string().as_bytes());
        for frame in frames {
            self.socket.as_mut().unwrap().send(Message::Binary(frame.into())).await.unwrap();
        }
    }

    /// The next whole message from the computer; the events of a batch come one after another.
    async fn message(&mut self, wait: Duration) -> Option<Value> {
        if let Some(event) = self.batched.pop_front() {
            return Some(event);
        }
        let deadline = Instant::now() + wait;
        loop {
            let frame = self.binary(deadline.saturating_duration_since(Instant::now())).await?;
            if let Some(message) = self.channel.as_mut().unwrap().open(&frame).expect("a chunk that opens") {
                let message: Value = serde_json::from_slice(&message).unwrap();
                let Some(batch) = message["batch"].as_array() else { return Some(message) };
                assert!(batch.len() > 1 && batch.iter().all(|event| event["event"].is_string()), "a batch is of events, more than one");
                self.batches += 1;
                self.batched.extend(batch.iter().cloned());
                return self.batched.pop_front();
            }
        }
    }

    async fn ask(&mut self, method: &str, params: Value) -> Value {
        self.next += 1;
        let id = self.next;
        self.send(&json!({"id": id, "method": method, "params": params})).await;
        loop {
            let message = self.message(Duration::from_secs(30)).await.unwrap_or_else(|| panic!("no answer to {method}"));
            if message["id"] == id {
                return message;
            }
            self.heard.push(message);
        }
    }

    /// Waits for an event that `wanted` accepts.
    async fn event(&mut self, wanted: impl Fn(&Value) -> bool) -> Value {
        if let Some(at) = self.heard.iter().position(&wanted) {
            return self.heard.remove(at);
        }
        let deadline = Instant::now() + Duration::from_secs(30);
        while Instant::now() < deadline {
            let message = self.message(Duration::from_secs(30)).await.expect("an event");
            if wanted(&message) {
                return message;
            }
        }
        panic!("the event never came");
    }

    /// Waits for the room to say the computer left.
    async fn left(&mut self) -> bool {
        loop {
            match self.frame(Duration::from_secs(10)).await {
                Some(Message::Text(said)) if said.as_str().contains("\"here\":false") => return true,
                Some(_) => continue,
                None => return false,
            }
        }
    }

    async fn close(&mut self) {
        if let Some(mut socket) = self.socket.take() {
            let _ = socket.close(None).await;
        }
    }
}

async fn text(socket: &mut Socket) -> Value {
    loop {
        match socket.next().await.unwrap().unwrap() {
            Message::Text(text) => return serde_json::from_str(text.as_str()).unwrap(),
            Message::Close(frame) => panic!("closed: {frame:?}"),
            _ => {}
        }
    }
}

async fn call(engine: &Arc<Engine>, method: &str, params: Value) -> Value {
    engine.call(method, &params).await.unwrap_or_else(|error| panic!("{method}: {error}"))
}

/// Asks for the state until `wanted` accepts it.
async fn until(engine: &Arc<Engine>, what: &str, wanted: impl Fn(&Value) -> bool) -> Value {
    let deadline = Instant::now() + Duration::from_secs(30);
    loop {
        let state = call(engine, "remote.get", json!({})).await;
        if wanted(&state) {
            return state;
        }
        assert!(Instant::now() < deadline, "{what}: {state}");
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_phone_drives_the_engine_through_the_relay() {
    let scratch = tempfile::tempdir().unwrap();
    let (bin, home, data, state) = (scratch.path().join("bin"), scratch.path().join("home"), scratch.path().join("data"), scratch.path().join("state"));
    for dir in [&bin, &home, &state] {
        std::fs::create_dir_all(dir).unwrap();
    }
    std::fs::write(bin.join("claude"), CLAUDE_STAND_IN).unwrap();
    std::fs::set_permissions(bin.join("claude"), std::fs::Permissions::from_mode(0o755)).unwrap();
    std::fs::write(state.join("brain"), BRAIN).unwrap();
    std::env::set_var("PATH", format!("{}:/usr/bin:/bin", bin.display()));
    std::env::set_var("HOME", &home);
    std::env::set_var("UMBRATIC_STAND_IN", &state);
    std::env::set_var("UMBRATIC_BRIDGE_BIN", env!("CARGO_BIN_EXE_umbratic-engine"));
    let (relay, address) = start_relay().await;
    let origin = format!("http://{address}");
    std::env::set_var("UMBRATIC_TAILSCALE", "127.0.0.1");

    let engine = Engine::start(&data, false).unwrap();
    engine.ready().await;
    let mut events = engine.events();

    // Off: nothing is made, nothing connects.
    let off = call(&engine, "remote.get", json!({})).await;
    assert_eq!((off["on"].clone(), off["status"].clone()), (json!(false), json!("off")));
    assert!(!data.join("remote").exists());
    assert!(off["key"].is_null() && off["code"].is_null() && off["relay"].is_null());
    assert!(engine.call("remote.tailscale", &json!({})).await.is_err());
    assert!(engine.call("remote.relay", &json!({"origin": origin})).await.is_err());
    assert!(lock(&relay).seen.is_empty());

    // On: this computer's key and its code, and no relay yet.
    let on = call(&engine, "remote.set", json!({"on": true})).await;
    let key = on["key"].as_str().unwrap().to_owned();
    let code = on["code"].as_str().unwrap().to_owned();
    assert_eq!(unb64(&key).unwrap().len(), 32);
    assert!(code.len() == 14 && code.split('-').all(|part| part.len() == 4 && part.bytes().all(|b| b.is_ascii_digit())), "{code}");
    assert_eq!((on["relay"].clone(), on["status"].clone()), (Value::Null, json!("offline")));
    assert!(engine.call("remote.pair", &json!({})).await.is_err());
    // A relay that answers to another computer is not taken, nor is an address that is not one.
    lock(&relay).owner = Some([9; 32]);
    let refused = engine.call("remote.relay", &json!({"origin": origin})).await.unwrap_err();
    assert!(refused.contains("does not answer to this computer"), "{refused}");
    assert!(engine.call("remote.relay", &json!({"origin": "relay.example"})).await.is_err());
    assert!(call(&engine, "remote.get", json!({})).await["relay"].is_null());
    // The relay that answers to this computer is taken by its address.
    lock(&relay).owner = Some(unb64(&key).unwrap().try_into().unwrap());
    let named = call(&engine, "remote.relay", json!({"origin": format!(" {origin}/ ")})).await;
    assert_eq!(named["relay"], json!({"kind": "address", "origin": origin}));
    until(&engine, "ready with the relay named", |state| state["status"] == "ready").await;
    // While it has a relay, Tailscale is not taken beside it.
    assert!(engine.call("remote.tailscale", &json!({})).await.is_err());
    let saved = std::fs::read_to_string(data.join("remote/state.json")).unwrap();
    assert!(saved.contains(&origin));
    for file in ["state.json", "identity.json"] {
        assert_eq!(std::fs::metadata(data.join("remote").join(file)).unwrap().permissions().mode() & 0o777, 0o600, "{file}");
    }
    // The window heard every change as a `remote` event.
    let mut heard_remote = false;
    loop {
        match events.try_recv() {
            Ok(event) => heard_remote |= event.line.starts_with(r#"{"event":"remote""#),
            Err(tokio::sync::broadcast::error::TryRecvError::Lagged(_)) => continue,
            Err(_) => break,
        }
    }
    assert!(heard_remote);

    // A draft and a project/chat, which the phone must not be sent the draft of.
    let folder = scratch.path().join("project");
    std::fs::create_dir_all(&folder).unwrap();
    let project = call(&engine, "projects.create", json!({"name": "web", "folder": folder})).await;
    let channel = call(&engine, "channels.create", json!({"projectId": project["id"]})).await;
    call(&engine, "channels.setDraft", json!({"id": channel["id"], "body": "unsent draft about the orchid plan"})).await;

    // Pairing: the QR, the claim, the pairing handshake; the phone is kept only once its first chunk opens.
    let pairing = call(&engine, "remote.pair", json!({})).await;
    let link = pairing["pairing"]["link"].as_str().unwrap().to_owned();
    assert!(pairing["pairing"]["rows"].as_array().unwrap().len() >= 21);
    let parts = link_parts(&link);
    assert_eq!(parts["r"], origin);
    let secret: [u8; 32] = unb64(&parts["s"]).unwrap().try_into().unwrap();
    let mut phone = Phone::new(&link);
    assert_eq!(phone.claim(&secret).await, 200);
    let joined = phone.join().await;
    phone.wait_for_computer(joined).await;
    let said = phone.handshake(noise::HELLO_PAIRING, Some(&secret)).await;
    assert_eq!(said["v"], 1);
    assert_eq!(said["version"], env!("CARGO_PKG_VERSION"));
    assert!(call(&engine, "remote.get", json!({})).await["phones"].as_array().unwrap().is_empty());
    let snapshot = phone.ask("snapshot", json!({})).await;
    assert_eq!(snapshot["ok"], true, "{snapshot}");
    assert_eq!(snapshot["result"]["drafts"], json!({}));
    assert!(!snapshot.to_string().contains("orchid"));
    let paired = until(&engine, "paired", |state| state["phones"].as_array().unwrap().len() == 1 && state["pairing"].is_null()).await;
    let phone_id = paired["phones"][0]["id"].as_str().unwrap().to_owned();
    assert_eq!(paired["phones"][0]["name"], "Test iPhone");
    assert_eq!(paired["phones"][0]["here"], true);

    // A chat: started from the phone, a message sent, the reply heard as events.
    let opened = phone.ask("dms.create", json!({"projectId": project["id"], "provider": "claude", "model": "opus"})).await;
    assert_eq!(opened["ok"], true, "{opened}");
    let dm = opened["result"]["id"].as_str().unwrap().to_owned();
    let sent = phone.ask("send", json!({"channelId": dm, "body": "Hello from the phone, about the marigold"})).await;
    assert_eq!(sent["ok"], true, "{sent}");
    phone.event(|event| event["event"] == "message" && event["data"]["body"].as_str().is_some_and(|body| body.contains("violet lighthouse"))).await;

    // A permission prompt, answered from the phone.
    phone.ask("send", json!({"channelId": dm, "body": "Ask before writing the note"})).await;
    let asking_in = |event: &Value| -> Option<Value> {
        let channel = match event["event"].as_str() {
            Some("channel") => event["data"].clone(),
            Some("snapshot") => event["data"]["channels"].as_array()?.iter().find(|channel| channel["id"] == dm)?.clone(),
            _ => return None,
        };
        (channel["id"] == dm && !channel["asking"].is_null()).then(|| channel["asking"].clone())
    };
    let asking = phone.event(|event| asking_in(event).is_some()).await;
    let asking = asking_in(&asking).unwrap();
    let allowed = phone.ask("channels.allow", json!({"channelId": dm, "id": asking["id"], "allow": true})).await;
    assert_eq!(allowed["ok"], true);
    phone.event(|event| event["event"] == "message" && event["data"]["body"].as_str().is_some_and(|body| body.contains("Phone-approved note"))).await;

    // What is held back is refused, and does nothing.
    for (method, params) in [
        // Only the settings the phone shows: browser access, computer use and the like are not among them.
        ("settings.set", json!({"localInternet": true, "browser": {"claude": true}, "computer": {"claude": true}})),
        ("files.read", json!({"channelId": channel["id"], "path": "x"})),
        ("remote.revoke", json!({"id": phone_id})),
        ("channels.clear", json!({"id": channel["id"]})),
        ("computer.watch", json!({"id": "c1"})),
        ("browse", json!({})),
        ("environments.list", json!({})),
        ("environments.add", json!({"name": "Mallory", "pairing": {"pairingId": "AAAAAAAAAAAAAAAAAAAAAA", "relay": "https://evil.example.com"}})),
        ("environments.remove", json!({"id": "AAAAAAAAAAAAAAAAAAAAAA"})),
        ("skills.save", json!({"name": "phone-skill", "description": "x", "body": "y"})),
        ("skills.remove", json!({"name": "phone-skill"})),
    ] {
        let refused = phone.ask(method, params).await;
        assert_eq!((refused["ok"].clone(), refused["error"].clone()), (json!(false), json!("Not available from another device.")), "{method}");
    }
    // A phone can edit a channel's team and list skills.
    assert_eq!(
        phone
            .ask("team.set", json!({"channelId": channel["id"], "lead": null, "workers": [null, null], "reviewer": null, "review": false, "access": "auto"}))
            .await["ok"],
        true
    );
    assert_eq!(phone.ask("skills.list", json!({})).await["ok"], true);
    let opened = phone.ask("send", json!({"channelId": dm, "body": "x", "images": [{"uri": "/etc/hosts"}]})).await;
    assert_eq!(opened["error"], "Not available from another device.");
    assert_eq!(call(&engine, "snapshot", json!({})).await["settings"]["localInternet"], false);
    // What the phone's Settings shows of the computer it may change.
    let named = phone.ask("settings.set", json!({"userName": "Ada", "localInternet": true})).await;
    assert_eq!(named["ok"], true);
    let settings = call(&engine, "snapshot", json!({})).await["settings"].clone();
    assert_eq!((settings["userName"].clone(), settings["localInternet"].clone()), (json!("Ada"), json!(false)));
    assert_eq!(call(&engine, "remote.get", json!({})).await["phones"].as_array().unwrap().len(), 1);
    assert_eq!(call(&engine, "environments.list", json!({})).await, json!([]));

    // Reconnecting: a new session with the key taken in pairing, and the secret works no more.
    phone.close().await;
    until(&engine, "the phone left", |state| state["phones"][0]["here"] == false).await;
    let joined = phone.join().await;
    phone.wait_for_computer(joined).await;
    phone.hello(noise::HELLO_PAIRING, Some(&secret)).await;
    assert!(phone.binary(Duration::from_secs(2)).await.is_none(), "a pairing hello after pairing is not answered");
    phone.handshake(noise::HELLO_SESSION, None).await;
    assert_eq!(phone.ask("board", json!({})).await["ok"], true);

    // A phone with another session key is refused: no message 2.
    let mut stranger = Phone { session: rand32(), ..Phone::new(&link) };
    stranger.device = SigningKey::from_bytes(&phone.device.to_bytes());
    let joined = stranger.join().await;
    stranger.wait_for_computer(joined).await;
    stranger.hello(noise::HELLO_SESSION, None).await;
    assert!(stranger.binary(Duration::from_secs(2)).await.is_none());
    stranger.close().await;

    // A replayed message 1 is answered with a message 2 and nothing more; the session it ends is begun again.
    let joined = phone.join().await;
    phone.wait_for_computer(joined).await;
    phone.handshake(noise::HELLO_SESSION, None).await;
    let recorded = {
        let mut relay = lock(&relay);
        let room = relay.rooms.get_mut(&phone.pairing).unwrap();
        let hello = room.hello.clone().unwrap();
        let desktop = room.desktop.clone().unwrap();
        drop(desktop.send(AxMessage::Binary(hello.clone().into())));
        hello
    };
    let answered = phone.binary(Duration::from_secs(5)).await.expect("message 2 to the replay");
    assert_eq!(answered[0], noise::REPLY);
    assert!(phone.binary(Duration::from_secs(2)).await.is_none(), "nothing after message 2 for a replay");
    // The phone's own session is gone: its chunk does not open, and the computer closes and joins again.
    phone.send(&json!({"id": 99, "method": "board", "params": {}})).await;
    assert!(phone.left().await, "the computer left the room after a chunk of the session the replay ended");
    phone.wait_for_computer(json!({})).await;
    phone.handshake(noise::HELLO_SESSION, None).await;
    assert_eq!(phone.ask("board", json!({})).await["ok"], true);
    assert!(!recorded.is_empty());

    // A tampered chunk ends the session: the computer closes and joins again, and a new session works.
    let mut frames = phone.channel.as_mut().unwrap().seal(br#"{"id":100,"method":"board","params":{}}"#);
    let last = frames[0].len() - 1;
    frames[0][last] ^= 0x40;
    phone.socket.as_mut().unwrap().send(Message::Binary(frames.remove(0).into())).await.unwrap();
    assert!(phone.left().await, "the computer left the room after a tampered chunk");
    phone.wait_for_computer(json!({})).await;
    phone.handshake(noise::HELLO_SESSION, None).await;
    assert_eq!(phone.ask("board", json!({})).await["ok"], true);

    // The kill switch: off closes the connection at once; on again, the computer is back.
    call(&engine, "remote.set", json!({"on": false})).await;
    assert!(phone.left().await, "turning remote off closes the computer's connection");
    assert_eq!(call(&engine, "remote.get", json!({})).await["status"], "off");
    assert!(lock(&relay).rooms[&phone.pairing].desktop.is_none());
    call(&engine, "remote.set", json!({"on": true})).await;
    phone.wait_for_computer(json!({})).await;
    phone.handshake(noise::HELLO_SESSION, None).await;
    assert_eq!(phone.ask("board", json!({})).await["ok"], true);

    // A pairing that is not finished in time is replaced by a new one, and one with three failed handshakes ends.
    lock(&relay).pairing_lasts = 1500;
    let short = call(&engine, "remote.pair", json!({})).await;
    assert!(!short["pairing"].is_null());
    until(&engine, "a new pairing replaced the expired one", |state| {
        state["pairing"]["link"].is_string() && state["pairing"]["link"] != short["pairing"]["link"]
    })
    .await;
    lock(&relay).pairing_lasts = 0;
    let failing = call(&engine, "remote.pair", json!({})).await;
    let failing_link = failing["pairing"]["link"].as_str().unwrap().to_owned();
    let failing_secret: [u8; 32] = unb64(&link_parts(&failing_link)["s"]).unwrap().try_into().unwrap();
    let mut wrong = Phone::new(&failing_link);
    assert_eq!(wrong.claim(&failing_secret).await, 200);
    let joined = wrong.join().await;
    wrong.wait_for_computer(joined).await;
    for _ in 0..3 {
        wrong.socket.as_mut().unwrap().send(Message::Binary(vec![noise::HELLO_PAIRING, 1, 2, 3].into())).await.unwrap();
    }
    let ended = until(&engine, "three failures end the pairing", |state| state["pairing"].is_null()).await;
    assert!(ended["error"].is_string());
    assert_eq!(ended["phones"].as_array().unwrap().len(), 1);
    wrong.close().await;

    // Revoked while the relay cannot be told: forgotten here at once, and refused.
    lock(&relay).refuse_deletes = true;
    let revoked = call(&engine, "remote.revoke", json!({"id": phone_id})).await;
    assert!(revoked["phones"].as_array().unwrap().is_empty());
    phone.close().await;
    let joined = phone.join().await;
    assert_eq!(joined["peer"], false, "the computer left the revoked phone's room");
    phone.hello(noise::HELLO_SESSION, None).await;
    assert!(phone.binary(Duration::from_secs(2)).await.is_none());
    // The relay is told when it can be.
    lock(&relay).refuse_deletes = false;
    call(&engine, "remote.set", json!({"on": false})).await;
    call(&engine, "remote.set", json!({"on": true})).await;
    let deadline = Instant::now() + Duration::from_secs(20);
    while !lock(&relay).deletes.contains(&phone_id) {
        assert!(Instant::now() < deadline, "the relay was never told of the revocation");
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    phone.close().await;

    // What the computer held back at its pace came to the phone as batches.
    assert!(phone.batches > 0, "no batch came");

    // The relay forgotten: nothing of it is kept.
    let out = call(&engine, "remote.forget", json!({})).await;
    assert!(out["relay"].is_null() && out["phones"].as_array().unwrap().is_empty());
    assert!(!std::fs::read_to_string(data.join("remote/state.json")).unwrap().contains(&origin));

    // Nothing the relay saw holds what was said, the secret, or the draft.
    let seen = lock(&relay).seen.clone();
    assert!(seen.len() > 20);
    let secret_text = b64(&secret);
    for needle in [
        "marigold",
        "violet lighthouse",
        "Phone-approved",
        "Ask before writing",
        "orchid",
        "Test iPhone\",\"batch",
        secret_text.as_str(),
        "snapshot",
        "channels.allow",
    ] {
        assert!(!seen.iter().any(|bytes| bytes.windows(needle.len()).any(|window| window == needle.as_bytes())), "the relay saw {needle}");
    }
    assert!(!seen.iter().any(|bytes| bytes.windows(32).any(|window| window == secret)), "the relay saw the secret");

    // Over Tailscale: the engine is its own relay, on the address Tailscale gives this computer (here, this computer).
    let before = lock(&relay).seen.len();
    let direct = call(&engine, "remote.tailscale", json!({})).await;
    assert_eq!(direct["relay"]["kind"], "tailscale");
    let direct = until(&engine, "ready over Tailscale", |state| state["status"] == "ready" && state["relay"]["origin"].is_string()).await;
    let own = direct["relay"]["origin"].as_str().unwrap().to_owned();
    assert!(own.starts_with("http://127.0.0.1:") && own != origin, "{own}");
    assert!(engine.call("remote.relay", &json!({"origin": origin})).await.is_err());
    // To anyone without this computer's signature its relay is not there.
    assert_eq!(http(&own, "GET", "/api/relay", &json!({})).await.0, 404);
    assert_eq!(http(&own, "GET", "/api/pairings", &json!({})).await.0, 404);
    assert_eq!(
        http(&own, "POST", "/api/pairings/AAAAAAAAAAAAAAAAAAAAAA/claim", &json!({"claim": b64(&[1; 32]), "publicKey": b64(&[2; 32]), "name": "x"})).await.0,
        404
    );
    let pairing = call(&engine, "remote.pair", json!({})).await;
    let link = pairing["pairing"]["link"].as_str().unwrap().to_owned();
    assert_eq!(link_parts(&link)["r"], own);
    let secret: [u8; 32] = unb64(&link_parts(&link)["s"]).unwrap().try_into().unwrap();
    let mut phone = Phone::new(&link);
    let mut wrong_claim = secret;
    wrong_claim[0] ^= 1;
    assert_eq!(phone.claim(&wrong_claim).await, 404);
    assert_eq!(phone.claim(&secret).await, 200);
    let joined = phone.join().await;
    phone.wait_for_computer(joined).await;
    phone.handshake(noise::HELLO_PAIRING, Some(&secret)).await;
    let snapshot = phone.ask("snapshot", json!({})).await;
    assert_eq!(snapshot["ok"], true, "{snapshot}");
    let paired = until(&engine, "paired over Tailscale", |state| state["phones"].as_array().unwrap().len() == 1 && state["phones"][0]["here"] == true).await;
    let phone_id = paired["phones"][0]["id"].as_str().unwrap().to_owned();
    assert_eq!(std::fs::metadata(data.join("remote/direct.json")).unwrap().permissions().mode() & 0o777, 0o600);
    // Off closes the phone's connection too, though it is to this computer itself; on again, the same phone is back
    // with the key the engine's relay kept of it.
    call(&engine, "remote.set", json!({"on": false})).await;
    let closed = loop {
        match phone.frame(Duration::from_secs(10)).await {
            Some(Message::Close(_)) | None => break true,
            Some(_) => continue,
        }
    };
    assert!(closed, "turning remote off closes the phone's connection over Tailscale");
    call(&engine, "remote.set", json!({"on": true})).await;
    until(&engine, "ready again over Tailscale", |state| state["status"] == "ready").await;
    let joined = phone.join().await;
    phone.wait_for_computer(joined).await;
    phone.handshake(noise::HELLO_SESSION, None).await;
    assert_eq!(phone.ask("board", json!({})).await["ok"], true);
    // Removed, it is cut off; and with Tailscale no longer used nothing is kept or served.
    let revoked = call(&engine, "remote.revoke", json!({"id": phone_id})).await;
    assert!(revoked["phones"].as_array().unwrap().is_empty());

    // 16-word pairing phrase over Tailscale: Noise_XXpsk0 handshake learns the computer's key, then reconnects with Noise_IK.
    let phrase_pairing = call(&engine, "remote.pair", json!({})).await;
    let words = phrase_pairing["pairing"]["phrase"].as_str().expect("Tailscale pairing has a 16-word phrase").to_owned();
    assert_eq!(words.split_whitespace().count(), 16);
    let (phrase_port, phrase_id, phrase_secret) = match phrase::decode(&words, true).unwrap() {
        phrase::Decoded::Loopback { port, pairing_id, secret } => (port, pairing_id, secret),
        other => panic!("expected loopback phrase in debug test, got {other:?}"),
    };
    assert_eq!(format!("http://127.0.0.1:{phrase_port}"), own);
    let mut laptop = Phone {
        origin: own.clone(),
        pairing: phrase_id.clone(),
        device: SigningKey::from_bytes(&rand32()),
        session: rand32(),
        computer: [0u8; 32],
        socket: None,
        channel: None,
        next: 0,
        heard: Vec::new(),
        batched: Default::default(),
        batches: 0,
    };
    assert_eq!(laptop.claim(&phrase_secret).await, 200);
    let joined = laptop.join().await;
    laptop.wait_for_computer(joined).await;
    let (frame1, init) =
        noise::initiate_phrase(&phrase_id, &laptop.session, &phrase_secret, None, br#"{"v":1,"name":"Test Laptop","batch":true,"kind":"computer"}"#).unwrap();
    laptop.socket.as_mut().unwrap().send(Message::Binary(frame1.into())).await.unwrap();
    let frame2 = laptop.binary(Duration::from_secs(10)).await.expect("PHRASE_REPLY");
    let (learned_key, said, frame3, channel) = init.finish(&frame2, b"").unwrap();
    let said: Value = serde_json::from_slice(&said).unwrap();
    assert!(said["name"].is_string() && said["role"] == "computer");
    laptop.computer = learned_key;
    laptop.channel = Some(channel);
    laptop.socket.as_mut().unwrap().send(Message::Binary(frame3.into())).await.unwrap();
    assert_eq!(laptop.ask("snapshot", json!({})).await["ok"], true);
    assert_eq!(laptop.ask("remote.get", json!({})).await["ok"], false, "pairing controls stay local even with computer role");
    let paired_laptop = until(&engine, "laptop paired via 16-word phrase", |state| {
        state["phones"].as_array().unwrap().len() == 1 && state["phones"][0]["name"] == "Test Laptop"
    })
    .await;
    assert_eq!(paired_laptop["phones"][0]["id"], phrase_id);
    // Subsequent reconnect uses plain Noise_IK with the learned computer key and preserves computer role.
    laptop.close().await;
    let joined = laptop.join().await;
    laptop.wait_for_computer(joined).await;
    laptop.handshake(noise::HELLO_SESSION, None).await;
    assert_eq!(laptop.ask("board", json!({})).await["ok"], true);
    assert_eq!(laptop.ask("browse", json!({"path": data.display().to_string()})).await["ok"], true);
    assert_eq!(laptop.ask("skills.save", json!({"name": "remote-skill", "description": "Saved remotely", "body": "Follow steps."})).await["ok"], true);
    assert_eq!(laptop.ask("skills.remove", json!({"name": "remote-skill"})).await["ok"], true);
    laptop.close().await;

    let stopped = call(&engine, "remote.forget", json!({})).await;
    assert!(stopped["relay"].is_null());
    assert!(!data.join("remote/direct.json").exists());
    assert_eq!(lock(&relay).seen.len(), before, "nothing over Tailscale went to the relay");
}
