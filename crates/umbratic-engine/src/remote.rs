//! Remote control, the computer's half (`docs/remote.md`): how a phone reaches it, over the person's Tailscale network
//! with the engine as its own relay (`remote/direct.rs`) or through a relay of theirs named by its address, pairing a
//! phone with a QR, and one connection to the relay for each paired phone, in which the phone's sessions run sealed
//! end to end (`remote/noise.rs`) through the same session as a window's (`server::converse`), as the phone role
//! (`remote/role.rs`).
//!
//! Off until the person turns it on: with it off nothing connects, nothing is looked up and no file is made. What it
//! keeps is in `remote/` in the data folder, readable by the person alone: the computer's keys (`identity.json`), and
//! the relay with the paired phones (`state.json`), and the other computers this one reaches (`environments.json`). There is no account and no token. Nothing it holds is logged.

pub mod direct;
pub mod environments;
#[cfg_attr(not(windows), allow(dead_code))]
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

/// How long a pairing's QR is shown at most, should the relay say longer.
const PAIRING_LASTS: i64 = 24 * 60 * 60 * 1000;
/// The longest a reconnect waits.
const LONGEST_WAIT: Duration = Duration::from_secs(15);
/// In a room this long, a connection was a good one: after it, the wait starts from the shortest again.
const STEADY_AFTER: Duration = Duration::from_secs(30);
/// How often the computer says `ping`, and how long a connection may be silent before it is taken for lost.
const PING_EVERY: Duration = Duration::from_secs(10);
const SILENT_AT_MOST: Duration = Duration::from_secs(25);
/// How often revocations the relay did not hear are told again.
const REVOKE_AGAIN: Duration = Duration::from_secs(5 * 60);
/// Failed pairing handshakes after which the pairing ends.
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

    /// Lets it go on by itself: for a task that drops what holds it.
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

    /// The device key and its code, as Settings shows them.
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

/// Writes a file readable by the person alone, all at once: it is made under another name and moved into place.
/// With `fresh`, an existing file is kept and `false` returned.
fn write_private(path: &Path, bytes: &[u8], fresh: bool) -> std::io::Result<bool> {
    use std::io::Write;
    let folder = path.parent().expect("a file in a folder");
    let temporary = folder.join(format!(".{}.{}", path.file_name().and_then(|name| name.to_str()).unwrap_or("file"), b64(&random32()[..9])));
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
        // A link fails where a file is already there: two that make the keys at once keep the same ones.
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

/// The folder remote control keeps its files in, made readable by the person alone.
fn make_folder(folder: &Path) -> Answer<()> {
    std::fs::create_dir_all(folder).map_err(|error| format!("Remote control's folder could not be made: {error}."))?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = std::fs::set_permissions(folder, std::fs::Permissions::from_mode(0o700));
    }
    Ok(())
}

/// The computer's keys from `identity.json`, made the first time they are needed.
fn identity(folder: &Path) -> Answer<Identity> {
    let path = folder.join("identity.json");
    let read = |text: &str| -> Option<Identity> {
        let file: IdentityFile = serde_json::from_str(text).ok()?;
        let device = SigningKey::from_bytes(&key32(&file.device_key)?);
        Some(Identity { device, session: Zeroizing::new(key32(&file.session_key)?) })
    };
    if let Ok(text) = std::fs::read_to_string(&path) {
        return read(&text).ok_or_else(|| "This computer's remote keys cannot be read.".to_owned());
    }
    make_folder(folder)?;
    let (device, session) = (random32(), random32());
    let text = Zeroizing::new(
        serde_json::to_string(&IdentityFile { device_key: b64(device.as_ref()), session_key: b64(session.as_ref()) }).expect("strings serialize"),
    );
    write_private(&path, text.as_bytes(), true).map_err(|error| format!("This computer's remote keys could not be kept: {error}."))?;
    let text = std::fs::read_to_string(&path).map_err(|error| format!("This computer's remote keys could not be read: {error}."))?;
    read(&text).ok_or_else(|| "This computer's remote keys cannot be read.".to_owned())
}

/// A paired device (phone or desktop computer), as the computer keeps it.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Phone {
    /// The pairing's id, which is the room's.
    id: String,
    name: String,
    /// Its X25519 public key, taken when the pairing handshake succeeded.
    key: String,
    paired_at: i64,
    seen_at: Option<i64>,
    /// True when this pairing is another desktop Umbratic window (full remote control), false for a phone.
    #[serde(default)]
    computer: bool,
}

/// The relay this computer uses, as it is kept.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Relay {
    origin: String,
}

/// What `state.json` keeps.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
struct Kept {
    on: bool,
    /// A relay of the person's own, by its address.
    relay: Option<Relay>,
    /// Tailscale is used in place of one: the port the engine serves its own relay on.
    tailscale: Option<u16>,
    phones: Vec<Phone>,
    /// Pairings forgotten here that the relay has not heard of yet.
    revoking: Vec<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum LinkState {
    Connecting,
    Joined,
    /// Waiting to try again after the network failed.
    Waiting,
}

struct Link {
    state: LinkState,
    here: bool,
    _task: Task,
}

/// The engine's own relay, while Tailscale is used: served to the engine itself on this computer, and to phones on
/// the Tailscale address for as long as there is one.
struct Serving {
    own: Arc<direct::Direct>,
    _loopback: Task,
    _tailnet: Task,
}

impl Drop for Serving {
    fn drop(&mut self) {
        // Its listeners end with their tasks; the connections they took are each told to go.
        self.own.shut();
    }
}

struct Pairing {
    id: String,
    /// The address its phrase and QR name.
    reached: String,
    rows: Vec<String>,
    link: String,
    phrase: Option<String>,
    expires_at: i64,
    /// The room's connection, which goes on as the phone's once it is paired.
    task: Option<Task>,
    _expiry: Task,
}

#[derive(Default)]
struct Inner {
    kept: Kept,
    /// This computer's device key and its code, read once remote is on.
    key: Option<(String, String)>,
    serving: Option<Serving>,
    /// This computer's Tailscale address, while its own relay is served there.
    tailnet: Option<Ipv4Addr>,
    /// This computer's Tailscale MagicDNS name, when Tailscale reports one.
    tailnet_dns: Option<String>,
    pairing: Option<Pairing>,
    links: HashMap<String, Link>,
    keeper: Option<Task>,
    /// Connecting has begun and not got as far as the rooms.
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
    mutex.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
}

/// This computer's name, as phones are shown it.
pub(crate) fn computer_name() -> String {
    #[cfg(unix)]
    {
        let mut buffer = [0u8; 256];
        // SAFETY: the buffer is as long as it is said to be.
        if unsafe { libc::gethostname(buffer.as_mut_ptr().cast(), buffer.len()) } == 0 {
            let end = buffer.iter().position(|&b| b == 0).unwrap_or(buffer.len());
            let name = String::from_utf8_lossy(&buffer[..end]).into_owned();
            let name = name.strip_suffix(".local").unwrap_or(&name).to_owned();
            if !name.trim().is_empty() {
                return cut(&name);
            }
        }
    }
    #[cfg(windows)]
    if let Some(name) = std::env::var("COMPUTERNAME").ok().filter(|name| !name.trim().is_empty()) {
        return cut(&name);
    }
    "Computer".to_owned()
}

/// Percent-encodes all but the unreserved characters.
fn encode(text: &str) -> String {
    text.bytes().map(|b| if b.is_ascii_alphanumeric() || b"-._~".contains(&b) { (b as char).to_string() } else { format!("%{b:02X}") }).collect()
}

/// The link the QR holds.
pub fn pairing_link(origin: &str, pairing_id: &str, computer: &[u8; 32], secret: &[u8; 32]) -> String {
    format!("umbratic://pair?v=1&r={}&p={}&k={}&s={}", encode(origin), encode(pairing_id), b64(computer), b64(secret))
}

/// The QR's modules by row, "1" dark, with no quiet zone: the interface draws one.
pub fn qr_rows(text: &str) -> Vec<String> {
    let Ok(code) = qrcodegen::QrCode::encode_text(text, qrcodegen::QrCodeEcc::Medium) else { return Vec::new() };
    (0..code.size()).map(|y| (0..code.size()).map(|x| if code.get_module(x, y) { '1' } else { '0' }).collect()).collect()
}

/// Tells whether the computer slept since it was made: the wall clock counts sleep, the monotonic one does not.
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

/// A wait that ends early when the computer wakes from sleep.
async fn nap(length: Duration) {
    let watch = Watch::new();
    while watch.since() < length && !watch.slept() {
        tokio::time::sleep(Duration::from_secs(1).min(length.saturating_sub(watch.since()))).await;
    }
}

/// `wait` with a quarter of it more or less, at random.
fn jittered(wait: Duration) -> Duration {
    let mut byte = [0u8; 1];
    let _ = getrandom::fill(&mut byte);
    let factor = 0.75 + f64::from(byte[0]) / 255.0 * 0.5;
    wait.mul_f64(factor)
}

impl Remote {
    pub fn new(data: &Path) -> Arc<Remote> {
        let folder = data.join("remote");
        let mut kept: Kept = std::fs::read_to_string(folder.join("state.json")).ok().and_then(|text| serde_json::from_str(&text).ok()).unwrap_or_default();
        kept.relay = kept.relay.filter(|relay| relay::usable(&relay.origin).as_deref() == Some(relay.origin.as_str()));
        if kept.relay.is_some() {
            kept.tailscale = None;
        }
        if kept.relay.is_none() && kept.tailscale.is_none() {
            // Phones are a relay's: without one, as after an Umbratic that had a relay of its own, none is paired.
            kept.phones.clear();
            kept.revoking.clear();
        }
        let key = if kept.on { identity(&folder).ok().map(|identity| identity.shown()) } else { None };
        Arc::new_cyclic(|me| Remote { folder, inner: Mutex::new(Inner { kept, key, ..Inner::default() }), engine: OnceLock::new(), me: me.clone() })
    }

    fn me(&self) -> Arc<Remote> {
        self.me.upgrade().expect("the engine holds remote control")
    }

    fn engine(&self) -> Option<Arc<Engine>> {
        self.engine.get()?.upgrade()
    }

    /// Joins the engine, and connects if remote was on when the engine last closed.
    pub fn attach(&self, engine: Weak<Engine>) {
        let _ = self.engine.set(engine);
        let resume = {
            let inner = held(&self.inner);
            inner.kept.on && (inner.kept.relay.is_some() || inner.kept.tailscale.is_some())
        };
        if resume {
            self.start();
        }
    }

    /// The whole state, as the window is sent it.
    pub fn state(&self) -> State {
        let inner = held(&self.inner);
        let kept = &inner.kept;
        let status = if !kept.on {
            RemoteStatus::Off
        } else if (kept.relay.is_none() && inner.tailnet.is_none()) || inner.links.values().any(|link| link.state == LinkState::Waiting) {
            RemoteStatus::Offline
        } else if inner.starting || inner.links.values().any(|link| link.state == LinkState::Connecting) {
            RemoteStatus::Connecting
        } else {
            RemoteStatus::Ready
        };
        State {
            on: kept.on,
            key: inner.key.as_ref().filter(|_| kept.on).map(|(key, _)| key.clone()),
            code: inner.key.as_ref().filter(|_| kept.on).map(|(_, code)| code.clone()),
            relay: match (&kept.relay, kept.tailscale) {
                (Some(relay), _) => Some(RemoteRelay { kind: RemoteRelayKind::Address, origin: Some(relay.origin.clone()) }),
                (None, Some(port)) => Some(RemoteRelay { kind: RemoteRelayKind::Tailscale, origin: inner.tailnet.map(|ip| format!("http://{ip}:{port}")) }),
                (None, None) => None,
            },
            pairing: inner.pairing.as_ref().map(|pairing| RemotePairing {
                rows: pairing.rows.clone(),
                link: pairing.link.clone(),
                phrase: pairing.phrase.clone(),
                expires_at: pairing.expires_at,
            }),
            phones: kept
                .phones
                .iter()
                .map(|phone| RemotePhone {
                    id: phone.id.clone(),
                    name: phone.name.clone(),
                    paired_at: phone.paired_at,
                    here: inner.links.get(&phone.id).is_some_and(|link| link.here && link.state == LinkState::Joined),
                    seen_at: phone.seen_at,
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

    /// Writes `state.json`. Called with the state held, so writes never cross.
    fn save(&self, kept: &Kept) {
        if make_folder(&self.folder).is_err() {
            return;
        }
        let text = Zeroizing::new(serde_json::to_string(kept).expect("the state serializes"));
        if let Err(error) = write_private(&self.folder.join("state.json"), text.as_bytes(), false) {
            crate::log_warn!("remote", "the remote state could not be kept: {error}");
        }
    }

    /// Answers `remote.*` for the window on this computer.
    pub async fn call(&self, method: &str, params: &Value) -> Answer {
        let done = match method {
            "remote.get" => Ok(()),
            "remote.set" => {
                let on = params["on"].as_bool().ok_or("That `on` value is not the right shape.")?;
                self.set(on);
                Ok(())
            }
            "remote.tailscale" => self.use_tailscale().await,
            "remote.relay" => {
                let origin = params["origin"].as_str().ok_or("That `origin` value is not the right shape.")?;
                self.use_relay(origin).await
            }
            "remote.forget" => {
                self.forget_relay().await;
                Ok(())
            }
            "remote.pair" => self.pair().await,
            "remote.revoke" => {
                let id = params["id"].as_str().ok_or("That `id` value is not the right shape.")?;
                self.revoke(id).await;
                Ok(())
            }
            _ => Err(format!("The engine does not know `{method}`.")),
        };
        if let Err(error) = &done {
            held(&self.inner).error = Some(error.clone());
        }
        self.changed();
        done?;
        serde_json::to_value(self.state()).map_err(|error| error.to_string())
    }

    /// Turns remote on, or off: off closes every connection at once, and phones stay paired.
    fn set(&self, on: bool) {
        // The keys are made when remote is first turned on: Settings shows the device key and its code.
        let key = if on { identity(&self.folder).map(|identity| identity.shown()) } else { Err(String::new()) };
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
            let gone = if on {
                Vec::new()
            } else {
                inner.starting = false;
                inner.tailnet = None;
                inner.tailnet_dns = None;
                vec![(inner.serving.take(), inner.pairing.take(), std::mem::take(&mut inner.links), inner.keeper.take())]
            };
            (gone, on && (inner.kept.relay.is_some() || inner.kept.tailscale.is_some()))
        };
        // Dropped, each task stops where it is, and its connection with it.
        drop(gone);
        if start {
            self.start();
        }
    }

    /// Connects: learns from the relay which phones are still paired, and joins each one's room.
    fn start(&self) {
        let remote = self.me();
        let mut inner = held(&self.inner);
        inner.starting = true;
        inner.keeper = Some(Task::spawn(async move { remote.keep().await }));
    }

    async fn keep(self: Arc<Self>) {
        if let Err(error) = self.serve().await {
            {
                let mut inner = held(&self.inner);
                inner.starting = false;
                inner.error = Some(error);
            }
            self.changed();
            return;
        }
        let mut wait = Duration::from_secs(1);
        loop {
            match self.connect().await {
                Ok(()) => break,
                Err(failure @ Failure::Said { status: 401, .. }) => {
                    // The relay answers to other computers, or this one's clock is off: asking again changes nothing.
                    {
                        let mut inner = held(&self.inner);
                        inner.starting = false;
                        inner.error = Some(failure.shown());
                    }
                    self.changed();
                    return;
                }
                Err(failure) => {
                    {
                        let mut inner = held(&self.inner);
                        inner.error = Some(failure.shown());
                    }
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

    /// Where this computer reaches its relay: the relay's address, or the engine's own on this computer.
    fn origin(&self) -> Option<String> {
        let inner = held(&self.inner);
        match (&inner.kept.relay, inner.kept.tailscale) {
            (Some(relay), _) => Some(relay.origin.clone()),
            (None, Some(port)) => Some(format!("http://127.0.0.1:{port}")),
            (None, None) => None,
        }
    }

    /// The in-process direct relay when using Tailscale.
    fn direct_own(&self) -> Option<Arc<direct::Direct>> {
        held(&self.inner).serving.as_ref().map(|serving| serving.own.clone())
    }

    /// The relay's API as this computer asks it, when it has a relay.
    fn api(&self) -> Option<Api> {
        Some(Api::new(&self.origin()?, &identity(&self.folder).ok()?.device))
    }

    /// With Tailscale, serves the engine's own relay: to the engine on this computer at once, and to phones on the
    /// Tailscale address whenever there is one.
    async fn serve(self: &Arc<Self>) -> Answer<()> {
        let port = {
            let inner = held(&self.inner);
            match inner.kept.tailscale {
                Some(port) if inner.kept.relay.is_none() && inner.serving.is_none() => port,
                _ => return Ok(()),
            }
        };
        let own = direct::Direct::new(identity(&self.folder)?.device_public(), &self.folder);
        // A listener that was just ended, as when remote is turned off and on, takes a moment to let the port go.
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

    /// Serves the engine's own relay on this computer's Tailscale address, and follows that address as Tailscale
    /// starts, stops or gives another.
    async fn watch_tailnet(self: Arc<Self>, own: Arc<direct::Direct>, port: u16) {
        let mut serving: Option<(Ipv4Addr, Task)> = None;
        // Windows lets no device in until its firewall is told to: asked once, the first time the address is served.
        #[cfg(windows)]
        let mut firewall: Option<Task> = None;
        loop {
            let found = direct::tailscale_address().await;
            if serving.as_ref().map(|(ip, _)| *ip) != found {
                // The earlier address's listener ends before another begins.
                serving = None;
                let mut dns = None;
                if let Some(ip) = found {
                    let relay = if ip.is_loopback() {
                        // A test's stand-in for the address: this computer's own listener already serves it.
                        Some(Task(None))
                    } else {
                        match direct::listen(ip, port).await {
                            Ok(listener) => {
                                #[cfg(windows)]
                                if firewall.is_none() {
                                    let remote = self.clone();
                                    firewall = Some(Task::spawn(async move { remote.open_firewall().await }));
                                }
                                Some(Task::spawn(own.clone().serve(listener)))
                            }
                            Err(error) => {
                                crate::log_warn!("remote", "port {port} on Tailscale address {ip} could not be bound: {error}");
                                None
                            }
                        }
                    };
                    if let Some(relay) = relay {
                        dns = direct::tailscale_dns_name().await;
                        serving = Some((ip, relay));
                    }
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

    /// Has Windows Defender Firewall let the person's other devices reach the engine over Tailscale (`firewall.rs`);
    /// when they decline, Settings says why their devices cannot get through.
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
            listed["pairings"]
                .as_array()
                .map(|list| list.iter().filter_map(|pairing| pairing["pairingId"].as_str().map(str::to_owned)).collect())
                .unwrap_or_default()
        };
        let remote = self.me();
        {
            let mut inner = held(&self.inner);
            // A phone the relay no longer has was removed there: it is forgotten here too.
            let before = inner.kept.phones.len();
            inner.kept.phones.retain(|phone| claimed.contains(&phone.id));
            if inner.kept.phones.len() != before {
                self.save(&inner.kept);
            }
            let phones: Vec<Phone> = inner.kept.phones.clone();
            for phone in phones {
                if inner.links.contains_key(&phone.id) {
                    continue;
                }
                let Some(key) = key32(&phone.key) else { continue };
                let (remote, id) = (remote.clone(), phone.id.clone());
                let task = Task::spawn(async move { remote.link(id, Some(key), None).await });
                inner.links.insert(phone.id.clone(), Link { state: LinkState::Connecting, here: false, _task: task });
            }
            inner.starting = false;
            inner.error = None;
        }
        self.changed();
        Ok(())
    }

    /// Tells the relay of the phones forgotten here that it has not heard of.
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
            match api.ask("DELETE", &format!("/api/pairings/{}", encode(&id)), None).await {
                Ok(_) | Err(Failure::Said { status: 404, .. }) => {
                    let mut inner = held(&self.inner);
                    inner.kept.revoking.retain(|kept| *kept != id);
                    self.save(&inner.kept);
                }
                Err(_) => {}
            }
        }
    }

    /// Uses Tailscale: the engine becomes its own relay, on a port chosen now and kept.
    async fn use_tailscale(&self) -> Answer<()> {
        {
            let inner = held(&self.inner);
            if !inner.kept.on {
                return Err("Turn on remote control first.".to_owned());
            }
            if inner.kept.relay.is_some() {
                return Err("Remove the relay first.".to_owned());
            }
            if inner.kept.tailscale.is_some() {
                return Ok(());
            }
        }
        if direct::tailscale_address().await.is_none() {
            return Err("Tailscale is not running on this computer. Install it, sign in, and try again.".to_owned());
        }
        identity(&self.folder)?;
        let bytes = random32();
        // Outside Windows' Hyper-V/WSL2 dynamic reservation range (49152-65535) and common dev ports.
        let port = 20000 + u16::from_be_bytes([bytes[0], bytes[1]]) % 16384;
        {
            let mut inner = held(&self.inner);
            if inner.kept.relay.is_some() || inner.kept.tailscale.is_some() {
                return Ok(());
            }
            inner.kept.tailscale = Some(port);
            inner.error = None;
            self.save(&inner.kept);
        }
        self.start();
        Ok(())
    }

    /// Takes the relay at an address the person gives, once it answers this computer.
    async fn use_relay(&self, origin: &str) -> Answer<()> {
        {
            let inner = held(&self.inner);
            if !inner.kept.on {
                return Err("Turn on remote control first.".to_owned());
            }
            if inner.kept.relay.is_some() {
                return Err("Remove the relay first.".to_owned());
            }
            if inner.kept.tailscale.is_some() {
                return Err("Stop using Tailscale first.".to_owned());
            }
        }
        let origin = relay::usable(origin).ok_or("A relay's address begins with https:// and has nothing after its name.")?;
        let identity = identity(&self.folder)?;
        match Api::new(&origin, &identity.device).ask("GET", "/api/relay", None).await {
            Ok(_) => {}
            Err(Failure::Network(_)) => return Err("No relay answered at that address.".to_owned()),
            Err(failure) if failure.code() == "unauthorized" => {
                return Err("That relay does not answer to this computer. Set its OWNER to this computer's key.".to_owned())
            }
            Err(failure) if failure.code().is_empty() => return Err("No relay answered at that address.".to_owned()),
            Err(failure) => return Err(failure.shown()),
        }
        let start = {
            let mut inner = held(&self.inner);
            if inner.kept.relay.is_some() || inner.kept.tailscale.is_some() {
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

    /// Forgets the relay, or stops using Tailscale: every phone is revoked first, and the relay told while it is
    /// still known.
    async fn forget_relay(&self) {
        let ids: Vec<String> = held(&self.inner).kept.phones.iter().map(|phone| phone.id.clone()).collect();
        for id in &ids {
            self.forget(id, true);
        }
        self.cancel_pair();
        self.tell_revoked().await;
        let gone = {
            let mut inner = held(&self.inner);
            inner.kept.relay = None;
            inner.kept.tailscale = None;
            inner.tailnet = None;
            inner.tailnet_dns = None;
            // Without the relay it cannot be told any more; the phones are out all the same.
            inner.kept.revoking.clear();
            inner.kept.phones.clear();
            inner.starting = false;
            inner.error = None;
            self.save(&inner.kept);
            (inner.serving.take(), inner.pairing.take(), std::mem::take(&mut inner.links), inner.keeper.take())
        };
        drop(gone);
        // What the engine's own relay kept of the phones goes with it.
        direct::Direct::erase(&self.folder);
        self.changed();
    }

    /// The address a phone reaches the relay at, which with Tailscale is this computer's own there.
    fn reached(&self) -> Answer<String> {
        let inner = held(&self.inner);
        if !inner.kept.on {
            return Err("Turn on remote control first.".to_owned());
        }
        match (&inner.kept.relay, inner.kept.tailscale) {
            (Some(relay), _) => Ok(relay.origin.clone()),
            (None, Some(port)) => Ok(format!("http://{}:{port}", inner.tailnet.ok_or("Tailscale is not running on this computer.")?)),
            (None, None) => Err("Choose Tailscale or a relay first.".to_owned()),
        }
    }

    /// Starts pairing a device: a secret for one device, its claim posted, the room joined, and the phrase & QR shown.
    /// A pairing under way at the same address is shown again: it lasts until a device takes it or it expires, however
    /// often the dialog is closed, so a phrase half typed on the other device stays good.
    async fn pair(&self) -> Answer<()> {
        let reached = self.reached()?;
        if held(&self.inner).pairing.as_ref().is_some_and(|pairing| pairing.reached == reached) {
            return Ok(());
        }
        self.cancel_pair();
        let pairing = self.make_pairing(&reached).await?;
        let mut inner = held(&self.inner);
        inner.error = None;
        inner.pairing = Some(pairing);
        Ok(())
    }

    /// A pairing: a secret for one device, its claim posted, and the room joined, waiting to be claimed until it
    /// expires. Produces both a 16-word pairing phrase (when supported) and a QR link.
    async fn make_pairing(&self, reached: &str) -> Answer<Pairing> {
        let identity = identity(&self.folder)?;
        let (id, secret, expires_at, phrase) = if let Some(own) = self.direct_own() {
            let rand = random32();
            let raw_secret: [u8; 14] = rand[..14].try_into().expect("14 bytes");
            let secret = Zeroizing::new(phrase::derive_secret(&raw_secret));
            let derived_id = phrase::derive_pairing_id(&raw_secret);
            let claim = Zeroizing::new(noise::claim(&secret));
            let (id, relay_expires) = own.create_pairing(&noise::claim_hash(&claim), Some(&derived_id));
            let expires_at = relay_expires.min(now() + PAIRING_LASTS);
            let (tailnet, port) = {
                let inner = held(&self.inner);
                (inner.tailnet, inner.kept.tailscale)
            };
            let phrase = match (tailnet, port) {
                (Some(ip), Some(port)) if direct::in_tailnet(ip) => phrase::encode_tailscale(ip, port, &raw_secret),
                (Some(ip), Some(port)) if cfg!(debug_assertions) && ip.is_loopback() => phrase::encode_loopback(port, &raw_secret),
                _ => None,
            };
            (id, secret, expires_at, phrase)
        } else {
            let api = self.api().ok_or("Choose Tailscale or a relay first.")?;
            let rand = random32();
            let raw_secret: [u8; 10] = rand[..10].try_into().expect("10 bytes");
            let secret = Zeroizing::new(phrase::derive_secret(&raw_secret));
            let claim = Zeroizing::new(noise::claim(&secret));
            let answer = api
                .ask("POST", "/api/pairings", Some(&json!({"claimHash": b64(&noise::claim_hash(&claim)), "short": true})))
                .await
                .map_err(|failure| failure.shown())?;
            let id = answer["pairingId"]
                .as_str()
                .filter(|id| !id.is_empty() && id.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_'))
                .ok_or("The relay's answer could not be read.")?
                .to_owned();
            let expires_at = answer["expiresAt"].as_i64().unwrap_or(i64::MAX).min(now() + PAIRING_LASTS);
            let phrase = unb64(&id).and_then(|bytes| <[u8; 8]>::try_from(bytes).ok()).map(|short_id| phrase::encode_relay(&short_id, &raw_secret));
            (id, secret, expires_at, phrase)
        };
        let link = pairing_link(reached, &id, &identity.session_public(), &secret);
        let rows = qr_rows(&link);
        let remote = self.me();
        let (pairing_id, secret) = (id.clone(), Some(secret));
        let task = Task::spawn(async move { remote.link(pairing_id, None, secret).await });
        let remote = self.me();
        let expiry_id = id.clone();
        let expiry = Task::spawn(async move {
            tokio::time::sleep(Duration::from_millis((expires_at - now()).max(0) as u64)).await;
            // A new one in its place, by a task of its own: ending this pairing ends this task.
            Task::spawn(remote.renew_pairing(expiry_id)).detach();
        });
        Ok(Pairing { id, reached: reached.to_owned(), rows, link, phrase, expires_at, task: Some(task), _expiry: expiry })
    }

    fn cancel_pair(&self) {
        let id = held(&self.inner).pairing.as_ref().map(|pairing| pairing.id.clone());
        if let Some(id) = id {
            self.end_pairing(&id, None);
        }
    }

    /// A pairing that lasted its day without a device taking it gives way to a new one, so the phrase shown is always
    /// good while the app is open; a restart makes a new one too, as pairings waiting are not kept.
    /// Boxed: a pairing makes the task that makes the next one.
    fn renew_pairing(self: Arc<Self>, id: String) -> std::pin::Pin<Box<dyn std::future::Future<Output = ()> + Send>> {
        Box::pin(async move {
            if !held(&self.inner).pairing.as_ref().is_some_and(|pairing| pairing.id == id) {
                return;
            }
            self.end_pairing(&id, None);
            if let Err(why) = self.pair().await {
                crate::log_warn!("remote", "a new pairing could not be made: {why}");
            }
            self.changed();
        })
    }

    /// Ends a pairing under way: the relay is told, and the phrase & QR go.
    fn end_pairing(&self, id: &str, why: Option<&str>) {
        let gone = {
            let mut inner = held(&self.inner);
            if let Some(pairing) = inner.pairing.take_if(|pairing| pairing.id == id) {
                if let Some(why) = why {
                    inner.error = Some(why.to_owned());
                }
                pairing
            } else {
                return;
            }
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
        // Last: it may be the task that calls this.
        drop(gone);
    }

    /// The pairing handshake succeeded: the device is kept, and the pairing's connection goes on as its own.
    fn paired(&self, id: &str, key: &[u8; 32], name: &str, computer: bool) -> bool {
        {
            let mut inner = held(&self.inner);
            let Some(mut pairing) = inner.pairing.take_if(|pairing| pairing.id == id) else { return false };
            let task = pairing.task.take().expect("a pairing's connection runs until it is paired");
            let at = now();
            inner.kept.phones.push(Phone { id: id.to_owned(), name: cut(name), key: b64(key), paired_at: at, seen_at: Some(at), computer });
            self.save(&inner.kept);
            inner.links.insert(id.to_owned(), Link { state: LinkState::Joined, here: true, _task: task });
        }
        self.changed();
        true
    }

    /// Whether a paired device `id` was paired as another desktop computer (`Role::Computer`).
    fn is_computer(&self, id: &str) -> bool {
        held(&self.inner).kept.phones.iter().find(|phone| phone.id == id).is_some_and(|phone| phone.computer)
    }

    /// Forgets a phone here, and with `tell`, has the relay told.
    fn forget(&self, id: &str, tell: bool) {
        let gone = {
            let mut inner = held(&self.inner);
            inner.kept.phones.retain(|phone| phone.id != id);
            if tell && !inner.kept.revoking.iter().any(|kept| kept == id) {
                inner.kept.revoking.push(id.to_owned());
            }
            self.save(&inner.kept);
            inner.links.remove(id)
        };
        self.changed();
        drop(gone);
    }

    /// Revokes a phone: forgotten on the computer first, so it is out even when the relay cannot be reached.
    async fn revoke(&self, id: &str) {
        self.forget(id, true);
        self.tell_revoked().await;
    }

    fn link_state(&self, id: &str, state: LinkState) {
        let changed = {
            let mut inner = held(&self.inner);
            match inner.links.get_mut(id) {
                Some(link) if link.state != state => {
                    link.state = state;
                    true
                }
                _ => false,
            }
        };
        if changed {
            self.changed();
        }
    }

    fn joined(&self, id: &str, here: bool) {
        {
            let mut inner = held(&self.inner);
            if let Some(link) = inner.links.get_mut(id) {
                link.state = LinkState::Joined;
                link.here = here;
            }
        }
        self.changed();
    }

    /// The phone joined the room or left it: when it leaves, it was last seen now.
    fn here(&self, id: &str, here: bool) {
        {
            let mut inner = held(&self.inner);
            let Some(link) = inner.links.get_mut(id) else { return };
            if link.here == here {
                return;
            }
            link.here = here;
            if let Some(phone) = inner.kept.phones.iter_mut().find(|phone| phone.id == id) {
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

    /// One room's connection, for as long as remote is on: joined again whenever it is lost. `secret` is a pairing's,
    /// until the phone's key is taken.
    ///
    /// Boxed: its session reaches the engine, whose requests reach back here.
    fn link(
        self: Arc<Self>,
        id: String,
        phone: Option<[u8; 32]>,
        secret: Option<Zeroizing<[u8; 32]>>,
    ) -> std::pin::Pin<Box<dyn std::future::Future<Output = ()> + Send>> {
        Box::pin(self.linked(id, phone, secret))
    }

    async fn linked(self: Arc<Self>, id: String, mut phone: Option<[u8; 32]>, mut secret: Option<Zeroizing<[u8; 32]>>) {
        let mut wait = Duration::from_secs(1);
        let mut failures = 0u32;
        loop {
            self.link_state(&id, LinkState::Connecting);
            let ended = self.room(&id, &mut phone, &mut secret, &mut failures, &mut wait).await;
            match ended {
                Ended::Again => tokio::time::sleep(Duration::from_millis(250)).await,
                Ended::Network => {
                    self.link_state(&id, LinkState::Waiting);
                    nap(jittered(wait)).await;
                    wait = (wait * 2).min(LONGEST_WAIT);
                }
                Ended::Until(until) => {
                    self.link_state(&id, LinkState::Waiting);
                    let left = (until - now()).clamp(1000, 24 * 60 * 60 * 1000);
                    nap(Duration::from_millis(left as u64)).await;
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
                    if phone.is_some() {
                        self.stopped(&id, why);
                    } else {
                        self.end_pairing(&id, Some(why));
                    }
                    return;
                }
            }
        }
    }

    async fn room(&self, id: &str, phone: &mut Option<[u8; 32]>, secret: &mut Option<Zeroizing<[u8; 32]>>, failures: &mut u32, wait: &mut Duration) -> Ended {
        let Ok(identity) = identity(&self.folder) else { return Ended::Stop("This computer's remote keys cannot be read.") };
        let Some(origin) = self.origin() else { return Ended::Stop("The relay was removed.") };
        let url = relay::room(&origin, id);
        let connector = if url.starts_with("wss://") { tokio_tungstenite::Connector::Rustls(relay::tls()) } else { tokio_tungstenite::Connector::Plain };
        let config = WebSocketConfig::default().max_message_size(Some(1 << 20)).max_frame_size(Some(1 << 20));
        let connected =
            tokio::time::timeout(Duration::from_secs(20), tokio_tungstenite::connect_async_tls_with_config(url.as_str(), Some(config), true, Some(connector)))
                .await;
        let Ok(Ok((socket, _))) = connected else { return Ended::Network };
        let (mut sink, mut stream) = socket.split();

        // The room's challenge, the signed hello, and the answer that the computer is in.
        let mut text = async || -> Result<Value, Ended> {
            loop {
                match tokio::time::timeout(Duration::from_secs(20), stream.next()).await {
                    Ok(Some(Ok(Message::Text(text)))) => return serde_json::from_str(text.as_str()).map_err(|_| Ended::Network),
                    Ok(Some(Ok(Message::Close(frame)))) => return Err(closed(frame)),
                    Ok(Some(Ok(Message::Ping(_) | Message::Pong(_)))) => continue,
                    _ => return Err(Ended::Network),
                }
            }
        };
        let challenge = match text().await {
            Ok(challenge) => challenge,
            Err(ended) => return ended,
        };
        let Some(nonce) = challenge["nonce"].as_str().filter(|_| challenge["type"] == "challenge") else { return Ended::Network };
        let signature = identity.device.sign(noise::hello_text(id, "desktop", nonce).as_bytes());
        let hello = json!({"type": "hello", "signature": b64(&signature.to_bytes())}).to_string();
        if sink.send(Message::Text(hello.into())).await.is_err() {
            return Ended::Network;
        }
        let joined = match text().await {
            Ok(joined) => joined,
            Err(ended) => return ended,
        };
        if joined["type"] != "joined" {
            return Ended::Network;
        }
        let watch = Watch::new();
        if phone.is_some() {
            self.joined(id, joined["peer"] == true);
        }

        let mut session: Option<Session> = None;
        let mut held_back = Held::default();
        let mut pace = Duration::ZERO;
        let mut ping = tokio::time::interval(PING_EVERY);
        ping.reset();
        let mut flush: Option<tokio::time::Interval> = None;
        let mut heard_at = Instant::now();
        loop {
            let from_session = async {
                match session.as_mut() {
                    Some(Session::Live { from, .. }) => from.recv().await,
                    _ => std::future::pending().await,
                }
            };
            let flush_tick = async {
                match flush.as_mut() {
                    Some(interval) if !held_back.is_empty() => interval.tick().await,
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
                    // A socket from before a sleep is often dead without saying so: a new one takes its place.
                    if watch.slept() {
                        *wait = Duration::from_secs(1);
                        return Ended::Again;
                    }
                    if heard_at.elapsed() > SILENT_AT_MOST || sink.send(Message::Text("ping".into())).await.is_err() {
                        return Ended::Network;
                    }
                }
                Next::Flush => {
                    let Some(Session::Live { channel, batch, .. }) = session.as_mut() else { continue };
                    for line in held_back.take(*batch) {
                        if send(&mut sink, channel, &line).await.is_err() {
                            return Ended::Network;
                        }
                    }
                }
                Next::Said(None) => session = None,
                Next::Said(Some(said)) => {
                    let Some(Session::Live { channel, .. }) = session.as_mut() else { continue };
                    if said.answer || pace.is_zero() {
                        if send(&mut sink, channel, &said.line).await.is_err() {
                            return Ended::Network;
                        }
                    } else {
                        if held_back.is_empty() {
                            // The first held after a quiet time waits one interval from now, not from the last tick.
                            if let Some(interval) = flush.as_mut() {
                                interval.reset();
                            }
                        }
                        held_back.hold(said.line, said.subject);
                    }
                }
                Next::Frame(frame) => {
                    heard_at = Instant::now();
                    let frame = match frame {
                        Some(Ok(frame)) => frame,
                        _ => return Ended::Network,
                    };
                    match frame {
                        Message::Text(text) => {
                            let said: Value = serde_json::from_str(text.as_str()).unwrap_or_default();
                            match said["type"].as_str() {
                                Some("peer") => {
                                    let here = said["here"] == true;
                                    if phone.is_some() {
                                        self.here(id, here);
                                    }
                                    if !here {
                                        // The phone begins a new session when it is back: all earlier keys are dropped.
                                        session = None;
                                        held_back = Held::default();
                                    }
                                }
                                Some("pace") => {
                                    pace = Duration::from_millis(said["everyMs"].as_u64().unwrap_or(0).min(60_000));
                                    if pace.is_zero() {
                                        flush = None;
                                        if let Some(Session::Live { channel, batch, .. }) = session.as_mut() {
                                            for line in held_back.take(*batch) {
                                                if send(&mut sink, channel, &line).await.is_err() {
                                                    return Ended::Network;
                                                }
                                            }
                                        }
                                    } else {
                                        let mut interval = tokio::time::interval(pace);
                                        // A tick that passed while nothing was held is not made up for: what is
                                        // held next waits a whole interval, and so does all that follows it.
                                        interval.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
                                        interval.reset();
                                        flush = Some(interval);
                                    }
                                }
                                _ => {}
                            }
                        }
                        Message::Binary(bytes) => {
                            let Some((&kind, rest)) = bytes.split_first() else { return broken(&mut sink).await };
                            match kind {
                                HELLO_PAIRING | HELLO_SESSION => {
                                    let psk = if kind == HELLO_PAIRING { secret.as_deref() } else { None };
                                    if kind == HELLO_PAIRING && psk.is_none() {
                                        continue;
                                    }
                                    let Some(answering) = noise::answer(kind, rest, id, &identity.session, psk) else {
                                        if kind == HELLO_PAIRING {
                                            *failures += 1;
                                            if *failures >= MOST_FAILURES {
                                                return Ended::Failed;
                                            }
                                        }
                                        continue;
                                    };
                                    // A later session is only for the very device this pairing took.
                                    if kind == HELLO_SESSION && *phone != Some(answering.phone) {
                                        continue;
                                    }
                                    let said: Value = serde_json::from_slice(&answering.payload).unwrap_or_default();
                                    let name = said["name"].as_str().unwrap_or("Phone").to_owned();
                                    let batch = said["batch"] == true;
                                    // A peer's role is decided when it pairs: a paired phone cannot later ask for computer control.
                                    let computer = if kind == HELLO_PAIRING { said["kind"] == "computer" } else { self.is_computer(id) };
                                    let key = answering.phone;
                                    let mut reply_obj = json!({
                                        "v": 1,
                                        "name": computer_name(),
                                        "version": env!("CARGO_PKG_VERSION"),
                                        "role": if computer { "computer" } else { "phone" },
                                    });
                                    if let Some(dns) = held(&self.inner).tailnet_dns.clone() {
                                        reply_obj["dns"] = json!(dns);
                                    }
                                    let reply = reply_obj.to_string();
                                    let Some((frame, channel)) = answering.reply(reply.as_bytes()) else { continue };
                                    // A message 1 begins the session again, whatever went before.
                                    session = Some(Session::Opening { channel, pairing: kind == HELLO_PAIRING, phone: key, name, batch, computer });
                                    held_back = Held::default();
                                    if sink.send(Message::Binary(frame.into())).await.is_err() {
                                        return Ended::Network;
                                    }
                                }
                                HELLO_PHRASE => {
                                    let Some(psk) = secret.as_deref() else { continue };
                                    let Some(answering) = noise::answer_phrase(rest, id, &identity.session, psk) else {
                                        *failures += 1;
                                        if *failures >= MOST_FAILURES {
                                            return Ended::Failed;
                                        }
                                        continue;
                                    };
                                    let said: Value = serde_json::from_slice(&answering.payload).unwrap_or_default();
                                    let name = said["name"].as_str().unwrap_or("Device").to_owned();
                                    let batch = said["batch"] == true;
                                    let computer = said["kind"] == "computer";
                                    let mut reply_obj = json!({
                                        "v": 1,
                                        "name": computer_name(),
                                        "version": env!("CARGO_PKG_VERSION"),
                                        "role": if computer { "computer" } else { "phone" },
                                    });
                                    if let Some(dns) = held(&self.inner).tailnet_dns.clone() {
                                        reply_obj["dns"] = json!(dns);
                                    }
                                    let reply = reply_obj.to_string();
                                    let Some((frame, finishing)) = answering.reply(reply.as_bytes()) else { continue };
                                    session = Some(Session::FinishingPhrase { finishing, name, batch, computer });
                                    held_back = Held::default();
                                    if sink.send(Message::Binary(frame.into())).await.is_err() {
                                        return Ended::Network;
                                    }
                                }
                                PHRASE_FINISH => {
                                    let Some(Session::FinishingPhrase { finishing, name, batch, computer }) = session.take() else {
                                        return broken(&mut sink).await;
                                    };
                                    let Some((key, _payload, channel)) = finishing.finish(&bytes) else {
                                        *failures += 1;
                                        if *failures >= MOST_FAILURES {
                                            return Ended::Failed;
                                        }
                                        return broken(&mut sink).await;
                                    };
                                    session = Some(Session::Opening { channel, pairing: true, phone: key, name, batch, computer });
                                }
                                CHUNK => {
                                    let opened = match session.as_mut() {
                                        Some(Session::Opening { channel, .. } | Session::Live { channel, .. }) => channel.open(&bytes),
                                        Some(Session::FinishingPhrase { .. }) => return broken(&mut sink).await,
                                        // Sent before the phone heard that this end joined again: of the session before.
                                        None => continue,
                                    };
                                    let message = match opened {
                                        Ok(message) => message,
                                        Err(noise::Broken) => {
                                            if matches!(session, Some(Session::Opening { pairing: true, .. })) {
                                                *failures += 1;
                                                if *failures >= MOST_FAILURES {
                                                    return Ended::Failed;
                                                }
                                            }
                                            return broken(&mut sink).await;
                                        }
                                    };
                                    // The first chunk that opens is the peer's proof: only now does its session begin.
                                    if let Some(Session::Opening { pairing, phone: key, name, computer, .. }) = session.as_ref() {
                                        let is_computer = *computer;
                                        if *pairing {
                                            if !self.paired(id, key, name, is_computer) {
                                                return Ended::Stop("The pairing ended.");
                                            }
                                            *phone = Some(*key);
                                            *secret = None;
                                        } else {
                                            self.here(id, true);
                                        }
                                        let Some(engine) = self.engine() else { return Ended::Stop("Umbratic is closing.") };
                                        let Some(Session::Opening { channel, batch, .. }) = session.take() else { unreachable!() };
                                        let (to, requests) = mpsc::channel(256);
                                        let (said, from) = mpsc::channel(256);
                                        let role = if is_computer { Role::Computer } else { Role::Phone };
                                        let task = Task::spawn(crate::server::converse(engine, role, PhoneIn(requests), PhoneOut(said)));
                                        session = Some(Session::Live { channel, batch, to, from, _task: task });
                                    }
                                    if let (Some(message), Some(Session::Live { to, .. })) = (message, session.as_ref()) {
                                        // Never waited for: the session may itself be waiting for what it says to be sent.
                                        // A phone with more under way than fits has its session ended.
                                        if to.try_send(message).is_err() {
                                            return broken(&mut sink).await;
                                        }
                                    }
                                }
                                _ => return broken(&mut sink).await,
                            }
                        }
                        Message::Close(frame) => return closed(frame),
                        _ => {}
                    }
                }
            }
        }
    }
}

/// Sends one message to the phone, in chunks, batching `feed` calls before flushing so multi-chunk payloads (like
/// screenshots) pipeline instead of paying a TLS/socket flush per 48 KiB chunk.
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

/// A frame that breaks the rules ends the session: the socket is closed with 1008, and the room joined again.
async fn broken<S>(sink: &mut S) -> Ended
where
    S: futures_util::Sink<Message> + Unpin,
{
    let _ = sink.send(Message::Close(Some(CloseFrame { code: CloseCode::Policy, reason: "".into() }))).await;
    Ended::Again
}

/// What the room's close code means for the computer.
fn closed(frame: Option<CloseFrame>) -> Ended {
    let Some(frame) = frame else { return Ended::Network };
    match u16::from(frame.code) {
        4401 => Ended::Stop("The relay did not accept this computer."),
        4403 => Ended::Revoked,
        4409 => Ended::Stop("This computer joined the room from elsewhere."),
        4413 | 4408 => Ended::Again,
        4429 => match serde_json::from_str::<Value>(frame.reason.as_str()).ok().and_then(|reason| reason["until"].as_i64()) {
            Some(until) => Ended::Until(until),
            None => Ended::Network,
        },
        _ => Ended::Network,
    }
}

enum Ended {
    /// The session broke: join again at once.
    Again,
    /// The network failed: join again after a wait that grows.
    Network,
    /// Over a limit: join again then.
    Until(i64),
    Revoked,
    /// Three pairing handshakes failed.
    Failed,
    Stop(&'static str),
}

enum Next {
    Frame(Option<Result<Message, tokio_tungstenite::tungstenite::Error>>),
    Said(Option<Said>),
    Ping,
    Flush,
}

enum Session {
    /// Phrase handshake (`Noise_XXpsk0`) waiting for message 3 (`PHRASE_FINISH`).
    FinishingPhrase { finishing: noise::FinishingPhrase, name: String, batch: bool, computer: bool },
    /// The handshake is done, and the peer's first chunk is still to open.
    Opening { channel: Channel, pairing: bool, phone: [u8; 32], name: String, batch: bool, computer: bool },
    /// `batch`: the peer reads what was held back as one message.
    Live { channel: Channel, batch: bool, to: mpsc::Sender<Vec<u8>>, from: mpsc::Receiver<Said>, _task: Task },
}

/// What a phone's session says.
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

/// Events held back between two sends at the computer's pace: of each subject only the newest is kept.
#[derive(Default)]
struct Held(Vec<(Option<String>, String)>);

impl Held {
    fn hold(&mut self, line: String, subject: Option<String>) {
        if let Some(subject) = &subject {
            self.0.retain(|(held, _)| held.as_ref() != Some(subject));
        }
        self.0.push((subject, line));
    }

    fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    /// What is held, to send: as one batch to a phone that reads one, else each as it is.
    fn take(&mut self, batch: bool) -> Vec<String> {
        let lines: Vec<String> = std::mem::take(&mut self.0).into_iter().map(|(_, line)| line).collect();
        if batch && lines.len() > 1 {
            // Each line is an event's JSON: the batch is made of them as they are.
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
        // To a phone that reads a batch, what was held is one message, of the events as they were.
        held.hold(r#"{"event":"message","data":{"id":1}}"#.into(), None);
        held.hold(r#"{"event":"stream","data":"a"}"#.into(), Some("stream".into()));
        let batch = held.take(true);
        assert_eq!(batch, [r#"{"batch":[{"event":"message","data":{"id":1}},{"event":"stream","data":"a"}]}"#]);
        assert_eq!(serde_json::from_str::<Value>(&batch[0]).unwrap()["batch"][1]["data"], "a");
        // One event alone goes as itself.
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
        // No file is left behind under another name.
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
        // The finder pattern in the top left corner.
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
