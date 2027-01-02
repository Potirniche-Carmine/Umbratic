//! Remote control, the computer's half (`docs/remote.md`): how a phone reaches it, over the person's Tailscale network
//! with the engine as its own relay (`remote/direct.rs`) or through a relay of theirs named by its address, pairing a
//! phone with a QR, and one connection to the relay for each paired phone, in which the phone's sessions run sealed
//! end to end (`remote/noise.rs`) through the same session as a window's (`server::converse`), as the phone role
//! (`remote/role.rs`).

pub mod direct;
pub mod environments;
pub mod firewall;
pub mod noise;
pub mod phrase;
pub mod relay;
pub mod role;
pub mod ssh;

use std::collections::HashMap;
use std::net::Ipv4Addr;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard, OnceLock, Weak};
use std::time::{Duration, Instant, SystemTime};

use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use base64::Engine as _;
use ed25519_dalek::{Signer, SigningKey};
use futures_util::{SinkExt, StreamExt};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use tokio::sync::mpsc;
use tokio::task::JoinHandle;
use tokio_tungstenite::tungstenite::protocol::frame::coding::CloseCode;
use tokio_tungstenite::tungstenite::protocol::{CloseFrame, WebSocketConfig};
use tokio_tungstenite::tungstenite::Message;
use zeroize::Zeroizing;

use crate::engine::Engine;
use crate::model::{Remote as State, RemotePairing, RemotePhone, RemoteRelay, RemoteRelayKind, RemoteStatus};
use crate::server::{Inbound, Outbound, Outgoing, Role};
use noise::{Channel, CHUNK, HELLO_PAIRING, HELLO_PHRASE, HELLO_SESSION, PHRASE_FINISH};
use relay::{Api, Failure};

type Answer<T = Value> = Result<T, String>;

const PAIRING_LASTS: i64 = 24 * 60 * 60 * 1000;
const LONGEST_WAIT: Duration = Duration::from_secs(15);
const STEADY_AFTER: Duration = Duration::from_secs(30);
const PING_EVERY: Duration = Duration::from_secs(10);
const SILENT_AT_MOST: Duration = Duration::from_secs(25);
const REVOKE_AGAIN: Duration = Duration::from_secs(5 * 60);
const MOST_FAILURES: u32 = 3;

pub fn b64(bytes: &[u8]) -> String {
    URL_SAFE_NO_PAD.encode(bytes)
}

pub fn unb64(text: &str) -> Option<Vec<u8>> {
    URL_SAFE_NO_PAD.decode(text.trim()).ok()
}

fn key32(text: &str) -> Option<[u8; 32]> {
    unb64(text)?.try_into().ok()
}

pub(crate) fn random32() -> Zeroizing<[u8; 32]> {
    let mut bytes = Zeroizing::new([0u8; 32]);
    getrandom::fill(bytes.as_mut()).expect("the system has no source of random numbers");
    bytes
}

fn now() -> i64 {
    crate::store::now()
}

fn cut(name: &str) -> String {
    name.chars().filter(|ch| !ch.is_control()).take(60).collect::<String>().trim().to_owned()
}

/// A task that ends when this is dropped.
struct Task(Option<JoinHandle<()>>);

impl Task {
    fn spawn(future: impl std::future::Future<Output = ()> + Send + 'static) -> Task {
        Task(Some(tokio::spawn(future)))
    }

    fn detach(mut self) {
        self.0.take();
    }
}

impl Drop for Task {
    fn drop(&mut self) {
        if let Some(task) = self.0.take() {
            task.abort();
        }
    }
}

/// The computer's keys: its device key, which proves it to the relay, and its session key, the static key of Noise.
pub struct Identity {
    device: SigningKey,
    session: Zeroizing<[u8; 32]>,
}

impl Identity {
    pub fn device_public(&self) -> [u8; 32] {
        self.device.verifying_key().to_bytes()
    }

    pub fn session_public(&self) -> [u8; 32] {
        noise::public_key(&self.session)
    }

    fn shown(&self) -> (String, String) {
        (b64(&self.device_public()), relay::code(&self.device_public()))
    }
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct IdentityFile {
    device_key: String,
    session_key: String,
}

/// Writes a file readable by the person alone, all at once: made under another name and moved into place.
/// With `fresh`, an existing file is kept and `false` returned.
fn write_private(path: &Path, bytes: &[u8], fresh: bool) -> std::io::Result<bool> {
    use std::io::Write;
    let folder = path.parent().expect("a file in a folder");
    let temporary = folder.join(format!(".{}.{}", path.file_name().and_then(|n| n.to_str()).unwrap_or("file"), b64(&random32()[..9])));
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
    let written = (|| {
        let mut file = options.open(&temporary)?;
        file.write_all(bytes)?;
        file.sync_all()
    })();
    if let Err(error) = written {
        let _ = std::fs::remove_file(&temporary);
        return Err(error);
    }
    let placed = if fresh {
        match std::fs::hard_link(&temporary, path) {
            Ok(()) => Ok(true),
            Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => Ok(false),
            Err(error) => Err(error),
        }
    } else {
        std::fs::rename(&temporary, path).map(|()| true)
    };
    let _ = std::fs::remove_file(&temporary);
    placed
}

fn make_folder(folder: &Path) -> Answer<()> {
    std::fs::create_dir_all(folder).map_err(|e| format!("Remote control's folder could not be made: {e}."))?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = std::fs::set_permissions(folder, std::fs::Permissions::from_mode(0o700));
    }
    Ok(())
}

fn identity(folder: &Path) -> Answer<Identity> {
    let path = folder.join("identity.json");
    let read = |text: &str| -> Option<Identity> {
        let file: IdentityFile = serde_json::from_str(text).ok()?;
        Some(Identity { device: SigningKey::from_bytes(&key32(&file.device_key)?), session: Zeroizing::new(key32(&file.session_key)?) })
    };
    if let Ok(text) = std::fs::read_to_string(&path) {
        return read(&text).ok_or_else(|| "This computer's remote keys cannot be read.".to_owned());
    }
    make_folder(folder)?;
    let (device, session) = (random32(), random32());
    let text = Zeroizing::new(
        serde_json::to_string(&IdentityFile { device_key: b64(device.as_ref()), session_key: b64(session.as_ref()) }).expect("strings serialize"),
    );
    write_private(&path, text.as_bytes(), true).map_err(|e| format!("This computer's remote keys could not be kept: {e}."))?;
    let text = std::fs::read_to_string(&path).map_err(|e| format!("This computer's remote keys could not be read: {e}."))?;
    read(&text).ok_or_else(|| "This computer's remote keys cannot be read.".to_owned())
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Phone {
    id: String,
    name: String,
    key: String,
    paired_at: i64,
    seen_at: Option<i64>,
    #[serde(default)]
    computer: bool,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Relay {
    origin: String,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
struct Kept {
    on: bool,
    relay: Option<Relay>,
    tailscale: Option<u16>,
    phones: Vec<Phone>,
    revoking: Vec<String>,
}

enum Route {
    None,
    Address(String),
    Tailscale(u16),
}

impl Kept {
    fn route(&self) -> Route {
        match (&self.relay, self.tailscale) {
            (Some(relay), _) => Route::Address(relay.origin.clone()),
            (None, Some(port)) => Route::Tailscale(port),
            (None, None) => Route::None,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum LinkState {
    Connecting,
    Joined,
    Waiting,
}

struct Link {
    state: LinkState,
    here: bool,
    _task: Task,
}

struct Serving {
    own: Arc<direct::Direct>,
    _loopback: Task,
    _tailnet: Task,
}

impl Drop for Serving {
    fn drop(&mut self) {
        self.own.shut();
    }
}

struct Pairing {
    id: String,
    reached: String,
    rows: Vec<String>,
    link: String,
    phrase: Option<String>,
    expires_at: i64,
    task: Option<Task>,
    _expiry: Task,
}

#[derive(Default)]
struct Inner {
    kept: Kept,
    key: Option<(String, String)>,
    serving: Option<Serving>,
    tailnet: Option<Ipv4Addr>,
    tailnet_dns: Option<String>,
    pairing: Option<Pairing>,
    links: HashMap<String, Link>,
    keeper: Option<Task>,
    starting: bool,
    error: Option<String>,
}

pub struct Remote {
    folder: PathBuf,
    inner: Mutex<Inner>,
    engine: OnceLock<Weak<Engine>>,
    me: Weak<Remote>,
}

fn held<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
}

pub(crate) fn computer_name() -> String {
    #[cfg(unix)]
    {
        let mut buffer = [0u8; 256];
        // SAFETY: the buffer is as long as it is said to be.
        if unsafe { libc::gethostname(buffer.as_mut_ptr().cast(), buffer.len()) } == 0 {
            let end = buffer.iter().position(|&b| b == 0).unwrap_or(buffer.len());
            let name = String::from_utf8_lossy(&buffer[..end]);
            let name = name.strip_suffix(".local").unwrap_or(&name);
            if !name.trim().is_empty() {
                return cut(name);
            }
        }
    }
    #[cfg(windows)]
    if let Some(name) = std::env::var("COMPUTERNAME").ok().filter(|n| !n.trim().is_empty()) {
        return cut(&name);
    }
    "Computer".to_owned()
}

fn encode(text: &str) -> String {
    text.bytes().map(|b| if b.is_ascii_alphanumeric() || b"-._~".contains(&b) { (b as char).to_string() } else { format!("%{b:02X}") }).collect()
}

pub fn pairing_link(origin: &str, pairing_id: &str, computer: &[u8; 32], secret: &[u8; 32]) -> String {
    format!("umbratic://pair?v=1&r={}&p={}&k={}&s={}", encode(origin), encode(pairing_id), b64(computer), b64(secret))
}

pub fn qr_rows(text: &str) -> Vec<String> {
    let Ok(code) = qrcodegen::QrCode::encode_text(text, qrcodegen::QrCodeEcc::Medium) else { return Vec::new() };
    (0..code.size()).map(|y| (0..code.size()).map(|x| if code.get_module(x, y) { '1' } else { '0' }).collect()).collect()
}

struct Watch {
    start: Instant,
    wall: SystemTime,
}

impl Watch {
    fn new() -> Watch {
        Watch { start: Instant::now(), wall: SystemTime::now() }
    }

    fn since(&self) -> Duration {
        self.start.elapsed()
    }

    fn slept(&self) -> bool {
        self.wall.elapsed().unwrap_or_default() > self.start.elapsed() + Duration::from_secs(5)
    }
}

async fn nap(length: Duration) {
    let watch = Watch::new();
    while watch.since() < length && !watch.slept() {
        tokio::time::sleep(Duration::from_secs(1).min(length.saturating_sub(watch.since()))).await;
    }
}

fn jittered(wait: Duration) -> Duration {
    let mut byte = [0u8; 1];
    let _ = getrandom::fill(&mut byte);
    wait.mul_f64(0.75 + f64::from(byte[0]) / 255.0 * 0.5)
}

impl Remote {
    pub fn new(data: &Path) -> Arc<Remote> {
        let folder = data.join("remote");
        let mut kept: Kept = std::fs::read_to_string(folder.join("state.json")).ok().and_then(|t| serde_json::from_str(&t).ok()).unwrap_or_default();
        kept.relay = kept.relay.filter(|r| relay::usable(&r.origin).as_deref() == Some(r.origin.as_str()));
        if kept.relay.is_some() {
            kept.tailscale = None;
        }
        if matches!(kept.route(), Route::None) {
            kept.phones.clear();
            kept.revoking.clear();
        }
        let key = if kept.on { identity(&folder).ok().map(|id| id.shown()) } else { None };
        Arc::new_cyclic(|me| Remote { folder, inner: Mutex::new(Inner { kept, key, ..Inner::default() }), engine: OnceLock::new(), me: me.clone() })
    }

    fn me(&self) -> Arc<Remote> {
        self.me.upgrade().expect("the engine holds remote control")
    }

    fn engine(&self) -> Option<Arc<Engine>> {
        self.engine.get()?.upgrade()
    }

    pub fn attach(&self, engine: Weak<Engine>) {
        let _ = self.engine.set(engine);
        let resume = {
            let inner = held(&self.inner);
            inner.kept.on && !matches!(inner.kept.route(), Route::None)
        };
        if resume {
            self.start();
        }
    }

    pub fn state(&self) -> State {
        let inner = held(&self.inner);
        let kept = &inner.kept;
        let status = if !kept.on {
            RemoteStatus::Off
        } else if (kept.relay.is_none() && inner.tailnet.is_none()) || inner.links.values().any(|l| l.state == LinkState::Waiting) {
            RemoteStatus::Offline
        } else if inner.starting || inner.links.values().any(|l| l.state == LinkState::Connecting) {
            RemoteStatus::Connecting
        } else {
            RemoteStatus::Ready
        };
        State {
            on: kept.on,
            key: inner.key.as_ref().filter(|_| kept.on).map(|(k, _)| k.clone()),
            code: inner.key.as_ref().filter(|_| kept.on).map(|(_, c)| c.clone()),
            relay: match kept.route() {
                Route::Address(origin) => Some(RemoteRelay { kind: RemoteRelayKind::Address, origin: Some(origin) }),
                Route::Tailscale(port) => Some(RemoteRelay { kind: RemoteRelayKind::Tailscale, origin: inner.tailnet.map(|ip| format!("http://{ip}:{port}")) }),
                Route::None => None,
            },
            pairing: inner.pairing.as_ref().map(|p| RemotePairing {
                rows: p.rows.clone(),
                link: p.link.clone(),
                phrase: p.phrase.clone(),
                expires_at: p.expires_at,
            }),
            phones: kept
                .phones
                .iter()
                .map(|p| RemotePhone {
                    id: p.id.clone(),
                    name: p.name.clone(),
                    paired_at: p.paired_at,
                    here: inner.links.get(&p.id).is_some_and(|l| l.here && l.state == LinkState::Joined),
                    seen_at: p.seen_at,
                })
                .collect(),
            status,
            error: inner.error.clone(),
        }
    }

    fn changed(&self) {
        if let Some(engine) = self.engine() {
            engine.tell_remote(&self.state());
        }
    }

    fn save(&self, kept: &Kept) {
        if make_folder(&self.folder).is_err() {
            return;
        }
        let text = Zeroizing::new(serde_json::to_string(kept).expect("the state serializes"));
        if let Err(error) = write_private(&self.folder.join("state.json"), text.as_bytes(), false) {
            crate::log_warn!("remote", "the remote state could not be kept: {error}");
        }
    }

    pub async fn call(&self, method: &str, params: &Value) -> Answer {
        let done = match method {
            "remote.get" => Ok(()),
            "remote.set" => {
                self.set(params["on"].as_bool().ok_or("That `on` value is not the right shape.")?);
                Ok(())
            }
            "remote.tailscale" => self.use_tailscale().await,
            "remote.relay" => self.use_relay(params["origin"].as_str().ok_or("That `origin` value is not the right shape.")?).await,
            "remote.forget" => {
                self.forget_relay().await;
                Ok(())
            }
            "remote.pair" => self.pair().await,
            "remote.revoke" => {
                self.revoke(params["id"].as_str().ok_or("That `id` value is not the right shape.")?).await;
                Ok(())
            }
            _ => Err(format!("The engine does not know `{method}`.")),
        };
        if let Err(error) = &done {
            held(&self.inner).error = Some(error.clone());
        }
        self.changed();
        done?;
        serde_json::to_value(self.state()).map_err(|e| e.to_string())
    }

    fn set(&self, on: bool) {
        let key = if on { identity(&self.folder).map(|id| id.shown()) } else { Err(String::new()) };
        let (gone, start) = {
            let mut inner = held(&self.inner);
            if inner.kept.on == on && on {
                return;
            }
            inner.error = None;
            match key {
                Ok(key) => inner.key = Some(key),
                Err(error) if on => {
                    inner.error = Some(error);
                    return;
                }
                Err(_) => {}
            }
            inner.kept.on = on;
            self.save(&inner.kept);
            let gone = (!on).then(|| {
                inner.starting = false;
                inner.tailnet = None;
                inner.tailnet_dns = None;
                (inner.serving.take(), inner.pairing.take(), std::mem::take(&mut inner.links), inner.keeper.take())
            });
            (gone, on && !matches!(inner.kept.route(), Route::None))
        };
        drop(gone);
        if start {
            self.start();
        }
    }

    fn start(&self) {
        let remote = self.me();
        let mut inner = held(&self.inner);
        inner.starting = true;
        inner.keeper = Some(Task::spawn(async move { remote.keep().await }));
    }

    async fn keep(self: Arc<Self>) {
        if let Err(error) = self.serve().await {
            let mut inner = held(&self.inner);
            inner.starting = false;
            inner.error = Some(error);
            drop(inner);
            self.changed();
            return;
        }
        let mut wait = Duration::from_secs(1);
        loop {
            match self.connect().await {
                Ok(()) => break,
                Err(failure @ Failure::Said { status: 401, .. }) => {
                    let mut inner = held(&self.inner);
                    inner.starting = false;
                    inner.error = Some(failure.shown());
                    drop(inner);
                    self.changed();
                    return;
                }
                Err(failure) => {
                    held(&self.inner).error = Some(failure.shown());
                    self.changed();
                    nap(jittered(wait)).await;
                    wait = (wait * 2).min(LONGEST_WAIT);
                }
            }
        }
        loop {
            nap(REVOKE_AGAIN).await;
            self.tell_revoked().await;
        }
    }

    fn origin(&self) -> Option<String> {
        match held(&self.inner).kept.route() {
            Route::Address(origin) => Some(origin),
            Route::Tailscale(port) => Some(format!("http://127.0.0.1:{port}")),
            Route::None => None,
        }
    }

    fn direct_own(&self) -> Option<Arc<direct::Direct>> {
        held(&self.inner).serving.as_ref().map(|s| s.own.clone())
    }

    fn api(&self) -> Option<Api> {
        Some(Api::new(&self.origin()?, &identity(&self.folder).ok()?.device))
    }

    async fn serve(self: &Arc<Self>) -> Answer<()> {
        let port = {
            let inner = held(&self.inner);
            match inner.kept.route() {
                Route::Tailscale(port) if inner.serving.is_none() => port,
                Route::Address(_) | Route::Tailscale(_) | Route::None => return Ok(()),
            }
        };
        let own = direct::Direct::new(identity(&self.folder)?.device_public(), &self.folder);
        let mut tries = 0;
        let listener = loop {
            match tokio::net::TcpListener::bind(("127.0.0.1", port)).await {
                Ok(listener) => break listener,
                Err(error) if tries >= 20 => return Err(format!("Port {port} on this computer cannot be used: {error}.")),
                Err(_) => {
                    tries += 1;
                    tokio::time::sleep(Duration::from_millis(100)).await;
                }
            }
        };
        let loopback = Task::spawn(own.clone().serve(listener));
        let (remote, served) = (self.clone(), own.clone());
        let tailnet = Task::spawn(async move { remote.watch_tailnet(served, port).await });
        held(&self.inner).serving = Some(Serving { own, _loopback: loopback, _tailnet: tailnet });
        Ok(())
    }

    async fn bind_tailnet(&self, own: &Arc<direct::Direct>, ip: Ipv4Addr, port: u16) -> Option<Task> {
        if ip.is_loopback() {
            return Some(Task(None));
        }
        match direct::listen(ip, port).await {
            Ok(listener) => Some(Task::spawn(own.clone().serve(listener))),
            Err(error) => {
                crate::log_warn!("remote", "port {port} on Tailscale address {ip} could not be bound: {error}");
                None
            }
        }
    }

    async fn watch_tailnet(self: Arc<Self>, own: Arc<direct::Direct>, port: u16) {
        let mut serving: Option<(Ipv4Addr, Task)> = None;
        #[cfg(windows)]
        let mut firewall: Option<Task> = None;
        loop {
            let found = direct::tailscale_address().await;
            if serving.as_ref().map(|(ip, _)| *ip) != found {
                serving = None;
                let mut dns = None;
                let bound = match found {
                    Some(ip) => self.bind_tailnet(&own, ip, port).await.map(|task| (ip, task)),
                    None => None,
                };
                if let Some((ip, relay)) = bound {
                    #[cfg(windows)]
                    if !ip.is_loopback() && firewall.is_none() {
                        let remote = self.clone();
                        firewall = Some(Task::spawn(async move { remote.open_firewall().await }));
                    }
                    dns = direct::tailscale_dns_name().await;
                    serving = Some((ip, relay));
                }
                {
                    let mut inner = held(&self.inner);
                    inner.tailnet = serving.as_ref().map(|(ip, _)| *ip);
                    inner.tailnet_dns = dns;
                }
                self.changed();
            }
            nap(if serving.is_some() { Duration::from_secs(10) } else { Duration::from_secs(2) }).await;
        }
    }

    #[cfg(windows)]
    async fn open_firewall(self: Arc<Self>) {
        if let Err(true) = firewall::allow().await {
            held(&self.inner).error = Some(
                "Windows Firewall keeps your other devices from reaching this PC. To let them in, turn Remote control off and on again and click Yes."
                    .to_owned(),
            );
            self.changed();
        }
    }

    async fn connect(&self) -> Result<(), Failure> {
        self.tell_revoked().await;
        let claimed: Vec<String> = if let Some(own) = self.direct_own() {
            own.list_claimed_ids()
        } else {
            let api = self.api().ok_or_else(|| Failure::Network("no relay".into()))?;
            let listed = api.ask("GET", "/api/pairings", None).await?;
            listed["pairings"].as_array().map(|list| list.iter().filter_map(|p| p["pairingId"].as_str().map(str::to_owned)).collect()).unwrap_or_default()
        };
        let remote = self.me();
        {
            let mut inner = held(&self.inner);
            let before = inner.kept.phones.len();
            inner.kept.phones.retain(|phone| claimed.contains(&phone.id));
            if inner.kept.phones.len() != before {
                self.save(&inner.kept);
            }
            for phone in inner.kept.phones.clone() {
                if inner.links.contains_key(&phone.id) {
                    continue;
                }
                let Some(key) = key32(&phone.key) else { continue };
                let (remote, id) = (remote.clone(), phone.id.clone());
                let task = Task::spawn(async move { remote.link(id, LinkPeer::Paired(key)).await });
                inner.links.insert(phone.id, Link { state: LinkState::Connecting, here: false, _task: task });
            }
            inner.starting = false;
            inner.error = None;
        }
        self.changed();
        Ok(())
    }

    async fn tell_revoked(&self) {
        let ids = held(&self.inner).kept.revoking.clone();
        if ids.is_empty() {
            return;
        }
        if let Some(own) = self.direct_own() {
            for id in &ids {
                own.remove_pairing_direct(id);
            }
            let mut inner = held(&self.inner);
            inner.kept.revoking.retain(|kept| !ids.contains(kept));
            self.save(&inner.kept);
            return;
        }
        let Some(api) = self.api() else { return };
        for id in ids {
            if matches!(api.ask("DELETE", &format!("/api/pairings/{}", encode(&id)), None).await, Ok(_) | Err(Failure::Said { status: 404, .. })) {
                let mut inner = held(&self.inner);
                inner.kept.revoking.retain(|kept| *kept != id);
                self.save(&inner.kept);
            }
        }
    }

    async fn use_tailscale(&self) -> Answer<()> {
        {
            let inner = held(&self.inner);
            if !inner.kept.on {
                return Err("Turn on remote control first.".to_owned());
            }
            match inner.kept.route() {
                Route::Address(_) => return Err("Remove the relay first.".to_owned()),
                Route::Tailscale(_) => return Ok(()),
                Route::None => {}
            }
        }
        if direct::tailscale_address().await.is_none() {
            return Err("Tailscale is not running on this computer. Install it, sign in, and try again.".to_owned());
        }
        identity(&self.folder)?;
        let bytes = random32();
        let port = 20000 + u16::from_be_bytes([bytes[0], bytes[1]]) % 16384;
        {
            let mut inner = held(&self.inner);
            if !matches!(inner.kept.route(), Route::None) {
                return Ok(());
            }
            inner.kept.tailscale = Some(port);
            inner.error = None;
            self.save(&inner.kept);
        }
        self.start();
        Ok(())
    }

    async fn use_relay(&self, origin: &str) -> Answer<()> {
        {
            let inner = held(&self.inner);
            if !inner.kept.on {
                return Err("Turn on remote control first.".to_owned());
            }
            match inner.kept.route() {
                Route::Address(_) => return Err("Remove the relay first.".to_owned()),
                Route::Tailscale(_) => return Err("Stop using Tailscale first.".to_owned()),
                Route::None => {}
            }
        }
        let origin = relay::usable(origin).ok_or("A relay's address begins with https:// and has nothing after its name.")?;
        let identity = identity(&self.folder)?;
        match Api::new(&origin, &identity.device).ask("GET", "/api/relay", None).await {
            Ok(_) => {}
            Err(Failure::Network(_)) => return Err("No relay answered at that address.".to_owned()),
            Err(f) if f.code() == "unauthorized" => return Err("That relay does not answer to this computer. Set its OWNER to this computer's key.".to_owned()),
            Err(f) if f.code().is_empty() => return Err("No relay answered at that address.".to_owned()),
            Err(f) => return Err(f.shown()),
        }
        let start = {
            let mut inner = held(&self.inner);
            if !matches!(inner.kept.route(), Route::None) {
                return Ok(());
            }
            inner.kept.relay = Some(Relay { origin });
            inner.error = None;
            self.save(&inner.kept);
            inner.kept.on
        };
        if start {
            self.start();
        }
        Ok(())
    }

    async fn forget_relay(&self) {
        // Read before the loop: a guard in a `for`'s own line is held through its body, which takes it again.
        let ids: Vec<String> = held(&self.inner).kept.phones.iter().map(|p| p.id.clone()).collect();
        for id in ids {
            self.forget(&id, true);
        }
        self.cancel_pair();
        self.tell_revoked().await;
        let gone = {
            let mut inner = held(&self.inner);
            inner.kept.relay = None;
            inner.kept.tailscale = None;
            inner.tailnet = None;
            inner.tailnet_dns = None;
            inner.kept.revoking.clear();
            inner.kept.phones.clear();
            inner.starting = false;
            inner.error = None;
            self.save(&inner.kept);
            (inner.serving.take(), inner.pairing.take(), std::mem::take(&mut inner.links), inner.keeper.take())
        };
        drop(gone);
        direct::Direct::erase(&self.folder);
        self.changed();
    }

    fn reached(&self) -> Answer<String> {
        let inner = held(&self.inner);
        if !inner.kept.on {
            return Err("Turn on remote control first.".to_owned());
        }
        match inner.kept.route() {
            Route::Address(origin) => Ok(origin),
            Route::Tailscale(port) => Ok(format!("http://{}:{port}", inner.tailnet.ok_or("Tailscale is not running on this computer.")?)),
            Route::None => Err("Choose Tailscale or a relay first.".to_owned()),
        }
    }

    async fn pair(&self) -> Answer<()> {
        let reached = self.reached()?;
        if held(&self.inner).pairing.as_ref().is_some_and(|p| p.reached == reached) {
            return Ok(());
        }
        self.cancel_pair();
        let pairing = self.make_pairing(&reached).await?;
        let mut inner = held(&self.inner);
        inner.error = None;
        inner.pairing = Some(pairing);
        Ok(())
    }

    async fn make_pairing(&self, reached: &str) -> Answer<Pairing> {
        let identity = identity(&self.folder)?;
        let (id, secret, expires_at, phrase) = if let Some(own) = self.direct_own() {
            let raw_secret: [u8; 14] = random32()[..14].try_into().expect("14 bytes");
            let secret = Zeroizing::new(phrase::derive_secret(&raw_secret));
            let claim = Zeroizing::new(noise::claim(&secret));
            let (id, relay_expires) = own.create_pairing(&noise::claim_hash(&claim), Some(&phrase::derive_pairing_id(&raw_secret)));
            let (tailnet, port) = {
                let inner = held(&self.inner);
                (inner.tailnet, inner.kept.tailscale)
            };
            let phrase = match (tailnet, port) {
                (Some(ip), Some(port)) if direct::in_tailnet(ip) => phrase::encode_tailscale(ip, port, &raw_secret),
                (Some(ip), Some(port)) if cfg!(debug_assertions) && ip.is_loopback() => phrase::encode_loopback(port, &raw_secret),
                _ => None,
            };
            (id, secret, relay_expires.min(now() + PAIRING_LASTS), phrase)
        } else {
            let api = self.api().ok_or("Choose Tailscale or a relay first.")?;
            let raw_secret: [u8; 10] = random32()[..10].try_into().expect("10 bytes");
            let secret = Zeroizing::new(phrase::derive_secret(&raw_secret));
            let claim = Zeroizing::new(noise::claim(&secret));
            let answer =
                api.ask("POST", "/api/pairings", Some(&json!({"claimHash": b64(&noise::claim_hash(&claim)), "short": true}))).await.map_err(|f| f.shown())?;
            let id = answer["pairingId"]
                .as_str()
                .filter(|id| !id.is_empty() && id.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_'))
                .ok_or("The relay's answer could not be read.")?
                .to_owned();
            let expires_at = answer["expiresAt"].as_i64().unwrap_or(i64::MAX).min(now() + PAIRING_LASTS);
            let phrase = unb64(&id).and_then(|b| <[u8; 8]>::try_from(b).ok()).map(|short| phrase::encode_relay(&short, &raw_secret));
            (id, secret, expires_at, phrase)
        };
        let link = pairing_link(reached, &id, &identity.session_public(), &secret);
        let rows = qr_rows(&link);
        let (remote, pairing_id) = (self.me(), id.clone());
        let task = Task::spawn(async move { remote.link(pairing_id, LinkPeer::Pairing { secret, failures: 0 }).await });
        let (remote, expiry_id) = (self.me(), id.clone());
        let expiry = Task::spawn(async move {
            tokio::time::sleep(Duration::from_millis((expires_at - now()).max(0) as u64)).await;
            Task::spawn(remote.renew_pairing(expiry_id)).detach();
        });
        Ok(Pairing { id, reached: reached.to_owned(), rows, link, phrase, expires_at, task: Some(task), _expiry: expiry })
    }

    fn cancel_pair(&self) {
        if let Some(id) = held(&self.inner).pairing.as_ref().map(|p| p.id.clone()) {
            self.end_pairing(&id, None);
        }
    }

    fn renew_pairing(self: Arc<Self>, id: String) -> std::pin::Pin<Box<dyn std::future::Future<Output = ()> + Send>> {
        Box::pin(async move {
            if held(&self.inner).pairing.as_ref().is_none_or(|p| p.id != id) {
                return;
            }
            self.end_pairing(&id, None);
            if let Err(why) = self.pair().await {
                crate::log_warn!("remote", "a new pairing could not be made: {why}");
            }
            self.changed();
        })
    }

    fn end_pairing(&self, id: &str, why: Option<&str>) {
        let gone = {
            let mut inner = held(&self.inner);
            let Some(pairing) = inner.pairing.take_if(|p| p.id == id) else { return };
            if let Some(why) = why {
                inner.error = Some(why.to_owned());
            }
            pairing
        };
        if let Some(own) = self.direct_own() {
            own.remove_pairing_direct(id);
        } else if let Some(api) = self.api() {
            let id = id.to_owned();
            Task::spawn(async move {
                let _ = api.ask("DELETE", &format!("/api/pairings/{}", encode(&id)), None).await;
            })
            .detach();
        }
        self.changed();
        drop(gone);
    }

    fn paired(&self, id: &str, key: &[u8; 32], name: &str, computer: bool) -> bool {
        {
            let mut inner = held(&self.inner);
            let Some(mut pairing) = inner.pairing.take_if(|p| p.id == id) else { return false };
            let task = pairing.task.take().expect("a pairing's connection runs until it is paired");
            let at = now();
            inner.kept.phones.push(Phone { id: id.to_owned(), name: cut(name), key: b64(key), paired_at: at, seen_at: Some(at), computer });
            self.save(&inner.kept);
            inner.links.insert(id.to_owned(), Link { state: LinkState::Joined, here: true, _task: task });
        }
        self.changed();
        true
    }

    fn is_computer(&self, id: &str) -> bool {
        held(&self.inner).kept.phones.iter().find(|p| p.id == id).is_some_and(|p| p.computer)
    }

    fn forget(&self, id: &str, tell: bool) {
        let gone = {
            let mut inner = held(&self.inner);
            inner.kept.phones.retain(|p| p.id != id);
            if tell && !inner.kept.revoking.iter().any(|kept| kept == id) {
                inner.kept.revoking.push(id.to_owned());
            }
            self.save(&inner.kept);
            inner.links.remove(id)
        };
        self.changed();
        drop(gone);
    }

    async fn revoke(&self, id: &str) {
        self.forget(id, true);
        self.tell_revoked().await;
    }

    fn link_state(&self, id: &str, state: LinkState) {
        let changed = held(&self.inner).links.get_mut(id).is_some_and(|link| {
            let diff = link.state != state;
            link.state = state;
            diff
        });
        if changed {
            self.changed();
        }
    }

    fn joined(&self, id: &str, here: bool) {
        if let Some(link) = held(&self.inner).links.get_mut(id) {
            link.state = LinkState::Joined;
            link.here = here;
        }
        self.changed();
    }

    fn here(&self, id: &str, here: bool) {
        {
            let mut inner = held(&self.inner);
            let Some(link) = inner.links.get_mut(id) else { return };
            if link.here == here {
                return;
            }
            link.here = here;
            if let Some(phone) = inner.kept.phones.iter_mut().find(|p| p.id == id) {
                phone.seen_at = Some(now());
                let kept = inner.kept.clone();
                self.save(&kept);
            }
        }
        self.changed();
    }

    fn stopped(&self, id: &str, why: &str) {
        let gone = {
            let mut inner = held(&self.inner);
            inner.error = Some(why.to_owned());
            inner.links.remove(id)
        };
        self.changed();
        drop(gone);
    }

    fn link(self: Arc<Self>, id: String, peer: LinkPeer) -> std::pin::Pin<Box<dyn std::future::Future<Output = ()> + Send>> {
        Box::pin(self.linked(id, peer))
    }

    async fn linked(self: Arc<Self>, id: String, mut peer: LinkPeer) {
        let mut wait = Duration::from_secs(1);
        loop {
            self.link_state(&id, LinkState::Connecting);
            match self.room(&id, &mut peer, &mut wait).await {
                Ended::Again => tokio::time::sleep(Duration::from_millis(250)).await,
                Ended::Network => {
                    self.link_state(&id, LinkState::Waiting);
                    nap(jittered(wait)).await;
                    wait = (wait * 2).min(LONGEST_WAIT);
                }
                Ended::Until(until) => {
                    self.link_state(&id, LinkState::Waiting);
                    nap(Duration::from_millis((until - now()).clamp(1000, 24 * 60 * 60 * 1000) as u64)).await;
                }
                Ended::Revoked => {
                    self.forget(&id, false);
                    return;
                }
                Ended::Failed => {
                    self.end_pairing(&id, Some("The phone could not be paired. Try again."));
                    return;
                }
                Ended::Stop(why) => {
                    match peer {
                        LinkPeer::Paired(_) => self.stopped(&id, why),
                        LinkPeer::Pairing { .. } => self.end_pairing(&id, Some(why)),
                    }
                    return;
                }
            }
        }
    }

    fn peer_reply(&self, computer: bool) -> String {
        let mut obj = json!({
            "v": 1,
            "name": computer_name(),
            "version": env!("CARGO_PKG_VERSION"),
            "role": if computer { "computer" } else { "phone" },
        });
        if let Some(dns) = held(&self.inner).tailnet_dns.clone() {
            obj["dns"] = json!(dns);
        }
        obj.to_string()
    }

    async fn room(&self, id: &str, peer: &mut LinkPeer, wait: &mut Duration) -> Ended {
        let Ok(identity) = identity(&self.folder) else { return Ended::Stop("This computer's remote keys cannot be read.") };
        let Some(origin) = self.origin() else { return Ended::Stop("The relay was removed.") };
        let url = relay::room(&origin, id);
        let connector = if url.starts_with("wss://") { tokio_tungstenite::Connector::Rustls(relay::tls()) } else { tokio_tungstenite::Connector::Plain };
        let config = WebSocketConfig::default().max_message_size(Some(1 << 20)).max_frame_size(Some(1 << 20));
        let Ok(Ok((socket, _))) =
            tokio::time::timeout(Duration::from_secs(20), tokio_tungstenite::connect_async_tls_with_config(url.as_str(), Some(config), true, Some(connector)))
                .await
        else {
            return Ended::Network;
        };
        let (mut sink, mut stream) = socket.split();

        let peer_here = match join_room(&mut sink, &mut stream, id, &identity.device).await {
            Ok(here) => here,
            Err(ended) => return ended,
        };
        let watch = Watch::new();
        if matches!(peer, LinkPeer::Paired(_)) {
            self.joined(id, peer_here);
        }

        let mut room = Room::default();
        let mut ping = tokio::time::interval(PING_EVERY);
        ping.reset();
        let mut heard_at = Instant::now();
        loop {
            let from_session = async {
                match room.session.as_mut() {
                    Some(Session::Live { from, .. }) => from.recv().await,
                    _ => std::future::pending().await,
                }
            };
            let flush_tick = async {
                match room.flush.as_mut() {
                    Some(interval) if !room.held_back.is_empty() => interval.tick().await,
                    _ => std::future::pending().await,
                }
            };
            let next = tokio::select! {
                frame = stream.next() => Next::Frame(frame),
                said = from_session => Next::Said(said),
                _ = ping.tick() => Next::Ping,
                _ = flush_tick => Next::Flush,
            };
            match next {
                Next::Ping => {
                    if watch.since() >= STEADY_AFTER {
                        *wait = Duration::from_secs(1);
                    }
                    if watch.slept() {
                        *wait = Duration::from_secs(1);
                        return Ended::Again;
                    }
                    if heard_at.elapsed() > SILENT_AT_MOST || sink.send(Message::Text("ping".into())).await.is_err() {
                        return Ended::Network;
                    }
                }
                Next::Flush => {
                    if flush_held(&mut sink, &mut room.session, &mut room.held_back).await.is_err() {
                        return Ended::Network;
                    }
                }
                Next::Said(None) => room.session = None,
                Next::Said(Some(said)) => {
                    let Some(Session::Live { channel, .. }) = room.session.as_mut() else { continue };
                    if let Some(interval) = room.flush.as_mut().filter(|_| !said.answer) {
                        room.held_back.enqueue(interval, said);
                    } else if send(&mut sink, channel, &said.line).await.is_err() {
                        return Ended::Network;
                    }
                }
                Next::Frame(frame) => {
                    heard_at = Instant::now();
                    let Some(Ok(frame)) = frame else { return Ended::Network };
                    if let Some(ended) = self.handle_frame((id, peer, &identity), frame, &mut room, &mut sink).await {
                        return ended;
                    }
                }
            }
        }
    }

    async fn handle_frame<S>(&self, (id, peer, identity): (&str, &mut LinkPeer, &Identity), frame: Message, room: &mut Room, sink: &mut S) -> Option<Ended>
    where
        S: futures_util::Sink<Message> + Unpin,
    {
        match frame {
            Message::Text(text) => self.handle_text((id, peer), &text, room, sink).await,
            Message::Binary(bytes) => self.handle_binary((id, peer, identity), &bytes, room, sink).await,
            Message::Close(frame) => Some(closed(frame)),
            Message::Ping(_) | Message::Pong(_) | Message::Frame(_) => None,
        }
    }

    async fn handle_text<S>(&self, (id, peer): (&str, &LinkPeer), text: &str, Room { session, held_back, flush }: &mut Room, sink: &mut S) -> Option<Ended>
    where
        S: futures_util::Sink<Message> + Unpin,
    {
        let said: Value = serde_json::from_str(text).unwrap_or_default();
        match said["type"].as_str() {
            Some("peer") => {
                let here = said["here"] == true;
                if matches!(peer, LinkPeer::Paired(_)) {
                    self.here(id, here);
                }
                if !here {
                    *session = None;
                    *held_back = Held::default();
                }
            }
            Some("pace") => {
                let pace = Duration::from_millis(said["everyMs"].as_u64().unwrap_or(0).min(60_000));
                if pace.is_zero() {
                    *flush = None;
                    if flush_held(sink, session, held_back).await.is_err() {
                        return Some(Ended::Network);
                    }
                } else {
                    let mut interval = tokio::time::interval(pace);
                    interval.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
                    interval.reset();
                    *flush = Some(interval);
                }
            }
            _ => {}
        }
        None
    }

    async fn handle_binary<S>(
        &self,
        (id, peer, identity): (&str, &mut LinkPeer, &Identity),
        bytes: &[u8],
        Room { session, held_back, .. }: &mut Room,
        sink: &mut S,
    ) -> Option<Ended>
    where
        S: futures_util::Sink<Message> + Unpin,
    {
        let Some((&kind, rest)) = bytes.split_first() else { return Some(broken(sink).await) };
        match kind {
            HELLO_PAIRING | HELLO_SESSION => {
                let psk = match (kind, &*peer) {
                    (HELLO_PAIRING, LinkPeer::Pairing { secret, .. }) => Some(&**secret),
                    (HELLO_PAIRING, LinkPeer::Paired(_)) => return None,
                    _ => None,
                };
                let Some(answering) = noise::answer(kind, rest, id, &identity.session, psk) else {
                    return (kind == HELLO_PAIRING && peer.record_failure()).then_some(Ended::Failed);
                };
                if kind == HELLO_SESSION && !matches!(*peer, LinkPeer::Paired(k) if k == answering.phone) {
                    return None;
                }
                let said: Value = serde_json::from_slice(&answering.payload).unwrap_or_default();
                let name = said["name"].as_str().unwrap_or("Phone").to_owned();
                let batch = said["batch"] == true;
                let computer = if kind == HELLO_PAIRING { said["kind"] == "computer" } else { self.is_computer(id) };
                let key = answering.phone;
                let (frame, channel) = answering.reply(self.peer_reply(computer).as_bytes())?;
                *session = Some(Session::Opening { channel, pairing: kind == HELLO_PAIRING, phone: key, name, batch, computer });
                *held_back = Held::default();
                sink.send(Message::Binary(frame.into())).await.is_err().then_some(Ended::Network)
            }
            HELLO_PHRASE => {
                let LinkPeer::Pairing { secret, .. } = &*peer else { return None };
                let Some(answering) = noise::answer_phrase(rest, id, &identity.session, secret) else {
                    return peer.record_failure().then_some(Ended::Failed);
                };
                let said: Value = serde_json::from_slice(&answering.payload).unwrap_or_default();
                let (name, batch, computer) = (said["name"].as_str().unwrap_or("Device").to_owned(), said["batch"] == true, said["kind"] == "computer");
                let (frame, finishing) = answering.reply(self.peer_reply(computer).as_bytes())?;
                *session = Some(Session::FinishingPhrase { finishing: Box::new(finishing), name, batch, computer });
                *held_back = Held::default();
                sink.send(Message::Binary(frame.into())).await.is_err().then_some(Ended::Network)
            }
            PHRASE_FINISH => {
                let Some(Session::FinishingPhrase { finishing, name, batch, computer }) = session.take() else {
                    return Some(broken(sink).await);
                };
                let Some((key, _, channel)) = finishing.finish(bytes) else {
                    return Some(if peer.record_failure() { Ended::Failed } else { broken(sink).await });
                };
                *session = Some(Session::Opening { channel, pairing: true, phone: key, name, batch, computer });
                None
            }
            CHUNK => {
                let opened = match session.as_mut() {
                    Some(Session::Opening { channel, .. } | Session::Live { channel, .. }) => channel.open(bytes),
                    Some(Session::FinishingPhrase { .. }) => return Some(broken(sink).await),
                    None => return None,
                };
                let Ok(message) = opened else {
                    if matches!(session, Some(Session::Opening { pairing: true, .. })) && peer.record_failure() {
                        return Some(Ended::Failed);
                    }
                    return Some(broken(sink).await);
                };
                if let Some(ended) = self.activate_opening(id, peer, session) {
                    return Some(ended);
                }
                if let (Some(message), Some(Session::Live { to, .. })) = (message, session.as_ref()) {
                    if to.try_send(message).is_err() {
                        return Some(broken(sink).await);
                    }
                }
                None
            }
            _ => Some(broken(sink).await),
        }
    }

    fn activate_opening(&self, id: &str, peer: &mut LinkPeer, session: &mut Option<Session>) -> Option<Ended> {
        let Some(Session::Opening { pairing, phone: key, name, computer, .. }) = session.as_ref() else { return None };
        let is_computer = *computer;
        if *pairing {
            if !self.paired(id, key, name, is_computer) {
                return Some(Ended::Stop("The pairing ended."));
            }
            *peer = LinkPeer::Paired(*key);
        } else {
            self.here(id, true);
        }
        let Some(engine) = self.engine() else { return Some(Ended::Stop("Umbratic is closing.")) };
        let Some(Session::Opening { channel, batch, .. }) = session.take() else { return None };
        let ((to, requests), (said, from)) = (mpsc::channel(256), mpsc::channel(256));
        let role = if is_computer { Role::Computer } else { Role::Phone };
        let task = Task::spawn(crate::server::converse(engine, role, PhoneIn(requests), PhoneOut(said)));
        *session = Some(Session::Live { channel, batch, to, from, _task: task });
        None
    }
}

async fn flush_held<S>(sink: &mut S, session: &mut Option<Session>, held_back: &mut Held) -> Result<(), ()>
where
    S: futures_util::Sink<Message> + Unpin,
{
    let Some(Session::Live { channel, batch, .. }) = session.as_mut() else { return Ok(()) };
    for line in held_back.take(*batch) {
        send(sink, channel, &line).await?;
    }
    Ok(())
}

async fn join_room<S, R>(sink: &mut S, stream: &mut R, id: &str, device: &SigningKey) -> Result<bool, Ended>
where
    S: futures_util::Sink<Message> + Unpin,
    R: futures_util::Stream<Item = Result<Message, tokio_tungstenite::tungstenite::Error>> + Unpin,
{
    let next_json = async |stream: &mut R| -> Result<Value, Ended> {
        loop {
            match tokio::time::timeout(Duration::from_secs(20), stream.next()).await {
                Ok(Some(Ok(Message::Text(text)))) => return serde_json::from_str(text.as_str()).map_err(|_| Ended::Network),
                Ok(Some(Ok(Message::Close(frame)))) => return Err(closed(frame)),
                Ok(Some(Ok(Message::Ping(_) | Message::Pong(_)))) => continue,
                _ => return Err(Ended::Network),
            }
        }
    };
    let challenge = next_json(stream).await?;
    let Some(nonce) = challenge["nonce"].as_str().filter(|_| challenge["type"] == "challenge") else { return Err(Ended::Network) };
    let signature = device.sign(noise::hello_text(id, "desktop", nonce).as_bytes());
    let hello = json!({"type": "hello", "signature": b64(&signature.to_bytes())}).to_string();
    if sink.send(Message::Text(hello.into())).await.is_err() {
        return Err(Ended::Network);
    }
    let joined = next_json(stream).await?;
    if joined["type"] != "joined" {
        return Err(Ended::Network);
    }
    Ok(joined["peer"] == true)
}

enum LinkPeer {
    Pairing { secret: Zeroizing<[u8; 32]>, failures: u32 },
    Paired([u8; 32]),
}

impl LinkPeer {
    fn record_failure(&mut self) -> bool {
        match self {
            Self::Pairing { failures, .. } => {
                *failures += 1;
                *failures >= MOST_FAILURES
            }
            Self::Paired(_) => false,
        }
    }
}

async fn send<S>(sink: &mut S, channel: &mut Channel, line: &str) -> Result<(), ()>
where
    S: futures_util::Sink<Message> + Unpin,
{
    let frames = channel.seal(line.as_bytes());
    if frames.len() == 1 {
        let frame = frames.into_iter().next().expect("at least one chunk");
        return sink.send(Message::Binary(frame.into())).await.map_err(|_| ());
    }
    for (index, frame) in frames.into_iter().enumerate() {
        sink.feed(Message::Binary(frame.into())).await.map_err(|_| ())?;
        if (index + 1) % 8 == 0 {
            sink.flush().await.map_err(|_| ())?;
        }
    }
    sink.flush().await.map_err(|_| ())
}

async fn broken<S>(sink: &mut S) -> Ended
where
    S: futures_util::Sink<Message> + Unpin,
{
    let _ = sink.send(Message::Close(Some(CloseFrame { code: CloseCode::Policy, reason: "".into() }))).await;
    Ended::Again
}

fn closed(frame: Option<CloseFrame>) -> Ended {
    let Some(frame) = frame else { return Ended::Network };
    match u16::from(frame.code) {
        4401 => Ended::Stop("The relay did not accept this computer."),
        4403 => Ended::Revoked,
        4409 => Ended::Stop("This computer joined the room from elsewhere."),
        4413 | 4408 => Ended::Again,
        4429 => serde_json::from_str::<Value>(frame.reason.as_str()).ok().and_then(|r| r["until"].as_i64()).map_or(Ended::Network, Ended::Until),
        _ => Ended::Network,
    }
}

enum Ended {
    Again,
    Network,
    Until(i64),
    Revoked,
    Failed,
    Stop(&'static str),
}

enum Next {
    Frame(Option<Result<Message, tokio_tungstenite::tungstenite::Error>>),
    Said(Option<Said>),
    Ping,
    Flush,
}

#[derive(Default)]
struct Room {
    session: Option<Session>,
    held_back: Held,
    flush: Option<tokio::time::Interval>,
}

enum Session {
    FinishingPhrase { finishing: Box<noise::FinishingPhrase>, name: String, batch: bool, computer: bool },
    Opening { channel: Channel, pairing: bool, phone: [u8; 32], name: String, batch: bool, computer: bool },
    Live { channel: Channel, batch: bool, to: mpsc::Sender<Vec<u8>>, from: mpsc::Receiver<Said>, _task: Task },
}

struct Said {
    line: String,
    answer: bool,
    subject: Option<String>,
}

struct PhoneIn(mpsc::Receiver<Vec<u8>>);
impl Inbound for PhoneIn {
    async fn receive(&mut self) -> Option<Vec<u8>> {
        self.0.recv().await
    }
}

struct PhoneOut(mpsc::Sender<Said>);
impl Outbound for PhoneOut {
    async fn send(&mut self, message: Outgoing<'_>) -> bool {
        let said = match message {
            Outgoing::Answer(line) => Said { line: line.to_owned(), answer: true, subject: None },
            Outgoing::Event { line, subject } => Said { line: line.to_owned(), answer: false, subject },
        };
        self.0.send(said).await.is_ok()
    }
}

#[derive(Default)]
struct Held(Vec<(Option<String>, String)>);

impl Held {
    fn enqueue(&mut self, interval: &mut tokio::time::Interval, said: Said) {
        if self.is_empty() {
            interval.reset();
        }
        self.hold(said.line, said.subject);
    }

    fn hold(&mut self, line: String, subject: Option<String>) {
        if let Some(subject) = &subject {
            self.0.retain(|(held, _)| held.as_ref() != Some(subject));
        }
        self.0.push((subject, line));
    }

    fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    fn take(&mut self, batch: bool) -> Vec<String> {
        let lines: Vec<String> = std::mem::take(&mut self.0).into_iter().map(|(_, line)| line).collect();
        if batch && lines.len() > 1 {
            vec![format!("{{\"batch\":[{}]}}", lines.join(","))]
        } else {
            lines
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pacing_keeps_the_newest_of_each_subject() {
        let mut held = Held::default();
        held.hold("message 1".into(), None);
        held.hold("stream a 1".into(), Some("stream\nc\na".into()));
        held.hold("stream b 1".into(), Some("stream\nc\nb".into()));
        held.hold("message 2".into(), None);
        held.hold("stream a 2".into(), Some("stream\nc\na".into()));
        held.hold("snapshot 1".into(), Some("snapshot".into()));
        held.hold("snapshot 2".into(), Some("snapshot".into()));
        assert_eq!(held.take(false), ["message 1", "stream b 1", "message 2", "stream a 2", "snapshot 2"]);
        assert!(held.is_empty());
        held.hold(r#"{"event":"message","data":{"id":1}}"#.into(), None);
        held.hold(r#"{"event":"stream","data":"a"}"#.into(), Some("stream".into()));
        let batch = held.take(true);
        assert_eq!(batch, [r#"{"batch":[{"event":"message","data":{"id":1}},{"event":"stream","data":"a"}]}"#]);
        assert_eq!(serde_json::from_str::<Value>(&batch[0]).unwrap()["batch"][1]["data"], "a");
        held.hold(r#"{"event":"stream","data":"b"}"#.into(), Some("stream".into()));
        assert_eq!(held.take(true), [r#"{"event":"stream","data":"b"}"#]);
    }

    #[test]
    fn the_keys_are_made_once_and_kept_from_others() {
        let data = tempfile::tempdir().unwrap();
        let folder = data.path().join("remote");
        let first = identity(&folder).unwrap();
        let again = identity(&folder).unwrap();
        assert_eq!(first.device_public(), again.device_public());
        assert_eq!(first.session_public(), again.session_public());
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(std::fs::metadata(folder.join("identity.json")).unwrap().permissions().mode() & 0o777, 0o600);
            assert_eq!(std::fs::metadata(&folder).unwrap().permissions().mode() & 0o777, 0o700);
        }
        assert_eq!(std::fs::read_dir(&folder).unwrap().count(), 1);
        assert!(!write_private(&folder.join("identity.json"), b"other", true).unwrap());
        assert_eq!(identity(&folder).unwrap().device_public(), first.device_public());
    }

    #[test]
    fn the_qr_holds_the_link() {
        let link = pairing_link("https://relay.example", "AAAAAAAAAAAAAAAAAAAAAA", &[1; 32], &[2; 32]);
        assert!(link.starts_with("umbratic://pair?v=1&r=https%3A%2F%2Frelay.example&p=AAAAAAAAAAAAAAAAAAAAAA&k="));
        assert!(link.ends_with(&format!("&s={}", b64(&[2; 32]))));
        let rows = qr_rows(&link);
        assert!(rows.len() >= 21 && rows.iter().all(|row| row.len() == rows.len() && row.bytes().all(|b| b == b'0' || b == b'1')));
        assert!(rows[0].starts_with("1111111") && rows[1].starts_with("1000001"));
    }

    #[test]
    fn remote_off_makes_nothing() {
        let data = tempfile::tempdir().unwrap();
        let remote = Remote::new(data.path());
        assert_eq!(remote.state().status, RemoteStatus::Off);
        assert!(remote.state().key.is_none() && remote.state().code.is_none());
        assert!(!data.path().join("remote").exists());
    }

    #[test]
    fn close_codes_mean_what_the_page_says() {
        let close = |code: u16, reason: &str| closed(Some(CloseFrame { code: CloseCode::from(code), reason: reason.to_owned().into() }));
        assert!(matches!(close(4403, ""), Ended::Revoked));
        assert!(matches!(close(4401, ""), Ended::Stop(_)));
        assert!(matches!(close(4409, ""), Ended::Stop(_)));
        assert!(matches!(close(4413, ""), Ended::Again));
        assert!(matches!(close(4429, r#"{"until": 5}"#), Ended::Until(5)));
        assert!(matches!(close(1006, ""), Ended::Network));
        assert!(matches!(closed(None), Ended::Network));
    }
}
