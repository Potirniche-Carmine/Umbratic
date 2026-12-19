//! Local Wi-Fi (LAN) discovery for Environments: a tiny link-local UDP multicast beacon (`239.255.73.11:47312`,
//! TTL 1) so computers on the same Wi-Fi network find each other without Tailscale or any central server.
//! Discovering a computer on LAN never pairs automatically: the joining computer must still prove the 6-character
//! pairing code or 16-word phrase shown on that computer's screen.

use std::collections::HashMap;
use std::net::{IpAddr, Ipv4Addr, SocketAddr, SocketAddrV4};
use std::time::Duration;

use serde_json::{json, Value};
use tokio::net::UdpSocket;

use super::cut;
use super::direct::in_private_lan;
use crate::model::DiscoveredComputer;

/// Link-local multicast group and port for Umbratic LAN discovery (TTL 1, never routed past the local subnet).
const MULTICAST_ADDR: Ipv4Addr = Ipv4Addr::new(239, 255, 73, 11);
const DISCOVERY_PORT: u16 = 47312;
const DISCOVER_WINDOW: Duration = Duration::from_millis(650);

/// Listens for local-network discovery probes while Remote control is enabled and answers with this computer's name,
/// hostname, and pairing port. Silently does nothing if multicast is unavailable on this network.
pub async fn serve_beacon(name: String, host: String, lan_ip: Ipv4Addr, port: u16) {
    let Ok(socket) = UdpSocket::bind(SocketAddrV4::new(Ipv4Addr::UNSPECIFIED, DISCOVERY_PORT)).await else {
        return;
    };
    let _ = socket.join_multicast_v4(MULTICAST_ADDR, lan_ip);
    let _ = socket.join_multicast_v4(MULTICAST_ADDR, Ipv4Addr::UNSPECIFIED);
    let reply = json!({
        "umbratic": "here",
        "name": cut(&name),
        "host": cut(&host),
        "port": port,
    })
    .to_string();
    let mut buf = [0u8; 512];
    loop {
        let Ok((len, from)) = socket.recv_from(&mut buf).await else { break };
        let IpAddr::V4(ip) = from.ip() else { continue };
        if !in_private_lan(ip) {
            continue;
        }
        let Ok(msg) = serde_json::from_slice::<Value>(&buf[..len]) else { continue };
        if msg["umbratic"] == "discover" {
            let _ = socket.send_to(reply.as_bytes(), from).await;
        }
    }
}

/// Probes the local Wi-Fi / LAN for other computers running Umbratic with Remote control on.
pub async fn discover(own_lan: Option<Ipv4Addr>) -> Vec<DiscoveredComputer> {
    let Ok(socket) = UdpSocket::bind(SocketAddrV4::new(Ipv4Addr::UNSPECIFIED, 0)).await else {
        return Vec::new();
    };
    let _ = socket.set_multicast_ttl_v4(1);
    let _ = socket.set_multicast_loop_v4(false);
    let target = SocketAddr::V4(SocketAddrV4::new(MULTICAST_ADDR, DISCOVERY_PORT));
    let probe = br#"{"umbratic":"discover"}"#;
    let _ = socket.send_to(probe, target).await;
    let mut found: HashMap<Ipv4Addr, DiscoveredComputer> = HashMap::new();
    let deadline = tokio::time::Instant::now() + DISCOVER_WINDOW;
    let mut resent = false;
    let mut buf = [0u8; 1024];
    loop {
        let remaining = deadline.saturating_duration_since(tokio::time::Instant::now());
        if remaining.is_zero() {
            break;
        }
        let wait = if !resent { remaining.min(Duration::from_millis(220)) } else { remaining };
        match tokio::time::timeout(wait, socket.recv_from(&mut buf)).await {
            Ok(Ok((len, from))) => {
                let IpAddr::V4(ip) = from.ip() else { continue };
                if !in_private_lan(ip) || Some(ip) == own_lan {
                    continue;
                }
                let Ok(msg) = serde_json::from_slice::<Value>(&buf[..len]) else { continue };
                if msg["umbratic"] != "here" {
                    continue;
                }
                let name = cut(msg["name"].as_str().unwrap_or_default());
                let host = cut(msg["host"].as_str().unwrap_or_default());
                let port = msg["port"].as_u64().and_then(|p| u16::try_from(p).ok()).filter(|&p| p > 0).unwrap_or(super::tailnet::TAILNET_PAIR_PORT);
                if name.is_empty() {
                    continue;
                }
                found.insert(
                    ip,
                    DiscoveredComputer {
                        address: ip.to_string(),
                        name,
                        host,
                        via: "lan".to_owned(),
                        ready: true,
                        port,
                    },
                );
            }
            Err(_) if !resent => {
                resent = true;
                let _ = socket.send_to(probe, target).await;
            }
            _ => break,
        }
    }
    let mut list: Vec<DiscoveredComputer> = found.into_values().collect();
    list.sort_by(|a, b| a.name.to_lowercase().cmp(&b.name.to_lowercase()).then_with(|| a.address.cmp(&b.address)));
    list
}
