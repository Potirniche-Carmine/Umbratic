//! The relay the engine is for itself over Tailscale (`docs/remote.md`, Over Tailscale): the same requests and the
//! same rooms a relay has, served by the engine on this computer's Tailscale address, so that a phone on the same
//! tailnet reaches the computer with nothing in between. It answers to this computer alone, and like any relay it
//! passes sealed frames on and reads none.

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

/// The longest frame passed on. A computer pairs as many devices as its owner pairs.
const MAX_FRAME_BYTES: usize = 65536;
/// How long a pairing waits to be claimed, and how many wait at once.
const PAIRING_LASTS: i64 = 24 * 60 * 60 * 1000;
const MAX_UNCLAIMED: usize = 8;
/// A request may be this far from the clock, and its body this long.
const CLOCK_SKEW: i64 = 5 * 60 * 1000;
const MAX_BODY: usize = 16 * 1024;
/// How long a socket has to prove its device, and how many of a pairing may be proving at once.
const PROVES_WITHIN: Duration = Duration::from_secs(10);
const MAX_WAITING: usize = 4;
/// A joined socket that sends nothing for this long (not even `ping`) is treated as dead so half-open Tailscale peers
/// never linger as connected. Both desktop (10 s) and phone (15 s) ping well within this window.
const IDLE_TIMEOUT: Duration = Duration::from_secs(45);
/// The longest a single outbound WebSocket write may stall before the dead peer's writer gives up.
const WRITE_TIMEOUT: Duration = Duration::from_secs(15);
/// Per-socket outbound frame buffer: comfortably holds multiple full-size chunked messages without letting a wedged
/// peer grow memory without bound.
const OUTBOUND_CAPACITY: usize = 2048;

/// Whether an address is one Tailscale gives a device: 100.64.0.0/10.
pub fn in_tailnet(ip: Ipv4Addr) -> bool {
    ip.octets()[0] == 100 && (64..128).contains(&ip.octets()[1])
}

/// Where Tailscale's own program is, on the systems it is installed in other places than the PATH.
pub(super) fn tailscale_programs() -> Vec<PathBuf> {
    let mut found: Vec<PathBuf> = std::env::var_os("PATH")
        .map(|path| std::env::split_paths(&path).map(|folder| folder.join(if cfg!(windows) { "tailscale.exe" } else { "tailscale" })).collect())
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
    for program in found {
        if program.is_file() && !unique.contains(&program) {
            unique.push(program);
        }
    }
    unique
}

/// Environment passed to Tailscale's program: keep the narrow OS allowlist and force macOS's app binary into CLI mode.
fn tailscale_cli_env() -> Vec<(String, std::ffi::OsString)> {
    let mut environment: Vec<(String, std::ffi::OsString)> = ["PATH", "HOME", "SystemRoot", "windir", "ProgramData", "LOCALAPPDATA"]
        .into_iter()
        .filter_map(|key| Some((key.to_owned(), std::env::var_os(key)?)))
        .collect();
    // On macOS, `/Applications/Tailscale.app/Contents/MacOS/Tailscale` tries to launch the GUI and hangs unless
    // `TAILSCALE_BE_CLI=1` is set in its environment.
    environment.push(("TAILSCALE_BE_CLI".to_owned(), std::ffi::OsString::from("1")));
    environment
}

/// What Tailscale's own program at `program` says to `arguments`, when it ends well within `within`.
pub(super) async fn tailscale_said(program: &Path, arguments: &[&str], within: Duration) -> Option<String> {
    let arguments: Vec<std::ffi::OsString> = arguments.iter().map(std::ffi::OsString::from).collect();
    let environment = tailscale_cli_env();
    let mut asked = match crate::providers::start_process_fed(program, &arguments, &environment, None, Stdio::null(), Stdio::piped(), Stdio::piped()) {
        Ok(asked) => asked,
        Err(error) => {
            crate::log_warn!("remote", "could not start Tailscale CLI at {}: {error}", program.display());
            return None;
        }
    };
    let mut said = String::new();
    let mut stderr = String::new();
    let read = async {
        let mut out_pipe = asked.child.stdout.take();
        let mut err_pipe = asked.child.stderr.take();
        let ((), (), status) = tokio::join!(
            async {
                if let Some(ref mut output) = out_pipe {
                    let _ = output.read_to_string(&mut said).await;
                }
            },
            async {
                if let Some(ref mut err) = err_pipe {
                    let _ = err.read_to_string(&mut stderr).await;
                }
            },
            asked.child.wait()
        );
        status
    };
    let ended = tokio::time::timeout(within, read).await;
    asked.ended();
    match ended {
        Ok(Ok(status)) if status.success() => Some(said),
        Ok(Ok(status)) => {
            crate::log_warn!("remote", "Tailscale CLI at {} exited with {status}: {}", program.display(), stderr.trim());
            None
        }
        Ok(Err(error)) => {
            crate::log_warn!("remote", "Tailscale CLI at {} failed: {error}", program.display());
            None
        }
        Err(_) => {
            crate::log_warn!("remote", "Tailscale CLI at {} timed out", program.display());
            None
        }
    }
}

/// The tailnet IPv4 in what `tailscale ip -4` printed, whatever its line endings (Windows' are `\r\n`).
fn tailnet_ip_in(said: &str) -> Option<Ipv4Addr> {
    said.lines().find_map(|line| line.trim().parse::<Ipv4Addr>().ok()).filter(|ip| in_tailnet(*ip))
}

async fn tailscale_ip_from_cli(program: &Path) -> Option<Ipv4Addr> {
    let said = tailscale_said(program, &["ip", "-4"], Duration::from_secs(5)).await?;
    let ip = tailnet_ip_in(&said);
    if ip.is_none() {
        crate::log_warn!("remote", "Tailscale CLI at {} returned no tailnet IPv4 (stdout: {:?})", program.display(), said.trim());
    }
    ip
}

async fn tailscale_address_with(programs: &[PathBuf]) -> Option<Ipv4Addr> {
    for program in programs {
        if let Some(ip) = tailscale_ip_from_cli(program).await {
            return Some(ip);
        }
    }
    // On Windows, binding `0.0.0.0:0` can trigger a Windows Defender Firewall prompt, so rely on `tailscale.exe` there.
    #[cfg(not(windows))]
    {
        // No packet is sent: connecting a UDP socket only asks the system which of its addresses it would send from.
        let socket = std::net::UdpSocket::bind((Ipv4Addr::UNSPECIFIED, 0)).ok()?;
        socket.connect((Ipv4Addr::new(100, 100, 100, 100), 53)).ok()?;
        return match socket.local_addr().ok()?.ip() {
            IpAddr::V4(ip) if in_tailnet(ip) => Some(ip),
            _ => None,
        };
    }
    #[cfg(windows)]
    None
}

/// Parses `Self.DNSName` (without trailing dot) from `tailscale status --json`.
fn dns_name_from_status(status: &Value) -> Option<String> {
    let raw = status["Self"]["DNSName"].as_str()?.trim().trim_end_matches('.');
    (!raw.is_empty()).then(|| raw.to_ascii_lowercase())
}

/// Matches a host (short name or MagicDNS name) against `tailscale status --json`, returning its `100.64.0.0/10` IPv4.
fn resolve_from_status(status: &Value, host: &str) -> Option<Ipv4Addr> {
    let wanted = host.trim().trim_end_matches('.').to_ascii_lowercase();
    if wanted.is_empty() {
        return None;
    }
    let ip_of = |node: &Value| -> Option<Ipv4Addr> {
        node["TailscaleIPs"].as_array()?.iter().filter_map(|v| v.as_str()?.parse::<Ipv4Addr>().ok()).find(|ip| in_tailnet(*ip))
    };
    let matches_node = |node: &Value| -> bool {
        let dns = node["DNSName"].as_str().unwrap_or_default().trim().trim_end_matches('.').to_ascii_lowercase();
        let short_dns = dns.split('.').next().unwrap_or_default();
        let name = node["HostName"].as_str().unwrap_or_default().trim().to_ascii_lowercase();
        (!dns.is_empty() && (dns == wanted || short_dns == wanted)) || (!name.is_empty() && name == wanted)
    };
    if matches_node(&status["Self"]) {
        if let Some(ip) = ip_of(&status["Self"]) {
            return Some(ip);
        }
    }
    if let Some(peers) = status["Peer"].as_object() {
        for peer in peers.values() {
            if matches_node(peer) {
                if let Some(ip) = ip_of(peer) {
                    return Some(ip);
                }
            }
        }
    }
    None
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

/// This computer's MagicDNS name (without trailing dot), when Tailscale reports one.
pub async fn tailscale_dns_name() -> Option<String> {
    if cfg!(debug_assertions) {
        if let Ok(dns) = std::env::var("UMBRATIC_TAILSCALE_DNS") {
            let trimmed = dns.trim().trim_end_matches('.').to_ascii_lowercase();
            return (!trimmed.is_empty()).then_some(trimmed);
        }
    }
    let status = tailscale_status_json().await?;
    dns_name_from_status(&status)
}

/// Resolves a Tailscale IPv4 address or MagicDNS hostname to a `100.64.0.0/10` IPv4 (or loopback in debug builds).
/// Used when a user enters a custom Tailscale hostname or when a paired computer's Tailscale IP changes.
pub async fn resolve_tailnet_host(host: &str) -> Option<Ipv4Addr> {
    let clean = host.trim().trim_end_matches('.');
    if clean.is_empty() || clean.len() > 253 || !clean.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'.' || b == b'-') {
        return None;
    }
    if let Ok(ip) = clean.parse::<Ipv4Addr>() {
        return (in_tailnet(ip) || (cfg!(debug_assertions) && ip.is_loopback())).then_some(ip);
    }
    if cfg!(debug_assertions) && clean.eq_ignore_ascii_case("localhost") {
        return Some(Ipv4Addr::LOCALHOST);
    }
    if let Ok(Ok(addrs)) = tokio::time::timeout(Duration::from_secs(3), tokio::net::lookup_host((clean, 0))).await {
        for addr in addrs {
            if let IpAddr::V4(ip) = addr.ip() {
                if in_tailnet(ip) {
                    return Some(ip);
                }
            }
        }
    }
    let status = tailscale_status_json().await?;
    resolve_from_status(&status, clean)
}

/// This computer's Tailscale address, while Tailscale is running and signed in: what its own program says
/// (`tailscale ip -4`), or, where that program is not found or fails, the address the system would reach Tailscale's
/// own (100.100.100.100) from. A debug build takes `UMBRATIC_TAILSCALE` in its place, for tests.
pub async fn tailscale_address() -> Option<Ipv4Addr> {
    if cfg!(debug_assertions) {
        if let Some(told) = std::env::var("UMBRATIC_TAILSCALE").ok().and_then(|told| told.parse().ok()) {
            return Some(told);
        }
    }
    tailscale_address_with(&tailscale_programs()).await
}

/// Listens on this computer's Tailscale address: the one address besides this computer's own that the engine ever
/// listens on, only while the person uses Tailscale for remote control, and never one that is not Tailscale's.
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

/// A claimed pairing as `direct.json` keeps it: what a phone proves itself with when the engine starts again.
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
            // Channel full or closed: wake the peer's reader so a wedged/dead socket disconnects cleanly.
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
    /// Sockets that have not proved their device yet.
    waiting: usize,
}

#[derive(Default)]
struct Inner {
    pairings: HashMap<String, Pairing>,
    rooms: HashMap<String, Room>,
    /// Shut: every socket was closed, and none is taken any more.
    shut: bool,
}

/// Enables `TCP_NODELAY` on every accepted Tailscale/loopback socket so small RPC replies and chunked images never
/// stall on Nagle + delayed ACK.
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

/// The engine's own relay.
pub struct Direct {
    /// This computer's device key: the one computer it answers to.
    owner: [u8; 32],
    /// Where the claimed pairings are kept.
    path: PathBuf,
    inner: Mutex<Inner>,
}

fn held(direct: &Direct) -> MutexGuard<'_, Inner> {
    direct.inner.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
}

fn reply(status: StatusCode, body: Value) -> Response {
    (status, [("content-type", "application/json; charset=utf-8"), ("cache-control", "no-store")], body.to_string()).into_response()
}

fn refusal(status: StatusCode, code: &str, message: &str) -> Response {
    reply(status, json!({"error": {"code": code, "message": message}}))
}

fn not_found() -> Response {
    refusal(StatusCode::NOT_FOUND, "not_found", "Not found.")
}

fn close(code: u16) -> Message {
    Message::Close(Some(CloseFrame { code, reason: "".into() }))
}

impl Direct {
    /// The relay of this computer, with the pairings `folder` keeps of it.
    pub fn new(owner: [u8; 32], folder: &Path) -> Arc<Direct> {
        let path = folder.join("direct.json");
        let kept: Vec<KeptPairing> = std::fs::read_to_string(&path).ok().and_then(|text| serde_json::from_str(&text).ok()).unwrap_or_default();
        let pairings = kept
            .into_iter()
            .filter_map(|kept| {
                Some((
                    kept.id,
                    Pairing { phone_key: Some(key32(&kept.phone_key)?), phone_name: kept.phone_name, paired_at: kept.paired_at, ..Pairing::default() },
                ))
            })
            .collect();
        Arc::new(Direct { owner, path, inner: Mutex::new(Inner { pairings, ..Inner::default() }) })
    }

    /// Closes every socket at once and takes no more: remote control was turned off, or Tailscale is no longer used.
    /// A connection outlives the listener that took it, so each is told to go.
    pub fn shut(&self) {
        let mut inner = held(self);
        inner.shut = true;
        for (_, room) in inner.rooms.drain() {
            for end in [room.desktop, room.phone].into_iter().flatten() {
                end.close_with(1001);
            }
        }
    }

    /// Forgets everything kept: for when Tailscale is no longer used.
    pub fn erase(folder: &Path) {
        let _ = std::fs::remove_file(folder.join("direct.json"));
    }

    /// Writes the claimed pairings down. Called with the state held, so writes never cross.
    fn save(&self, inner: &Inner) {
        let kept: Vec<KeptPairing> = inner
            .pairings
            .iter()
            .filter_map(|(id, pairing)| {
                Some(KeptPairing { id: id.clone(), phone_key: b64(&pairing.phone_key?), phone_name: pairing.phone_name.clone(), paired_at: pairing.paired_at })
            })
            .collect();
        let text = serde_json::to_string(&kept).expect("the pairings serialize");
        if let Err(error) = write_private(&self.path, text.as_bytes(), false) {
            crate::log_warn!("remote", "the phones over Tailscale could not be kept: {error}");
        }
    }

    /// Serves on `listener` until it is dropped.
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

    /// Whether a request is signed by this computer, as a computer signs what it asks of a relay.
    fn signed(&self, headers: &HeaderMap, method: &str, path: &str, body: &[u8]) -> bool {
        let Some(proof) = headers.get("authorization").and_then(|value| value.to_str().ok()).and_then(|value| value.strip_prefix("Umbratic ")) else {
            return false;
        };
        let parts: Vec<&str> = proof.split('.').collect();
        let [key, time, signature] = parts.as_slice() else { return false };
        let (Some(key), Some(signature)) = (key32(key), unb64(signature).and_then(|bytes| <[u8; 64]>::try_from(bytes).ok())) else { return false };
        let Ok(at) = time.parse::<i64>() else { return false };
        if key != self.owner || (now() - at).abs() > CLOCK_SKEW {
            return false;
        }
        let Ok(owner) = VerifyingKey::from_bytes(&self.owner) else { return false };
        owner.verify(relay::request_text(method, path, at, body).as_bytes(), &Signature::from_bytes(&signature)).is_ok()
    }

    /// Creates a pairing in-process (avoiding loopback HTTP/curl spawns for Tailscale).
    /// When `preferred_id` is `Some`, uses that exact pairing id; otherwise generates a random 16-byte id.
    pub fn create_pairing(&self, claim_hash: &[u8; 32], preferred_id: Option<&str>) -> (String, i64) {
        let mut inner = held(self);
        let mut waiting: Vec<(String, i64)> =
            inner.pairings.iter().filter(|(_, pairing)| pairing.phone_key.is_none()).map(|(id, pairing)| (id.clone(), pairing.made_at)).collect();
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

    /// The ids of all claimed pairings currently stored in this direct relay.
    pub fn list_claimed_ids(&self) -> Vec<String> {
        held(self).pairings.iter().filter(|(_, pairing)| pairing.phone_key.is_some()).map(|(id, _)| id.clone()).collect()
    }

    /// Removes a pairing in-process, closing any active room sockets with 4403 and persisting the change.
    pub fn remove_pairing_direct(&self, id: &str) -> bool {
        let mut inner = held(self);
        let removed = self.forget(&mut inner, id);
        if removed {
            self.save(&inner);
        }
        removed
    }

    /// Removes a pairing: both ends are cut off with 4403.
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

fn unauthorized() -> Response {
    refusal(StatusCode::UNAUTHORIZED, "unauthorized", "This relay does not answer to this computer.")
}

async fn about(State(direct): State<Arc<Direct>>, headers: HeaderMap) -> Response {
    if !direct.signed(&headers, "GET", "/api/relay", b"") {
        return if headers.contains_key("authorization") { unauthorized() } else { not_found() };
    }
    reply(StatusCode::OK, json!({"version": "direct", "limits": {"maxFrameBytes": MAX_FRAME_BYTES}, "frames": 0}))
}

async fn make(State(direct): State<Arc<Direct>>, headers: HeaderMap, body: axum::body::Bytes) -> Response {
    if body.len() > MAX_BODY || !direct.signed(&headers, "POST", "/api/pairings", &body) {
        return if headers.contains_key("authorization") { unauthorized() } else { not_found() };
    }
    let asked: Value = serde_json::from_slice(&body).unwrap_or_default();
    let Some(claim_hash) = asked["claimHash"].as_str().and_then(key32) else {
        return refusal(StatusCode::BAD_REQUEST, "invalid", "claimHash must be 32 bytes in base64url.");
    };
    let (id, expires_at) = direct.create_pairing(&claim_hash, None);
    reply(StatusCode::OK, json!({"pairingId": id, "expiresAt": expires_at}))
}

async fn list(State(direct): State<Arc<Direct>>, headers: HeaderMap) -> Response {
    if !direct.signed(&headers, "GET", "/api/pairings", b"") {
        return if headers.contains_key("authorization") { unauthorized() } else { not_found() };
    }
    let inner = held(&direct);
    let claimed: Vec<Value> = inner
        .pairings
        .iter()
        .filter(|(_, pairing)| pairing.phone_key.is_some())
        .map(|(id, pairing)| json!({"pairingId": id, "phoneName": pairing.phone_name, "pairedAt": pairing.paired_at}))
        .collect();
    reply(StatusCode::OK, json!({"pairings": claimed}))
}

async fn remove(State(direct): State<Arc<Direct>>, headers: HeaderMap, UrlPath(id): UrlPath<String>) -> Response {
    if !direct.signed(&headers, "DELETE", &format!("/api/pairings/{id}"), b"") {
        return if headers.contains_key("authorization") { unauthorized() } else { not_found() };
    }
    let mut inner = held(&direct);
    if !direct.forget(&mut inner, &id) {
        return refusal(StatusCode::NOT_FOUND, "not_found", "No such pairing.");
    }
    direct.save(&inner);
    reply(StatusCode::OK, json!({}))
}

/// A phone's claim, unsigned: the claim proves it read the QR.
async fn claim(State(direct): State<Arc<Direct>>, UrlPath(id): UrlPath<String>, body: axum::body::Bytes) -> Response {
    let refused = || refusal(StatusCode::NOT_FOUND, "not_found", "This pairing code is not valid. Show a new code on your computer.");
    if body.len() > MAX_BODY {
        return refused();
    }
    let asked: Value = serde_json::from_slice(&body).unwrap_or_default();
    let (Some(claim), Some(key)) = (asked["claim"].as_str().and_then(key32), asked["publicKey"].as_str().and_then(key32)) else { return refused() };
    let name = cut(asked["name"].as_str().unwrap_or_default());
    let mut inner = held(&direct);
    let Some(pairing) = inner.pairings.get_mut(&id).filter(|pairing| pairing.claim_hash == b64(&Sha256::digest(claim))) else { return refused() };
    if pairing.phone_key == Some(key) {
        return reply(StatusCode::OK, json!({}));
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
    reply(StatusCode::OK, json!({}))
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
        // A device that still keeps a pairing this computer removed (or never made) is told so with 4403, as a
        // relay tells it, rather than 404, which it could not tell from the computer being out of reach.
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
    // An upgrade that fails never reaches `in_room`, so its place among those waiting is given back here.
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

/// One device's socket: its proof, then its frames passed to the other end as they come.
async fn in_room(direct: Arc<Direct>, id: String, role: String, socket: WebSocket) {
    let (mut out, mut incoming) = socket.split();
    let (tx, mut rx) = mpsc::channel::<Message>(OUTBOUND_CAPACITY);
    let cancel = Arc::new(Notify::new());
    let writer_cancel = Arc::clone(&cancel);
    let mut writer = tokio::spawn(async move {
        while let Some(message) = rx.recv().await {
            let closing = matches!(message, Message::Close(_));
            let sent = tokio::time::timeout(WRITE_TIMEOUT, out.send(message)).await;
            if !matches!(sent, Ok(Ok(()))) || closing {
                break;
            }
        }
        writer_cancel.notify_one();
    });
    let me = Peer { tx: tx.clone(), cancel: Arc::clone(&cancel) };
    let nonce = b64(random32().as_ref());
    let _ = tx.try_send(Message::Text(json!({"type": "challenge", "nonce": nonce}).to_string().into()));
    // The hello, and nothing else, until the device is proved; a socket gets one try, and not long for it.
    let proved = match tokio::time::timeout(PROVES_WITHIN, incoming.next()).await {
        Ok(Some(Ok(Message::Text(text)))) if text.len() <= 512 => {
            let hello: Value = serde_json::from_str(text.as_str()).unwrap_or_default();
            let key = if role == "desktop" { Some(direct.owner) } else { held(&direct).pairings.get(&id).and_then(|pairing| pairing.phone_key) };
            let signature = hello["signature"].as_str().and_then(unb64).and_then(|bytes| <[u8; 64]>::try_from(bytes).ok());
            match (key.and_then(|key| VerifyingKey::from_bytes(&key).ok()), signature) {
                (Some(key), Some(signature)) if hello["type"] == "hello" => {
                    key.verify(noise::hello_text(&id, &role, &nonce).as_bytes(), &Signature::from_bytes(&signature)).is_ok()
                }
                _ => false,
            }
        }
        _ => false,
    };
    let joined = {
        let mut inner = held(&direct);
        let known = inner.pairings.contains_key(&id) && !inner.shut;
        if let Some(room) = inner.rooms.get_mut(&id) {
            room.waiting = room.waiting.saturating_sub(1);
        }
        if !proved || !known {
            None
        } else {
            let room = inner.rooms.entry(id.clone()).or_default();
            let (mine, other) = if role == "desktop" { (&mut room.desktop, &room.phone) } else { (&mut room.phone, &room.desktop) };
            // A device that joins again takes the place of its earlier socket.
            if let Some(earlier) = mine.replace(me.clone()) {
                earlier.close_with(4409);
            }
            if let Some(other) = other {
                other.send(Message::Text(json!({"type": "peer", "here": true}).to_string().into()));
            }
            Some(other.is_some())
        }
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
            // After joining, the only text a device sends is `ping`.
            Message::Text(_) => {
                let _ = tx.try_send(close(1008));
                break;
            }
            Message::Close(_) => break,
            _ => {}
        }
    }
    {
        let mut inner = held(&direct);
        if let Some(room) = inner.rooms.get_mut(&id) {
            let (mine, other) = if role == "desktop" { (&mut room.desktop, &room.phone) } else { (&mut room.phone, &room.desktop) };
            if mine.as_ref().is_some_and(|mine| mine.tx.same_channel(&tx)) {
                *mine = None;
                if let Some(other) = other {
                    other.send(Message::Text(json!({"type": "peer", "here": false}).to_string().into()));
                }
            }
        }
    }
    drop(me);
    drop(tx);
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
        assert_eq!(tailnet_ip_in("100.101.102.103\r\n"), Some(Ipv4Addr::new(100, 101, 102, 103)));
        assert_eq!(tailnet_ip_in("\u{feff}\r\n100.70.1.2\r\n"), Some(Ipv4Addr::new(100, 70, 1, 2)));
        assert_eq!(tailnet_ip_in("192.168.1.2\r\n"), None);
        assert_eq!(tailnet_ip_in(""), None);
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
        assert_eq!(inner.pairings.len(), 1, "only a claimed pairing is kept");
        assert_eq!(inner.pairings["claimed"].phone_key, Some([9; 32]));
        assert_eq!(inner.pairings["claimed"].phone_name, "Ada's iPhone");
        drop(inner);
        Direct::erase(folder.path());
        assert!(held(&Direct::new([7; 32], folder.path())).pairings.is_empty());
    }

    #[test]
    fn resolves_tailnet_hostnames_and_dns_from_status() {
        let status = json!({
            "Self": {
                "HostName": "Ada-MacBook",
                "DNSName": "ada-macbook.tail123.ts.net.",
                "TailscaleIPs": ["100.70.1.2", "fd7a:115c:a1e0::1"],
            },
            "Peer": {
                "k1": {
                    "HostName": "Work-PC",
                    "DNSName": "work-pc.tail123.ts.net.",
                    "TailscaleIPs": ["100.99.4.5"],
                }
            }
        });
        assert_eq!(dns_name_from_status(&status).as_deref(), Some("ada-macbook.tail123.ts.net"));
        assert_eq!(resolve_from_status(&status, "work-pc.tail123.ts.net."), Some(Ipv4Addr::new(100, 99, 4, 5)));
        assert_eq!(resolve_from_status(&status, "Work-PC"), Some(Ipv4Addr::new(100, 99, 4, 5)));
        assert_eq!(resolve_from_status(&status, "ada-macbook"), Some(Ipv4Addr::new(100, 70, 1, 2)));
        assert_eq!(resolve_from_status(&status, "unknown-host"), None);
    }

    #[test]
    fn tailscale_cli_env_sets_cli_mode() {
        let env = tailscale_cli_env();
        assert!(env.iter().any(|(key, value)| key == "TAILSCALE_BE_CLI" && value == "1"), "{env:?}");
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn tailscale_tries_subsequent_cli_candidates_and_sets_be_cli_env() {
        use std::os::unix::fs::PermissionsExt;
        let folder = tempfile::tempdir().unwrap();
        let first = folder.path().join("first-tailscale");
        let second = folder.path().join("second-tailscale");
        std::fs::write(&first, "#!/bin/sh\necho 'gui unavailable' >&2\nexit 1\n").unwrap();
        std::fs::write(&second, "#!/bin/sh\nif [ \"$TAILSCALE_BE_CLI\" = \"1\" ] && [ \"$1\" = \"ip\" ] && [ \"$2\" = \"-4\" ]; then\n  echo '100.119.21.116'\n  exit 0\nfi\nexit 1\n").unwrap();
        std::fs::set_permissions(&first, std::fs::Permissions::from_mode(0o755)).unwrap();
        std::fs::set_permissions(&second, std::fs::Permissions::from_mode(0o755)).unwrap();

        let ip = tailscale_address_with(&[first, second]).await;
        assert_eq!(ip, Some(Ipv4Addr::new(100, 119, 21, 116)));
    }

    #[tokio::test]
    async fn peer_replace_and_shut_close_rooms_cleanly() {
        use ed25519_dalek::{Signer, SigningKey};
        use tokio_tungstenite::tungstenite::Message as ClientMessage;

        let folder = tempfile::tempdir().unwrap();
        let owner = SigningKey::from_bytes(&[3u8; 32]);
        let phone = SigningKey::from_bytes(&[4u8; 32]);
        let direct = Direct::new(owner.verifying_key().to_bytes(), folder.path());
        let (pairing_id, _) = direct.create_pairing(&[5u8; 32], None);
        {
            let mut inner = held(&direct);
            inner.pairings.get_mut(&pairing_id).unwrap().phone_key = Some(phone.verifying_key().to_bytes());
        }
        let listener = TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
        let addr = listener.local_addr().unwrap();
        let server = tokio::spawn(direct.clone().serve(listener));

        let join = |role: &'static str, signer: SigningKey, pairing: String| async move {
            let url = format!("ws://{addr}/v1/rooms/{pairing}?role={role}");
            let (mut ws, _) = tokio_tungstenite::connect_async(url).await.unwrap();
            let challenge: Value = match ws.next().await.unwrap().unwrap() {
                ClientMessage::Text(text) => serde_json::from_str(text.as_str()).unwrap(),
                other => panic!("expected challenge, got {other:?}"),
            };
            let nonce = challenge["nonce"].as_str().unwrap();
            let sig = signer.sign(noise::hello_text(&pairing, role, nonce).as_bytes());
            ws.send(ClientMessage::Text(json!({"type": "hello", "signature": b64(&sig.to_bytes())}).to_string().into())).await.unwrap();
            let joined: Value = match ws.next().await.unwrap().unwrap() {
                ClientMessage::Text(text) => serde_json::from_str(text.as_str()).unwrap(),
                other => panic!("expected joined, got {other:?}"),
            };
            assert_eq!(joined["type"], "joined");
            ws
        };

        let mut desktop = join("desktop", owner, pairing_id.clone()).await;
        let mut phone1 = join("phone", phone.clone(), pairing_id.clone()).await;
        // Desktop learns the phone arrived.
        let peer_here: Value = match desktop.next().await.unwrap().unwrap() {
            ClientMessage::Text(text) => serde_json::from_str(text.as_str()).unwrap(),
            other => panic!("expected peer here, got {other:?}"),
        };
        assert_eq!(peer_here, json!({"type": "peer", "here": true}));

        // A second phone socket replaces the first with 4409 without hanging the first.
        let mut phone2 = join("phone", phone, pairing_id.clone()).await;
        let closed = tokio::time::timeout(Duration::from_secs(3), phone1.next()).await.unwrap();
        assert!(matches!(closed, Some(Ok(ClientMessage::Close(Some(ref frame)))) if u16::from(frame.code) == 4409), "expected 4409 close, got {closed:?}");

        // `shut()` closes both remaining sockets with 1001.
        direct.shut();
        let mut saw_1001 = false;
        while let Ok(Some(Ok(msg))) = tokio::time::timeout(Duration::from_secs(3), phone2.next()).await {
            if let ClientMessage::Close(Some(frame)) = msg {
                if u16::from(frame.code) == 1001 {
                    saw_1001 = true;
                    break;
                }
            }
        }
        assert!(saw_1001, "expected 1001 close on shut()");
        let mut desktop_1001 = false;
        while let Ok(Some(Ok(msg))) = tokio::time::timeout(Duration::from_secs(3), desktop.next()).await {
            if let ClientMessage::Close(Some(frame)) = msg {
                if u16::from(frame.code) == 1001 {
                    desktop_1001 = true;
                    break;
                }
            }
        }
        assert!(desktop_1001, "expected 1001 close for desktop on shut()");
        server.abort();
    }
}
