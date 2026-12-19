//! Pairing two of the person's own computers over Tailscale with no link (`docs/remote.md`, Over Tailscale): which
//! computers are theirs is which ones are signed in to their Tailscale account. A computer whose remote control uses
//! Tailscale answers on a fixed port of its Tailscale address, and only to a computer of that same account with no
//! tags; another computer of theirs finds it in `tailscale status` and asks it for a pairing's link.

use std::future::Future;
use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::path::PathBuf;
use std::pin::Pin;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use axum::extract::{ConnectInfo, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::Router;
use serde_json::{json, Value};
use tokio::net::TcpListener;

use super::direct::{in_private_lan, in_tailnet, listen as listen_on, tailscale_programs, tailscale_said};
use super::{b64, cut, held, phrase, relay};
use crate::model::{DiscoveredComputer, TailnetComputer};

/// The port a computer answers pairing on, on its Tailscale address.
pub const TAILNET_PAIR_PORT: u16 = 47311;
/// How long Tailscale's program, a computer's hello, and a pairing asked of it may take.
const CLI_WITHIN: Duration = Duration::from_secs(3);
const HELLO_WITHIN: Duration = Duration::from_secs(4);
const PAIR_WITHIN: Duration = Duration::from_secs(10);
/// How long this computer's own Tailscale user is taken as known.
const OWN_USER_LASTS: Duration = Duration::from_secs(30);
const MAX_BODY: usize = 4096;

const NOT_ANSWERED: &str = "That computer did not answer. Turn on Remote control with Tailscale there.";

/// The pairing port, which a debug build takes from `UMBRATIC_TAILNET_PAIR_PORT`, for tests.
pub fn pair_port() -> u16 {
    if cfg!(debug_assertions) {
        if let Some(port) = std::env::var("UMBRATIC_TAILNET_PAIR_PORT").ok().and_then(|port| port.parse().ok()) {
            return port;
        }
    }
    TAILNET_PAIR_PORT
}

/// A debug build's stand-in address from the environment, for tests.
fn stand_in(name: &str) -> Option<Ipv4Addr> {
    if cfg!(debug_assertions) {
        std::env::var(name).ok().and_then(|told| told.parse().ok())
    } else {
        None
    }
}

/// Listens for pairing on this computer's Tailscale address, and on no other: `127.0.0.1` only in a debug build, where
/// it stands in for that address in tests.
pub async fn listen(tailnet: Ipv4Addr) -> std::io::Result<TcpListener> {
    let mut tries = 0;
    loop {
        // A listener that was just ended, as when remote is turned off and on, takes a moment to let the port go.
        let bound = if cfg!(debug_assertions) && tailnet.is_loopback() { TcpListener::bind(("127.0.0.1", pair_port())).await } else { listen_on(tailnet, pair_port()).await };
        match bound {
            Err(error) if error.kind() == std::io::ErrorKind::InvalidInput => return Err(error),
            Ok(listener) => return Ok(listener),
            Err(error) if tries >= 10 => return Err(error),
            Err(_) => {
                tries += 1;
                tokio::time::sleep(Duration::from_millis(100)).await;
            }
        }
    }
}

/// Another computer on the tailnet, as `tailscale status` lists it.
#[derive(Clone, Debug, PartialEq)]
pub struct Peer {
    pub address: Ipv4Addr,
    pub host: String,
}

/// Whether a value says there are no tags: absent, null or empty.
fn untagged(tags: &Value) -> bool {
    tags.is_null() || tags.as_array().is_some_and(Vec::is_empty)
}

/// A user id that can be compared: present and not null.
fn user(id: &Value) -> Option<Value> {
    (!id.is_null()).then(|| id.clone())
}

/// The computers of `tailscale status --json` that are online, have no tags, and are signed in as this one.
pub fn peers_of(status: &Value) -> Vec<Peer> {
    let Some(own) = user(&status["Self"]["UserID"]) else { return Vec::new() };
    let Some(peers) = status["Peer"].as_object() else { return Vec::new() };
    peers
        .values()
        .filter(|peer| peer["Online"] == true && untagged(&peer["Tags"]) && peer["UserID"] == own)
        .filter_map(|peer| {
            let address = peer["TailscaleIPs"].as_array()?.iter().filter_map(|ip| ip.as_str()?.parse::<Ipv4Addr>().ok()).find(|ip| in_tailnet(*ip))?;
            Some(Peer { address, host: cut(peer["HostName"].as_str().unwrap_or_default()) })
        })
        .collect()
}

/// Whether `tailscale whois --json` names a computer with no tags, signed in as `own`.
pub fn whois_is(whois: &Value, own: &Value) -> bool {
    whois["Node"].is_object() && untagged(&whois["Node"]["Tags"]) && user(&whois["UserProfile"]["ID"]).is_some_and(|id| id == *own)
}

/// Tailscale's own program, as the engine asks it about the tailnet.
#[derive(Default)]
pub struct Tailscale {
    /// Where the program is: looked for at each question when none is given.
    programs: Option<Vec<PathBuf>>,
    own: Mutex<Option<(Instant, Value)>>,
}

impl Tailscale {
    /// What the program says to `arguments`, as JSON: the first of its places that answers.
    async fn ask(&self, arguments: &[&str]) -> Option<Value> {
        let programs = self.programs.clone().unwrap_or_else(tailscale_programs);
        for program in &programs {
            if let Some(said) = tailscale_said(program, arguments, CLI_WITHIN).await {
                if let Ok(value) = serde_json::from_str(&said) {
                    return Some(value);
                }
            }
        }
        None
    }

    pub async fn status(&self) -> Option<Value> {
        self.ask(&["status", "--json"]).await
    }

    /// The Tailscale user this computer is signed in as, kept a little while.
    async fn own_user(&self) -> Option<Value> {
        if let Some((at, own)) = held(&self.own).clone() {
            if at.elapsed() < OWN_USER_LASTS {
                return Some(own);
            }
        }
        let own = user(&self.status().await?["Self"]["UserID"])?;
        *held(&self.own) = Some((Instant::now(), own.clone()));
        Some(own)
    }

    /// Whether the computer at `peer` is one of the person's own: on the tailnet, with no tags, signed in as this one.
    pub async fn same_person(&self, peer: Ipv4Addr) -> bool {
        if !in_tailnet(peer) {
            return false;
        }
        let Some(own) = self.own_user().await else { return false };
        let Some(whois) = self.ask(&["whois", "--json", &peer.to_string()]).await else { return false };
        whois_is(&whois, &own)
    }

    /// The other computers of the person's that are online now.
    pub async fn peers(&self) -> Vec<Peer> {
        self.status().await.map(|status| peers_of(&status)).unwrap_or_default()
    }
}

/// Makes a pairing for the computer that asks, by its name, and answers its link.
pub type MakePairing = Arc<dyn Fn(String) -> Pin<Box<dyn Future<Output = Result<String, String>> + Send>> + Send + Sync>;

/// Exchanges an active pairing's 6-character code or 16-word phrase proof for its link (or sealed link).
/// Arguments: `(peer_ip, code, proof, asking_name)`. Returns `Ok(json!({"link": ...}))` or `Ok(json!({"sealed": ...}))`.
pub type ExchangePairing = Arc<dyn Fn(Ipv4Addr, Option<String>, Option<String>, String) -> Result<Value, String> + Send + Sync>;

/// The answering side: what is served on the pairing port.
pub struct Answering {
    tailscale: Tailscale,
    /// This computer's name, as a phone is shown it.
    name: String,
    make: MakePairing,
    exchange: Option<ExchangePairing>,
    /// In a debug build, a request from this computer itself is taken as from this address, for tests.
    peer_as: Option<Ipv4Addr>,
}

impl Answering {
    pub fn new(name: String, make: MakePairing, exchange: Option<ExchangePairing>) -> Answering {
        Answering { tailscale: Tailscale::default(), name, make, exchange, peer_as: stand_in("UMBRATIC_TAILNET_PEER") }
    }

    fn peer_v4(&self, peer: IpAddr) -> Option<Ipv4Addr> {
        let peer = match peer {
            IpAddr::V4(ip) => ip,
            IpAddr::V6(ip) => ip.to_ipv4_mapped()?,
        };
        Some(match self.peer_as {
            Some(stand_in) if peer.is_loopback() => stand_in,
            _ => peer,
        })
    }

    /// Whether the computer that connected from `peer` is one of the person's own.
    async fn knows(&self, peer: IpAddr) -> bool {
        let Some(peer) = self.peer_v4(peer) else { return false };
        self.tailscale.same_person(peer).await
    }
}

fn reply(status: StatusCode, body: Value) -> Response {
    (status, [("content-type", "application/json; charset=utf-8"), ("cache-control", "no-store")], body.to_string()).into_response()
}

/// What anyone else is answered, as though nothing were there.
fn not_found() -> Response {
    reply(StatusCode::NOT_FOUND, json!({"error": {"code": "not_found", "message": "Not found."}}))
}

/// Serves on `listener` until it is dropped.
pub async fn serve(answering: Arc<Answering>, listener: TcpListener) {
    let router = Router::new()
        .route("/api/tailnet/hello", get(hello).fallback(|| async { not_found() }))
        .route("/api/tailnet/pair", post(pair).fallback(|| async { not_found() }))
        .route("/api/pair/exchange", post(exchange).fallback(|| async { not_found() }))
        .fallback(|| async { not_found() })
        .with_state(answering);
    let _ = axum::serve(listener, router.into_make_service_with_connect_info::<SocketAddr>()).await;
}

async fn exchange(State(answering): State<Arc<Answering>>, ConnectInfo(peer): ConnectInfo<SocketAddr>, body: axum::body::Bytes) -> Response {
    if body.len() > MAX_BODY {
        return not_found();
    }
    let Some(peer_ip) = answering.peer_v4(peer.ip()) else { return not_found() };
    let allowed_net = in_tailnet(peer_ip) || in_private_lan(peer_ip) || (cfg!(debug_assertions) && peer_ip.is_loopback());
    if !allowed_net {
        return not_found();
    }
    let Some(handler) = &answering.exchange else { return not_found() };
    let asked: Value = serde_json::from_slice(&body).unwrap_or_default();
    let name = cut(asked["name"].as_str().unwrap_or_default());
    let code = asked["code"].as_str().map(str::to_owned);
    let proof = asked["proof"].as_str().map(str::to_owned);
    if code.is_none() && proof.is_none() {
        return reply(StatusCode::BAD_REQUEST, json!({"error": {"code": "invalid", "message": "Enter the pairing code or phrase."}}));
    }
    match handler(peer_ip, code, proof, name) {
        Ok(payload) => reply(StatusCode::OK, payload),
        Err(message) => reply(StatusCode::FORBIDDEN, json!({"error": {"code": "refused", "message": message}})),
    }
}

async fn hello(State(answering): State<Arc<Answering>>, ConnectInfo(peer): ConnectInfo<SocketAddr>) -> Response {
    if !answering.knows(peer.ip()).await {
        return not_found();
    }
    reply(StatusCode::OK, json!({"name": answering.name, "version": env!("CARGO_PKG_VERSION")}))
}

async fn pair(State(answering): State<Arc<Answering>>, ConnectInfo(peer): ConnectInfo<SocketAddr>, body: axum::body::Bytes) -> Response {
    if body.len() > MAX_BODY || !answering.knows(peer.ip()).await {
        return not_found();
    }
    let asked: Value = serde_json::from_slice(&body).unwrap_or_default();
    let name = cut(asked["name"].as_str().unwrap_or_default());
    if name.is_empty() {
        return reply(StatusCode::BAD_REQUEST, json!({"error": {"code": "invalid", "message": "The computer has no name."}}));
    }
    match (answering.make)(name).await {
        Ok(link) => reply(StatusCode::OK, json!({"link": link})),
        Err(message) => reply(StatusCode::CONFLICT, json!({"error": {"code": "refused", "message": message}})),
    }
}

/// Where the asking side reaches a computer's pairing port: its own address, or, in a debug build, the stand-in
/// `UMBRATIC_TAILNET_DIAL`, for tests.
pub fn dial(address: Ipv4Addr) -> SocketAddr {
    SocketAddr::from((stand_in("UMBRATIC_TAILNET_DIAL").unwrap_or(address), pair_port()))
}

/// The person's other computers on the tailnet whose Umbratic answers pairing, by name.
pub async fn computers(tailscale: &Tailscale, dial: &(dyn Fn(Ipv4Addr) -> SocketAddr + Sync)) -> Vec<TailnetComputer> {
    let asked = tailscale.peers().await.into_iter().map(|peer| async move {
        let url = format!("http://{}/api/tailnet/hello", dial(peer.address));
        let (status, said) = tokio::time::timeout(HELLO_WITHIN, relay::fetch("GET", &url, &[], None)).await.ok()?.ok()?;
        let said: Value = serde_json::from_str(&said).ok().filter(|_| status == 200)?;
        let name = cut(said["name"].as_str()?);
        (!name.is_empty()).then(|| TailnetComputer { address: peer.address.to_string(), name, host: peer.host })
    });
    let mut found: Vec<TailnetComputer> = futures_util::future::join_all(asked).await.into_iter().flatten().collect();
    found.sort_by(|a, b| a.name.to_lowercase().cmp(&b.name.to_lowercase()).then_with(|| a.address.cmp(&b.address)));
    found
}

/// The person's other computers on the tailnet, both those answering Umbratic's pairing port (`ready: true`) and those
/// online on Tailscale whose Remote control is not answering yet (`ready: false`).
pub async fn discover_tailnet(tailscale: &Tailscale, dial: &(dyn Fn(Ipv4Addr) -> SocketAddr + Sync)) -> Vec<DiscoveredComputer> {
    let asked = tailscale.peers().await.into_iter().map(|peer| async move {
        let target = dial(peer.address);
        let url = format!("http://{target}/api/tailnet/hello");
        let answered = match tokio::time::timeout(HELLO_WITHIN, relay::fetch("GET", &url, &[], None)).await {
            Ok(Ok((200, said))) => serde_json::from_str::<Value>(&said).ok().and_then(|v| {
                let name = cut(v["name"].as_str()?);
                (!name.is_empty()).then_some(name)
            }),
            _ => None,
        };
        let (name, ready) = match answered {
            Some(name) => (name, true),
            None => (if peer.host.is_empty() { peer.address.to_string() } else { peer.host.clone() }, false),
        };
        DiscoveredComputer {
            address: peer.address.to_string(),
            name,
            host: peer.host,
            via: "tailscale".to_owned(),
            ready,
            port: target.port(),
        }
    });
    let mut found: Vec<DiscoveredComputer> = futures_util::future::join_all(asked).await;
    found.sort_by(|a, b| b.ready.cmp(&a.ready).then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase())).then_with(|| a.address.cmp(&b.address)));
    found
}

/// Resolves an IPv4 address or hostname (including `host:port`) to a private LAN or Tailscale SocketAddr.
async fn resolve_direct(address: &str, default_port: u16) -> Result<SocketAddr, String> {
    let trimmed = address.trim().trim_start_matches("http://").trim_start_matches("https://").trim_end_matches('/');
    if trimmed.is_empty() {
        return Err("Enter an IP address or computer name.".to_owned());
    }
    let (host, port) = match trimmed.rsplit_once(':') {
        Some((h, p)) if !h.is_empty() && p.parse::<u16>().is_ok() => (h, p.parse::<u16>().unwrap()),
        _ => (trimmed, default_port),
    };
    if let Ok(ip) = host.parse::<Ipv4Addr>() {
        if !in_tailnet(ip) && !in_private_lan(ip) && !(cfg!(debug_assertions) && ip.is_loopback()) {
            return Err("Enter a Tailscale (100.x.x.x) or local network (192.168.x.x / 10.x.x.x) address.".to_owned());
        }
        return Ok(SocketAddr::from((ip, port)));
    }
    let resolved = tokio::time::timeout(Duration::from_secs(3), tokio::net::lookup_host((host, port)))
        .await
        .map_err(|_| "Could not look up that computer name.".to_owned())?
        .map_err(|_| "Could not find a computer at that name.".to_owned())?;
    for addr in resolved {
        if let IpAddr::V4(ip) = addr.ip() {
            if in_tailnet(ip) || in_private_lan(ip) || (cfg!(debug_assertions) && ip.is_loopback()) {
                return Ok(SocketAddr::from((ip, port)));
            }
        }
    }
    Err("That address does not point to a Tailscale or local network computer.".to_owned())
}

/// Pairs with a computer at `address` (Tailscale IP, LAN IP, or hostname) using the 6-character code shown in its
/// Settings › Remote › Pair a device dialog.
pub async fn pair_by_code(address: &str, code: &str, port: Option<u16>, name: &str) -> Result<String, String> {
    let clean = phrase::normalize_code(code);
    if clean.len() != 6 {
        return Err("Enter the 6-character pairing code shown on the other computer.".to_owned());
    }
    let target = resolve_direct(address, port.unwrap_or_else(pair_port)).await?;
    let url = format!("http://{target}/api/pair/exchange");
    let body = json!({"code": clean, "name": cut(name)}).to_string();
    let (status, said) = match tokio::time::timeout(PAIR_WITHIN, relay::fetch("POST", &url, &[], Some(("application/json", &body)))).await {
        Ok(Ok(answered)) => answered,
        _ => return Err("That computer did not answer. Make sure Pair a device is open there.".to_owned()),
    };
    let said: Value = serde_json::from_str(&said).unwrap_or_default();
    if status == 200 {
        return said["link"].as_str().filter(|link| link.starts_with("umbratic://pair?")).map(str::to_owned).ok_or_else(|| "That computer's answer could not be read.".to_owned());
    }
    Err(said["error"]["message"].as_str().map(str::trim).filter(|m| !m.is_empty()).unwrap_or("That pairing code was not accepted.").to_owned())
}

/// Pairs with a computer using its 16-word Brave-Sync-style pairing phrase (no IP or link needed).
pub async fn pair_by_phrase(phrase_text: &str, name: &str) -> Result<String, String> {
    let decoded = phrase::decode_phrase(phrase_text)?;
    let target = SocketAddr::from((stand_in("UMBRATIC_TAILNET_DIAL").unwrap_or(decoded.address), decoded.port));
    let url = format!("http://{target}/api/pair/exchange");
    let proof_b64 = b64(&phrase::proof(&decoded.secret));
    let body = json!({"proof": proof_b64, "name": cut(name)}).to_string();
    let (status, said) = match tokio::time::timeout(PAIR_WITHIN, relay::fetch("POST", &url, &[], Some(("application/json", &body)))).await {
        Ok(Ok(answered)) => answered,
        _ => return Err(format!("Could not reach {} — make sure Pair a device is open there and both computers are on the same network or Tailscale.", decoded.address)),
    };
    let said: Value = serde_json::from_str(&said).unwrap_or_default();
    if status == 200 {
        let sealed = said["sealed"].as_str().ok_or("That computer's answer could not be read.")?;
        let link = phrase::open_link(&decoded.secret, sealed).ok_or("That pairing phrase could not open the computer's answer.")?;
        if link.starts_with("umbratic://pair?") {
            return Ok(link);
        }
        return Err("That computer's answer could not be read.".to_owned());
    }
    Err(said["error"]["message"].as_str().map(str::trim).filter(|m| !m.is_empty()).unwrap_or("That pairing phrase was not accepted.").to_owned())
}
/// Asks the computer at `address` for a pairing, as `name`: its link.
pub async fn pair_with(tailscale: &Tailscale, dial: &(dyn Fn(Ipv4Addr) -> SocketAddr + Sync), address: &str, name: &str) -> Result<String, String> {
    let address: Ipv4Addr = address.trim().parse().ok().filter(|ip| in_tailnet(*ip)).ok_or("That is not an address on a Tailscale network.")?;
    if !tailscale.peers().await.iter().any(|peer| peer.address == address) {
        return Err("That computer is not online on your Tailscale network now.".to_owned());
    }
    let url = format!("http://{}/api/tailnet/pair", dial(address));
    let body = json!({"name": name}).to_string();
    let (status, said) = match tokio::time::timeout(PAIR_WITHIN, relay::fetch("POST", &url, &[], Some(("application/json", &body)))).await {
        Ok(Ok(answered)) => answered,
        _ => return Err(NOT_ANSWERED.to_owned()),
    };
    let said: Value = serde_json::from_str(&said).unwrap_or_default();
    if status == 200 {
        return said["link"].as_str().filter(|link| link.starts_with("umbratic://pair?")).map(str::to_owned).ok_or_else(|| "That computer's answer could not be read.".to_owned());
    }
    match said["error"]["message"].as_str().map(str::trim).filter(|message| !message.is_empty()) {
        Some(message) if status != 404 => Err(message.chars().take(200).collect()),
        _ => Err(NOT_ANSWERED.to_owned()),
    }
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;
    use std::sync::atomic::{AtomicUsize, Ordering};

    /// A stand-in for Tailscale's program: `status --json` and `whois --json <ip>` answered from files in `folder`.
    fn fake_tailscale(folder: &std::path::Path, status: &Value, whois: &[(&str, Value)]) -> Tailscale {
        std::fs::write(folder.join("status.json"), status.to_string()).unwrap();
        for (ip, said) in whois {
            std::fs::write(folder.join(format!("whois-{ip}.json")), said.to_string()).unwrap();
        }
        let program = folder.join("tailscale");
        let script = format!(
            "#!/bin/sh\n[ \"$TAILSCALE_BE_CLI\" = 1 ] || exit 2\ncase \"$1 $2\" in\n  'status --json') cat '{0}/status.json' ;;\n  'whois --json') cat \"{0}/whois-$3.json\" 2>/dev/null || {{ echo 'no such peer' >&2; exit 1; }} ;;\n  *) exit 1 ;;\nesac\n",
            folder.display()
        );
        std::fs::write(&program, script).unwrap();
        std::fs::set_permissions(&program, std::fs::Permissions::from_mode(0o755)).unwrap();
        Tailscale { programs: Some(vec![program]), ..Tailscale::default() }
    }

    fn node(user: i64, tags: Value, online: bool, ips: &[&str], host: &str) -> Value {
        json!({"HostName": host, "UserID": user, "Tags": tags, "Online": online, "TailscaleIPs": ips})
    }

    fn status() -> Value {
        json!({
            "BackendState": "Running",
            "Self": node(1, Value::Null, true, &["100.64.0.1"], "desk"),
            "Peer": {
                "nodekey:mini": node(1, Value::Null, true, &["fd7a:115c::1", "100.64.0.2"], "mini"),
                "nodekey:studio": node(1, json!([]), true, &["100.64.0.3"], "studio"),
                "nodekey:asleep": node(1, Value::Null, false, &["100.64.0.4"], "asleep"),
                "nodekey:friend": node(2, Value::Null, true, &["100.64.0.5"], "friend"),
                "nodekey:server": node(1, json!(["tag:server"]), true, &["100.64.0.6"], "server"),
                "nodekey:odd": node(1, Value::Null, true, &["10.0.0.7"], "odd"),
            }
        })
    }

    fn whois(user: i64, tags: Value) -> Value {
        json!({"Node": {"Name": "x.tailnet.ts.net.", "Tags": tags}, "UserProfile": {"ID": user, "LoginName": "ada@example.com"}})
    }

    #[test]
    fn only_the_persons_own_untagged_computers_online_are_peers() {
        let mut found = peers_of(&status());
        found.sort_by_key(|peer| peer.address);
        assert_eq!(found, [Peer { address: "100.64.0.2".parse().unwrap(), host: "mini".into() }, Peer { address: "100.64.0.3".parse().unwrap(), host: "studio".into() }]);
        assert!(peers_of(&json!({"Self": {"UserID": null}, "Peer": status()["Peer"]})).is_empty());
        assert!(peers_of(&json!({})).is_empty());

        assert!(whois_is(&whois(1, Value::Null), &json!(1)));
        assert!(whois_is(&whois(1, json!([])), &json!(1)));
        assert!(!whois_is(&whois(2, Value::Null), &json!(1)));
        assert!(!whois_is(&whois(1, json!(["tag:server"])), &json!(1)));
        assert!(!whois_is(&json!({"UserProfile": {"ID": 1}}), &json!(1)));
        assert!(!whois_is(&json!({"Node": {}, "UserProfile": {}}), &Value::Null));
    }

    #[tokio::test]
    async fn whois_decides_who_is_the_persons_own() {
        let folder = tempfile::tempdir().unwrap();
        let tailscale = fake_tailscale(folder.path(), &status(), &[("100.64.0.2", whois(1, Value::Null)), ("100.64.0.5", whois(2, Value::Null)), ("100.64.0.6", whois(1, json!(["tag:server"])))]);
        assert!(tailscale.same_person("100.64.0.2".parse().unwrap()).await);
        assert!(!tailscale.same_person("100.64.0.5".parse().unwrap()).await, "another account");
        assert!(!tailscale.same_person("100.64.0.6".parse().unwrap()).await, "tagged");
        assert!(!tailscale.same_person("100.64.0.9".parse().unwrap()).await, "unknown to Tailscale");
        std::fs::write(folder.path().join("whois-10.0.0.2.json"), whois(1, Value::Null).to_string()).unwrap();
        assert!(!tailscale.same_person("10.0.0.2".parse().unwrap()).await, "not a Tailscale address");
        // No Tailscale at all: no one.
        let none = Tailscale { programs: Some(vec![folder.path().join("missing")]), ..Tailscale::default() };
        assert!(!none.same_person("100.64.0.2".parse().unwrap()).await);
        assert!(none.peers().await.is_empty());
    }

    async fn get(address: SocketAddr, method: &str, path: &str, body: &str) -> (u16, Value) {
        let url = format!("http://{address}{path}");
        let (status, said) = relay::fetch(method, &url, &[], (method == "POST").then_some(("application/json", body))).await.unwrap();
        (status, serde_json::from_str(&said).unwrap_or_default())
    }

    async fn answering_on(tailscale: Tailscale, peer_as: Option<Ipv4Addr>, made: Arc<Mutex<Vec<String>>>) -> SocketAddr {
        let make: MakePairing = Arc::new(move |name| {
            let made = made.clone();
            Box::pin(async move {
                held(&made).push(name);
                Ok("umbratic://pair?v=1&r=http%3A%2F%2F100.64.0.1%3A50000&p=id&k=key&s=secret".to_owned())
            })
        });
        let answering = Arc::new(Answering { tailscale, name: "Mini PC".into(), make, exchange: None, peer_as });
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await.unwrap();
        let address = listener.local_addr().unwrap();
        tokio::spawn(serve(answering, listener));
        address
    }

    #[tokio::test]
    async fn the_pairing_port_answers_the_persons_own_computers_alone() {
        let folder = tempfile::tempdir().unwrap();
        let whoised = [("100.64.0.2", whois(1, Value::Null)), ("100.64.0.5", whois(2, Value::Null)), ("100.64.0.6", whois(1, json!(["tag:server"])))];
        let made = Arc::new(Mutex::new(Vec::new()));
        let mine = answering_on(fake_tailscale(folder.path(), &status(), &whoised), Some("100.64.0.2".parse().unwrap()), made.clone()).await;

        let (status_code, said) = get(mine, "GET", "/api/tailnet/hello", "").await;
        assert_eq!((status_code, said), (200, json!({"name": "Mini PC", "version": env!("CARGO_PKG_VERSION")})));
        let long = "D".repeat(80);
        let (status_code, said) = get(mine, "POST", "/api/tailnet/pair", &json!({"name": long}).to_string()).await;
        assert_eq!(status_code, 200);
        assert!(said["link"].as_str().unwrap().starts_with("umbratic://pair?v=1&"));
        assert_eq!(*held(&made), ["D".repeat(60)]);
        assert_eq!(get(mine, "POST", "/api/tailnet/pair", "{}").await.0, 400);
        assert_eq!(get(mine, "GET", "/api/relay", "").await.0, 404);
        assert_eq!(get(mine, "GET", "/", "").await.0, 404);
        assert_eq!(get(mine, "GET", "/api/tailnet/pair", "").await.0, 404);
        assert_eq!(get(mine, "POST", "/api/tailnet/hello", "{}").await.0, 404);

        // Another account, a tagged computer, and an address that is not Tailscale's: nothing is there.
        for peer_as in ["100.64.0.5", "100.64.0.6"] {
            let other = answering_on(fake_tailscale(folder.path(), &status(), &whoised), Some(peer_as.parse().unwrap()), made.clone()).await;
            assert_eq!(get(other, "GET", "/api/tailnet/hello", "").await, (404, json!({"error": {"code": "not_found", "message": "Not found."}})), "{peer_as}");
            assert_eq!(get(other, "POST", "/api/tailnet/pair", r#"{"name":"Mallory"}"#).await.0, 404, "{peer_as}");
        }
        let loopback = answering_on(fake_tailscale(folder.path(), &status(), &whoised), None, made.clone()).await;
        assert_eq!(get(loopback, "GET", "/api/tailnet/hello", "").await.0, 404);
        assert_eq!(get(loopback, "POST", "/api/tailnet/pair", r#"{"name":"Mallory"}"#).await.0, 404);
        assert_eq!(held(&made).len(), 1, "no pairing was made for anyone else");
    }

    #[tokio::test]
    async fn the_asking_side_lists_the_computers_that_answer_and_pairs_with_one() {
        let folder = tempfile::tempdir().unwrap();
        let answering_folder = tempfile::tempdir().unwrap();
        // The mini PC answers; the studio is the person's and online, but runs no Umbratic that answers.
        let made = Arc::new(Mutex::new(Vec::new()));
        let mini = answering_on(fake_tailscale(answering_folder.path(), &status(), &[("100.64.0.1", whois(1, Value::Null))]), Some("100.64.0.1".parse().unwrap()), made.clone()).await;
        let closed = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await.unwrap().local_addr().unwrap();
        let tailscale = fake_tailscale(folder.path(), &status(), &[]);
        let dialed = AtomicUsize::new(0);
        let dial = |address: Ipv4Addr| {
            dialed.fetch_add(1, Ordering::SeqCst);
            // Every computer but the studio is reached at the mini PC, so that only `status` keeps the rest out.
            if address == Ipv4Addr::new(100, 64, 0, 3) {
                closed
            } else {
                mini
            }
        };
        let found = computers(&tailscale, &dial).await;
        assert_eq!(found, [TailnetComputer { address: "100.64.0.2".into(), name: "Mini PC".into(), host: "mini".into() }]);
        assert_eq!(dialed.load(Ordering::SeqCst), 2, "only the person's own online, untagged computers are asked");

        let link = pair_with(&tailscale, &dial, "100.64.0.2", "Desk").await.unwrap();
        assert!(link.starts_with("umbratic://pair?v=1&"));
        assert_eq!(*held(&made), ["Desk"]);
        for (address, why) in [
            ("10.0.0.7", "That is not an address on a Tailscale network."),
            ("mini", "That is not an address on a Tailscale network."),
            ("100.64.0.4", "That computer is not online on your Tailscale network now."),
            ("100.64.0.5", "That computer is not online on your Tailscale network now."),
            ("100.64.0.6", "That computer is not online on your Tailscale network now."),
            ("100.64.0.3", NOT_ANSWERED),
        ] {
            assert_eq!(pair_with(&tailscale, &dial, address, "Desk").await, Err(why.to_owned()), "{address}");
        }
        assert_eq!(held(&made).len(), 1);
        // Without Tailscale, there is no one to list.
        let none = Tailscale { programs: Some(vec![folder.path().join("missing")]), ..Tailscale::default() };
        assert!(computers(&none, &dial).await.is_empty());
    }
}
