//! The relay the engine is for itself over Tailscale (`docs/remote.md`, Over Tailscale): the same requests and the
//! same rooms a relay has, served by the engine on this computer's Tailscale address.

use std::collections::HashMap;
use std::net::{IpAddr, Ipv4Addr};
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Duration;

use axum::extract::ws::{CloseFrame, Message, WebSocket, WebSocketUpgrade};
use axum::extract::{Path as UrlPath, Query, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::{delete, get, post};
use axum::Router;
use ed25519_dalek::{Signature, Verifier, VerifyingKey};
use futures_util::{SinkExt, StreamExt};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use tokio::io::AsyncReadExt;
use tokio::net::TcpListener;
use tokio::sync::{mpsc, Notify};

use super::{b64, cut, key32, noise, now, random32, relay, unb64, write_private};

const MAX_FRAME_BYTES: usize = 65536;
const PAIRING_LASTS: i64 = 24 * 60 * 60 * 1000;
const MAX_UNCLAIMED: usize = 8;
const CLOCK_SKEW: i64 = 5 * 60 * 1000;
const MAX_BODY: usize = 16 * 1024;
const PROVES_WITHIN: Duration = Duration::from_secs(10);
const MAX_WAITING: usize = 4;
const IDLE_TIMEOUT: Duration = Duration::from_secs(45);
const WRITE_TIMEOUT: Duration = Duration::from_secs(15);
const OUTBOUND_CAPACITY: usize = 2048;

pub fn in_tailnet(ip: Ipv4Addr) -> bool {
    ip.octets()[0] == 100 && (64..128).contains(&ip.octets()[1])
}

pub(super) fn tailscale_programs() -> Vec<PathBuf> {
    let mut found: Vec<PathBuf> = std::env::var_os("PATH")
        .map(|p| std::env::split_paths(&p).map(|d| d.join(if cfg!(windows) { "tailscale.exe" } else { "tailscale" })).collect())
        .unwrap_or_default();
    if cfg!(target_os = "macos") {
        found.extend(["/Applications/Tailscale.app/Contents/MacOS/Tailscale", "/opt/homebrew/bin/tailscale", "/usr/local/bin/tailscale"].map(PathBuf::from));
    } else if cfg!(windows) {
        found.push(
            std::env::var_os("ProgramFiles").map(PathBuf::from).unwrap_or_else(|| PathBuf::from("C:\\Program Files")).join("Tailscale").join("tailscale.exe"),
        );
    } else {
        found.extend(["/usr/bin/tailscale", "/usr/local/bin/tailscale"].map(PathBuf::from));
    }
    let mut unique = Vec::new();
    for p in found {
        if p.is_file() && !unique.contains(&p) {
            unique.push(p);
        }
    }
    unique
}

fn tailscale_cli_env() -> Vec<(String, std::ffi::OsString)> {
    let mut env: Vec<_> = ["PATH", "HOME", "SystemRoot", "windir", "ProgramData", "LOCALAPPDATA"]
        .into_iter()
        .filter_map(|k| Some((k.to_owned(), std::env::var_os(k)?)))
        .collect();
    env.push(("TAILSCALE_BE_CLI".to_owned(), std::ffi::OsString::from("1")));
    env
}

pub(super) async fn tailscale_said(program: &Path, arguments: &[&str], within: Duration) -> Option<String> {
    let args: Vec<_> = arguments.iter().map(std::ffi::OsString::from).collect();
    let mut asked = crate::providers::start_process(program, &args, &tailscale_cli_env(), None, (Stdio::null(), Stdio::piped(), Stdio::piped()))
        .map_err(|e| crate::log_warn!("remote", "could not start Tailscale CLI at {}: {e}", program.display()))
        .ok()?;
    let (mut said, mut stderr) = (String::new(), String::new());
    let (mut out_pipe, mut err_pipe) = (asked.child.stdout.take(), asked.child.stderr.take());
    let ended = tokio::time::timeout(within, async {
        let ((), (), status) = tokio::join!(
            async {
                if let Some(ref mut o) = out_pipe {
                    let _ = o.read_to_string(&mut said).await;
                }
            },
            async {
                if let Some(ref mut e) = err_pipe {
                    let _ = e.read_to_string(&mut stderr).await;
                }
            },
            asked.child.wait()
        );
        status
    })
    .await;
    asked.ended();
    match ended {
        Ok(Ok(status)) if status.success() => Some(said),
        Ok(Ok(status)) => {
            crate::log_warn!("remote", "Tailscale CLI at {} exited with {status}: {}", program.display(), stderr.trim());
            None
        }
        Ok(Err(e)) => {
            crate::log_warn!("remote", "Tailscale CLI at {} failed: {e}", program.display());
            None
        }
        Err(_) => {
            crate::log_warn!("remote", "Tailscale CLI at {} timed out", program.display());
            None
        }
    }
}

fn tailnet_ip_in(said: &str) -> Option<Ipv4Addr> {
    said.lines().find_map(|l| l.trim().parse::<Ipv4Addr>().ok()).filter(|ip| in_tailnet(*ip))
}

async fn tailscale_address_with(programs: &[PathBuf]) -> Option<Ipv4Addr> {
    for program in programs {
        if let Some(said) = tailscale_said(program, &["ip", "-4"], Duration::from_secs(5)).await {
            if let Some(ip) = tailnet_ip_in(&said) {
                return Some(ip);
            }
            crate::log_warn!("remote", "Tailscale CLI at {} returned no tailnet IPv4 (stdout: {:?})", program.display(), said.trim());
        }
    }
    #[cfg(not(windows))]
    {
        let socket = std::net::UdpSocket::bind((Ipv4Addr::UNSPECIFIED, 0)).ok()?;
        socket.connect((Ipv4Addr::new(100, 100, 100, 100), 53)).ok()?;
        match socket.local_addr().ok()?.ip() {
            IpAddr::V4(ip) => in_tailnet(ip).then_some(ip),
            IpAddr::V6(_) => None,
        }
    }
    #[cfg(windows)]
    None
}

fn dns_name_from_status(status: &Value) -> Option<String> {
    let raw = status["Self"]["DNSName"].as_str()?.trim().trim_end_matches('.');
    (!raw.is_empty()).then(|| raw.to_ascii_lowercase())
}

fn resolve_from_status(status: &Value, host: &str) -> Option<Ipv4Addr> {
    let wanted = host.trim().trim_end_matches('.').to_ascii_lowercase();
    if wanted.is_empty() {
        return None;
    }
    let ip_of = |node: &Value| node["TailscaleIPs"].as_array()?.iter().filter_map(|v| v.as_str()?.parse::<Ipv4Addr>().ok()).find(|ip| in_tailnet(*ip));
    let matches_node = |node: &Value| {
        let dns = node["DNSName"].as_str().unwrap_or_default().trim().trim_end_matches('.').to_ascii_lowercase();
        let name = node["HostName"].as_str().unwrap_or_default().trim().to_ascii_lowercase();
        (!dns.is_empty() && (dns == wanted || dns.split('.').next() == Some(wanted.as_str()))) || (!name.is_empty() && name == wanted)
    };
    let nodes = std::iter::once(&status["Self"]).chain(status["Peer"].as_object().into_iter().flat_map(|m| m.values()));
    nodes.filter(|n| matches_node(n)).find_map(ip_of)
}

async fn tailscale_status_json() -> Option<Value> {
    for program in tailscale_programs() {
        if let Some(said) = tailscale_said(&program, &["status", "--json"], Duration::from_secs(5)).await {
            if let Ok(status) = serde_json::from_str::<Value>(&said) {
                return Some(status);
            }
        }
    }
    None
}

pub async fn tailscale_dns_name() -> Option<String> {
    if cfg!(debug_assertions) {
        if let Ok(dns) = std::env::var("UMBRATIC_TAILSCALE_DNS") {
            let trimmed = dns.trim().trim_end_matches('.').to_ascii_lowercase();
            return (!trimmed.is_empty()).then_some(trimmed);
        }
    }
    dns_name_from_status(&tailscale_status_json().await?)
}

pub async fn resolve_tailnet_host(host: &str) -> Option<Ipv4Addr> {
    let clean = host.trim().trim_end_matches('.');
    if clean.is_empty() || clean.len() > 253 || !clean.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'-')) {
        return None;
    }
    if let Ok(ip) = clean.parse::<Ipv4Addr>() {
        return (in_tailnet(ip) || (cfg!(debug_assertions) && ip.is_loopback())).then_some(ip);
    }
    if cfg!(debug_assertions) && clean.eq_ignore_ascii_case("localhost") {
        return Some(Ipv4Addr::LOCALHOST);
    }
    if let Ok(Ok(addrs)) = tokio::time::timeout(Duration::from_secs(3), tokio::net::lookup_host((clean, 0))).await {
        if let Some(ip) = addrs
            .filter_map(|a| match a.ip() {
                IpAddr::V4(ip) => in_tailnet(ip).then_some(ip),
                IpAddr::V6(_) => None,
            })
            .next()
        {
            return Some(ip);
        }
    }
    resolve_from_status(&tailscale_status_json().await?, clean)
}

pub async fn tailscale_address() -> Option<Ipv4Addr> {
    if cfg!(debug_assertions) {
        if let Some(told) = std::env::var("UMBRATIC_TAILSCALE").ok().and_then(|t| t.parse().ok()) {
            return Some(told);
        }
    }
    tailscale_address_with(&tailscale_programs()).await
}

/// Listens on this computer's Tailscale address, and never one that is not Tailscale's.
pub async fn listen(tailnet: Ipv4Addr, port: u16) -> std::io::Result<TcpListener> {
    if !in_tailnet(tailnet) {
        return Err(std::io::Error::new(std::io::ErrorKind::InvalidInput, "not a Tailscale address"));
    }
    TcpListener::bind((tailnet, port)).await
}

#[derive(Clone, Default)]
struct Pairing {
    claim_hash: String,
    made_at: i64,
    expires_at: i64,
    phone_key: Option<[u8; 32]>,
    phone_name: String,
    paired_at: i64,
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct KeptPairing {
    id: String,
    phone_key: String,
    phone_name: String,
    paired_at: i64,
}

#[derive(Clone)]
struct Peer {
    tx: mpsc::Sender<Message>,
    cancel: Arc<Notify>,
}

impl Peer {
    fn send(&self, message: Message) {
        if self.tx.try_send(message).is_err() {
            self.cancel.notify_one();
        }
    }

    fn close_with(&self, code: u16) {
        let _ = self.tx.try_send(close(code));
        self.cancel.notify_one();
    }
}

#[derive(Default)]
struct Room {
    desktop: Option<Peer>,
    phone: Option<Peer>,
    waiting: usize,
}

#[derive(Default)]
struct Inner {
    pairings: HashMap<String, Pairing>,
    rooms: HashMap<String, Room>,
    shut: bool,
}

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

pub struct Direct {
    owner: [u8; 32],
    path: PathBuf,
    inner: Mutex<Inner>,
}

fn held(direct: &Direct) -> MutexGuard<'_, Inner> {
    direct.inner.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
}

fn reply(status: StatusCode, body: &Value) -> Response {
    (status, [("content-type", "application/json; charset=utf-8"), ("cache-control", "no-store")], body.to_string()).into_response()
}

fn refusal(status: StatusCode, code: &str, message: &str) -> Response {
    reply(status, &json!({"error": {"code": code, "message": message}}))
}

fn not_found() -> Response {
    refusal(StatusCode::NOT_FOUND, "not_found", "Not found.")
}

fn close(code: u16) -> Message {
    Message::Close(Some(CloseFrame { code, reason: "".into() }))
}

impl Direct {
    pub fn new(owner: [u8; 32], folder: &Path) -> Arc<Direct> {
        let path = folder.join("direct.json");
        let kept: Vec<KeptPairing> = std::fs::read_to_string(&path).ok().and_then(|t| serde_json::from_str(&t).ok()).unwrap_or_default();
        let pairings = kept
            .into_iter()
            .filter_map(|k| {
                Some((k.id, Pairing { phone_key: Some(key32(&k.phone_key)?), phone_name: k.phone_name, paired_at: k.paired_at, ..Pairing::default() }))
            })
            .collect();
        Arc::new(Direct { owner, path, inner: Mutex::new(Inner { pairings, ..Inner::default() }) })
    }

    pub fn shut(&self) {
        let mut inner = held(self);
        inner.shut = true;
        for (_, room) in inner.rooms.drain() {
            for end in [room.desktop, room.phone].into_iter().flatten() {
                end.close_with(1001);
            }
        }
    }

    pub fn erase(folder: &Path) {
        let _ = std::fs::remove_file(folder.join("direct.json"));
    }

    fn save(&self, inner: &Inner) {
        let kept: Vec<KeptPairing> = inner
            .pairings
            .iter()
            .filter_map(|(id, p)| Some(KeptPairing { id: id.clone(), phone_key: b64(&p.phone_key?), phone_name: p.phone_name.clone(), paired_at: p.paired_at }))
            .collect();
        let text = serde_json::to_string(&kept).expect("the pairings serialize");
        if let Err(error) = write_private(&self.path, text.as_bytes(), false) {
            crate::log_warn!("remote", "the phones over Tailscale could not be kept: {error}");
        }
    }

    pub async fn serve(self: Arc<Self>, listener: TcpListener) {
        let router = Router::new()
            .route("/api/relay", get(about))
            .route("/api/pairings", post(make).get(list))
            .route("/api/pairings/{id}", delete(remove))
            .route("/api/pairings/{id}/claim", post(claim))
            .route("/v1/rooms/{id}", get(room))
            .fallback(|| async { not_found() })
            .with_state(self);
        let _ = axum::serve(NoDelayListener(listener), router).await;
    }

    fn signed(&self, headers: &HeaderMap, method: &str, path: &str, body: &[u8]) -> bool {
        let Some(proof) = headers.get("authorization").and_then(|v| v.to_str().ok()).and_then(|v| v.strip_prefix("Umbratic ")) else { return false };
        let parts: Vec<&str> = proof.split('.').collect();
        let [key, time, signature] = parts.as_slice() else { return false };
        let (Some(key), Some(sig), Ok(at)) = (key32(key), unb64(signature).and_then(|b| <[u8; 64]>::try_from(b).ok()), time.parse::<i64>()) else {
            return false;
        };
        if key != self.owner || (now() - at).abs() > CLOCK_SKEW {
            return false;
        }
        VerifyingKey::from_bytes(&self.owner)
            .is_ok_and(|owner| owner.verify(relay::request_text(method, path, at, body).as_bytes(), &Signature::from_bytes(&sig)).is_ok())
    }

    pub fn create_pairing(&self, claim_hash: &[u8; 32], preferred_id: Option<&str>) -> (String, i64) {
        let mut inner = held(self);
        let mut waiting: Vec<_> = inner.pairings.iter().filter(|(_, p)| p.phone_key.is_none()).map(|(id, p)| (id.clone(), p.made_at)).collect();
        waiting.sort_by_key(|(_, made_at)| *made_at);
        for (id, _) in waiting.iter().take((waiting.len() + 1).saturating_sub(MAX_UNCLAIMED)) {
            self.forget(&mut inner, id);
        }
        let id = preferred_id.map(str::to_owned).unwrap_or_else(|| b64(&random32()[..16]));
        let made_at = now();
        let expires_at = made_at + PAIRING_LASTS;
        inner.pairings.insert(id.clone(), Pairing { claim_hash: b64(claim_hash), made_at, expires_at, ..Pairing::default() });
        (id, expires_at)
    }

    pub fn list_claimed_ids(&self) -> Vec<String> {
        held(self).pairings.iter().filter(|(_, p)| p.phone_key.is_some()).map(|(id, _)| id.clone()).collect()
    }

    pub fn remove_pairing_direct(&self, id: &str) -> bool {
        let mut inner = held(self);
        let removed = self.forget(&mut inner, id);
        if removed {
            self.save(&inner);
        }
        removed
    }

    fn forget(&self, inner: &mut Inner, id: &str) -> bool {
        let known = inner.pairings.remove(id).is_some();
        if let Some(room) = inner.rooms.remove(id) {
            for end in [room.desktop, room.phone].into_iter().flatten() {
                end.close_with(4403);
            }
        }
        known
    }
}

fn auth_err(headers: &HeaderMap) -> Response {
    if headers.contains_key("authorization") {
        refusal(StatusCode::UNAUTHORIZED, "unauthorized", "This relay does not answer to this computer.")
    } else {
        not_found()
    }
}

async fn about(State(direct): State<Arc<Direct>>, headers: HeaderMap) -> Response {
    if !direct.signed(&headers, "GET", "/api/relay", b"") {
        return auth_err(&headers);
    }
    reply(StatusCode::OK, &json!({"version": "direct", "limits": {"maxFrameBytes": MAX_FRAME_BYTES}, "frames": 0}))
}

async fn make(State(direct): State<Arc<Direct>>, headers: HeaderMap, body: axum::body::Bytes) -> Response {
    if body.len() > MAX_BODY || !direct.signed(&headers, "POST", "/api/pairings", &body) {
        return auth_err(&headers);
    }
    let asked: Value = serde_json::from_slice(&body).unwrap_or_default();
    let Some(claim_hash) = asked["claimHash"].as_str().and_then(key32) else {
        return refusal(StatusCode::BAD_REQUEST, "invalid", "claimHash must be 32 bytes in base64url.");
    };
    let (id, expires_at) = direct.create_pairing(&claim_hash, None);
    reply(StatusCode::OK, &json!({"pairingId": id, "expiresAt": expires_at}))
}

async fn list(State(direct): State<Arc<Direct>>, headers: HeaderMap) -> Response {
    if !direct.signed(&headers, "GET", "/api/pairings", b"") {
        return auth_err(&headers);
    }
    let claimed: Vec<Value> = held(&direct)
        .pairings
        .iter()
        .filter(|(_, p)| p.phone_key.is_some())
        .map(|(id, p)| json!({"pairingId": id, "phoneName": p.phone_name, "pairedAt": p.paired_at}))
        .collect();
    reply(StatusCode::OK, &json!({"pairings": claimed}))
}

async fn remove(State(direct): State<Arc<Direct>>, headers: HeaderMap, UrlPath(id): UrlPath<String>) -> Response {
    if !direct.signed(&headers, "DELETE", &format!("/api/pairings/{id}"), b"") {
        return auth_err(&headers);
    }
    let mut inner = held(&direct);
    if !direct.forget(&mut inner, &id) {
        return refusal(StatusCode::NOT_FOUND, "not_found", "No such pairing.");
    }
    direct.save(&inner);
    reply(StatusCode::OK, &json!({}))
}

async fn claim(State(direct): State<Arc<Direct>>, UrlPath(id): UrlPath<String>, body: axum::body::Bytes) -> Response {
    let refused = || refusal(StatusCode::NOT_FOUND, "not_found", "This pairing code is not valid. Show a new code on your computer.");
    if body.len() > MAX_BODY {
        return refused();
    }
    let asked: Value = serde_json::from_slice(&body).unwrap_or_default();
    let (Some(claim), Some(key)) = (asked["claim"].as_str().and_then(key32), asked["publicKey"].as_str().and_then(key32)) else { return refused() };
    let name = cut(asked["name"].as_str().unwrap_or_default());
    let mut inner = held(&direct);
    let Some(pairing) = inner.pairings.get_mut(&id).filter(|p| p.claim_hash == b64(&Sha256::digest(claim))) else { return refused() };
    if pairing.phone_key == Some(key) {
        return reply(StatusCode::OK, &json!({}));
    }
    if pairing.phone_key.is_some() {
        return refusal(StatusCode::CONFLICT, "taken", "Another phone already used this pairing code.");
    }
    if now() >= pairing.expires_at {
        return refusal(StatusCode::GONE, "expired", "This pairing code has expired. Show a new code on your computer.");
    }
    if name.is_empty() {
        return refusal(StatusCode::BAD_REQUEST, "invalid", "The phone has no name.");
    }
    pairing.phone_key = Some(key);
    pairing.phone_name = name;
    pairing.paired_at = now();
    direct.save(&inner);
    reply(StatusCode::OK, &json!({}))
}

async fn room(
    State(direct): State<Arc<Direct>>,
    UrlPath(id): UrlPath<String>,
    Query(query): Query<HashMap<String, String>>,
    upgrade: WebSocketUpgrade,
) -> Response {
    let role = query.get("role").cloned().unwrap_or_default();
    if role != "desktop" && role != "phone" {
        return not_found();
    }
    {
        let mut inner = held(&direct);
        if inner.shut {
            return not_found();
        }
        if !inner.pairings.contains_key(&id) {
            return upgrade.on_upgrade(|mut socket| async move {
                let _ = socket.send(close(4403)).await;
            });
        }
        let room = inner.rooms.entry(id.clone()).or_default();
        if room.waiting >= MAX_WAITING {
            return refusal(StatusCode::TOO_MANY_REQUESTS, "busy", "Too many devices are joining at once.");
        }
        room.waiting += 1;
    }
    let (failed_direct, failed_id) = (direct.clone(), id.clone());
    upgrade
        .max_message_size(1 << 20)
        .max_frame_size(1 << 20)
        .on_failed_upgrade(move |_| {
            if let Some(room) = held(&failed_direct).rooms.get_mut(&failed_id) {
                room.waiting = room.waiting.saturating_sub(1);
            }
        })
        .on_upgrade(move |socket| in_room(direct, id, role, socket))
}

async fn in_room(direct: Arc<Direct>, id: String, role: String, socket: WebSocket) {
    let (mut out, mut incoming) = socket.split();
    let (tx, mut rx) = mpsc::channel::<Message>(OUTBOUND_CAPACITY);
    let cancel = Arc::new(Notify::new());
    let writer_cancel = Arc::clone(&cancel);
    let mut writer = tokio::spawn(async move {
        while let Some(message) = rx.recv().await {
            let closing = matches!(message, Message::Close(_));
            if !matches!(tokio::time::timeout(WRITE_TIMEOUT, out.send(message)).await, Ok(Ok(()))) || closing {
                break;
            }
        }
        writer_cancel.notify_one();
    });
    let me = Peer { tx: tx.clone(), cancel: Arc::clone(&cancel) };
    let nonce = b64(random32().as_ref());
    let _ = tx.try_send(Message::Text(json!({"type": "challenge", "nonce": nonce}).to_string().into()));
    let proved = match tokio::time::timeout(PROVES_WITHIN, incoming.next()).await {
        Ok(Some(Ok(Message::Text(text)))) if text.len() <= 512 => {
            let hello: Value = serde_json::from_str(text.as_str()).unwrap_or_default();
            let key = if role == "desktop" { Some(direct.owner) } else { held(&direct).pairings.get(&id).and_then(|p| p.phone_key) };
            let sig = hello["signature"].as_str().and_then(unb64).and_then(|b| <[u8; 64]>::try_from(b).ok());
            matches!((key.and_then(|k| VerifyingKey::from_bytes(&k).ok()), sig), (Some(k), Some(s)) if hello["type"] == "hello" && k.verify(noise::hello_text(&id, &role, &nonce).as_bytes(), &Signature::from_bytes(&s)).is_ok())
        }
        _ => false,
    };
    let joined = {
        let mut inner = held(&direct);
        let known = inner.pairings.contains_key(&id) && !inner.shut;
        if let Some(room) = inner.rooms.get_mut(&id) {
            room.waiting = room.waiting.saturating_sub(1);
        }
        (proved && known).then(|| {
            let room = inner.rooms.entry(id.clone()).or_default();
            let (mine, other) = if role == "desktop" { (&mut room.desktop, &room.phone) } else { (&mut room.phone, &room.desktop) };
            if let Some(earlier) = mine.replace(me.clone()) {
                earlier.close_with(4409);
            }
            if let Some(other) = other {
                other.send(Message::Text(json!({"type": "peer", "here": true}).to_string().into()));
            }
            other.is_some()
        })
    };
    let Some(peer) = joined else {
        let _ = tx.try_send(close(if proved { 4403 } else { 4401 }));
        drop(tx);
        if tokio::time::timeout(Duration::from_secs(2), &mut writer).await.is_err() {
            writer.abort();
        }
        return;
    };
    me.send(Message::Text(json!({"type": "joined", "peer": peer, "limits": {"maxFrameBytes": MAX_FRAME_BYTES}}).to_string().into()));
    loop {
        let message = tokio::select! {
            _ = cancel.notified() => break,
            received = tokio::time::timeout(IDLE_TIMEOUT, incoming.next()) => match received {
                Ok(Some(Ok(message))) => message,
                _ => break,
            },
        };
        match message {
            Message::Binary(bytes) if bytes.len() > MAX_FRAME_BYTES => {
                let _ = tx.try_send(close(4413));
                break;
            }
            Message::Binary(bytes) => {
                let inner = held(&direct);
                let Some(room) = inner.rooms.get(&id) else { break };
                match if role == "desktop" { &room.phone } else { &room.desktop } {
                    Some(other) => other.send(Message::Binary(bytes)),
                    None => me.send(Message::Text(json!({"type": "peer", "here": false}).to_string().into())),
                }
            }
            Message::Text(text) if text.as_str() == "ping" => me.send(Message::Text("pong".into())),
            Message::Text(_) => {
                let _ = tx.try_send(close(1008));
                break;
            }
            Message::Close(_) => break,
            Message::Ping(_) | Message::Pong(_) => {}
        }
    }
    if let Some(room) = held(&direct).rooms.get_mut(&id) {
        let (mine, other) = if role == "desktop" { (&mut room.desktop, &room.phone) } else { (&mut room.phone, &room.desktop) };
        if mine.as_ref().is_some_and(|m| m.tx.same_channel(&tx)) {
            *mine = None;
            if let Some(other) = other {
                other.send(Message::Text(json!({"type": "peer", "here": false}).to_string().into()));
            }
        }
    }
    drop((me, tx));
    if tokio::time::timeout(Duration::from_secs(2), &mut writer).await.is_err() {
        writer.abort();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_tailscale_addresses_are_in_the_tailnet() {
        for inside in ["100.64.0.1", "100.101.102.103", "100.127.255.254"] {
            assert!(in_tailnet(inside.parse().unwrap()), "{inside}");
        }
        for outside in ["100.63.255.255", "100.128.0.1", "10.0.0.1", "192.168.1.2", "127.0.0.1", "101.64.0.1"] {
            assert!(!in_tailnet(outside.parse().unwrap()), "{outside}");
        }
    }

    #[test]
    fn tailscale_ip_is_read_with_windows_line_endings() {
        for (input, expected) in [
            ("100.101.102.103\r\n", Some(Ipv4Addr::new(100, 101, 102, 103))),
            ("\u{feff}\r\n100.70.1.2\r\n", Some(Ipv4Addr::new(100, 70, 1, 2))),
            ("192.168.1.2\r\n", None),
            ("", None),
        ] {
            assert_eq!(tailnet_ip_in(input), expected);
        }
    }

    #[test]
    fn claimed_pairings_are_kept_and_read_back() {
        let folder = tempfile::tempdir().unwrap();
        let direct = Direct::new([7; 32], folder.path());
        {
            let mut inner = held(&direct);
            inner
                .pairings
                .insert("claimed".into(), Pairing { phone_key: Some([9; 32]), phone_name: "Ada's iPhone".into(), paired_at: 5, ..Pairing::default() });
            inner.pairings.insert("waiting".into(), Pairing { claim_hash: "x".into(), ..Pairing::default() });
            direct.save(&inner);
        }
        let again = Direct::new([7; 32], folder.path());
        let inner = held(&again);
        assert_eq!(inner.pairings.len(), 1);
        assert_eq!(inner.pairings["claimed"].phone_key, Some([9; 32]));
        assert_eq!(inner.pairings["claimed"].phone_name, "Ada's iPhone");
        drop(inner);
        Direct::erase(folder.path());
        assert!(held(&Direct::new([7; 32], folder.path())).pairings.is_empty());
    }

    #[test]
    fn resolves_tailnet_hostnames_and_dns_from_status() {
        let status = json!({
            "Self": { "HostName": "Ada-MacBook", "DNSName": "ada-macbook.tail123.ts.net.", "TailscaleIPs": ["100.70.1.2", "fd7a:115c:a1e0::1"] },
            "Peer": { "k1": { "HostName": "Work-PC", "DNSName": "work-pc.tail123.ts.net.", "TailscaleIPs": ["100.99.4.5"] } }
        });
        assert_eq!(dns_name_from_status(&status).as_deref(), Some("ada-macbook.tail123.ts.net"));
        for (host, expected) in [
            ("work-pc.tail123.ts.net.", Some(Ipv4Addr::new(100, 99, 4, 5))),
            ("Work-PC", Some(Ipv4Addr::new(100, 99, 4, 5))),
            ("ada-macbook", Some(Ipv4Addr::new(100, 70, 1, 2))),
            ("unknown-host", None),
        ] {
            assert_eq!(resolve_from_status(&status, host), expected);
        }
    }

    #[test]
    fn tailscale_cli_env_sets_cli_mode() {
        assert!(tailscale_cli_env().iter().any(|(k, v)| k == "TAILSCALE_BE_CLI" && v == "1"));
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn tailscale_tries_subsequent_cli_candidates_and_sets_be_cli_env() {
        use std::os::unix::fs::PermissionsExt;
        let folder = tempfile::tempdir().unwrap();
        let (first, second) = (folder.path().join("first-tailscale"), folder.path().join("second-tailscale"));
        std::fs::write(&first, "#!/bin/sh\necho 'gui unavailable' >&2\nexit 1\n").unwrap();
        std::fs::write(&second, "#!/bin/sh\nif [ \"$TAILSCALE_BE_CLI\" = \"1\" ] && [ \"$1\" = \"ip\" ] && [ \"$2\" = \"-4\" ]; then\n  echo '100.119.21.116'\n  exit 0\nfi\nexit 1\n").unwrap();
        std::fs::set_permissions(&first, std::fs::Permissions::from_mode(0o755)).unwrap();
        std::fs::set_permissions(&second, std::fs::Permissions::from_mode(0o755)).unwrap();
        assert_eq!(tailscale_address_with(&[first, second]).await, Some(Ipv4Addr::new(100, 119, 21, 116)));
    }

    #[tokio::test]
    async fn peer_replace_and_shut_close_rooms_cleanly() {
        use ed25519_dalek::{Signer, SigningKey};
        use tokio_tungstenite::tungstenite::Message as ClientMessage;

        let folder = tempfile::tempdir().unwrap();
        let (owner, phone) = (SigningKey::from_bytes(&[3u8; 32]), SigningKey::from_bytes(&[4u8; 32]));
        let direct = Direct::new(owner.verifying_key().to_bytes(), folder.path());
        let (pairing_id, _) = direct.create_pairing(&[5u8; 32], None);
        held(&direct).pairings.get_mut(&pairing_id).unwrap().phone_key = Some(phone.verifying_key().to_bytes());
        let listener = TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
        let addr = listener.local_addr().unwrap();
        let server = tokio::spawn(direct.clone().serve(listener));

        let join = |role: &'static str, signer: SigningKey, pairing: String| async move {
            let (mut ws, _) = tokio_tungstenite::connect_async(format!("ws://{addr}/v1/rooms/{pairing}?role={role}")).await.unwrap();
            let ClientMessage::Text(text) = ws.next().await.unwrap().unwrap() else { panic!("expected challenge") };
            let challenge: Value = serde_json::from_str(text.as_str()).unwrap();
            let sig = signer.sign(noise::hello_text(&pairing, role, challenge["nonce"].as_str().unwrap()).as_bytes());
            ws.send(ClientMessage::Text(json!({"type": "hello", "signature": b64(&sig.to_bytes())}).to_string().into())).await.unwrap();
            let ClientMessage::Text(text) = ws.next().await.unwrap().unwrap() else { panic!("expected joined") };
            assert_eq!(serde_json::from_str::<Value>(text.as_str()).unwrap()["type"], "joined");
            ws
        };

        let mut desktop = join("desktop", owner, pairing_id.clone()).await;
        let mut phone1 = join("phone", phone.clone(), pairing_id.clone()).await;
        let ClientMessage::Text(text) = desktop.next().await.unwrap().unwrap() else { panic!("expected peer here") };
        assert_eq!(serde_json::from_str::<Value>(text.as_str()).unwrap(), json!({"type": "peer", "here": true}));

        let phone2 = join("phone", phone, pairing_id.clone()).await;
        let closed = tokio::time::timeout(Duration::from_secs(3), phone1.next()).await.unwrap();
        assert!(matches!(closed, Some(Ok(ClientMessage::Close(Some(ref frame)))) if u16::from(frame.code) == 4409), "expected 4409 close, got {closed:?}");

        direct.shut();
        for mut ws in [phone2, desktop] {
            let mut saw_1001 = false;
            while let Ok(Some(Ok(msg))) = tokio::time::timeout(Duration::from_secs(3), ws.next()).await {
                saw_1001 = matches!(msg, ClientMessage::Close(Some(frame)) if u16::from(frame.code) == 1001);
                if saw_1001 {
                    break;
                }
            }
            assert!(saw_1001, "expected 1001 close on shut()");
        }
        server.abort();
    }
}
