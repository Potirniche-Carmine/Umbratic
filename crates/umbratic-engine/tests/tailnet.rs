//! Pairing with another computer of the person's over Tailscale with no link (`docs/remote.md`, Over Tailscale): the
//! engine answers on its pairing port only to a computer signed in to the same Tailscale account with no tags, makes
//! a pairing for it as `remote.pair` would, and lists and asks such computers itself. Tailscale is a stand-in program;
//! this computer's own address stands in for both computers' Tailscale addresses.
#![cfg(unix)]

use std::collections::HashMap;
use std::os::unix::fs::PermissionsExt;
use std::sync::Arc;
use std::time::{Duration, Instant};

use serde_json::{json, Value};
use umbratic_engine::engine::Engine;
use umbratic_engine::remote::noise;
use umbratic_engine::remote::{b64, unb64};

/// The person's two computers on the tailnet: this one, `desk`, which asks, and `mini`, which answers. In the test
/// one engine is both.
const DESK: &str = "100.101.102.104";
const MINI: &str = "100.101.102.103";

const TAILSCALE: &str = r#"#!/bin/sh
[ "$TAILSCALE_BE_CLI" = 1 ] || exit 2
case "$1 $2" in
  'status --json') cat "$HOME/status.json" ;;
  'whois --json') cat "$HOME/whois-$3.json" 2>/dev/null || { echo 'no such peer' >&2; exit 1; } ;;
  *) exit 1 ;;
esac
"#;

fn node(user: i64, tags: Value, online: bool, ip: &str, host: &str) -> Value {
    json!({"HostName": host, "UserID": user, "Tags": tags, "Online": online, "TailscaleIPs": [ip, "fd7a:115c:a1e0::1"]})
}

async fn call(engine: &Arc<Engine>, method: &str, params: Value) -> Value {
    engine.call(method, &params).await.unwrap_or_else(|error| panic!("{method}: {error}"))
}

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

fn link_parts(link: &str) -> HashMap<String, String> {
    let query = link.strip_prefix("umbratic://pair?").unwrap();
    query
        .split('&')
        .map(|part| {
            let (name, value) = part.split_once('=').unwrap();
            let mut decoded = Vec::new();
            let bytes = value.as_bytes();
            let mut at = 0;
            while at < bytes.len() {
                if bytes[at] == b'%' {
                    decoded.push(u8::from_str_radix(&value[at + 1..at + 3], 16).unwrap());
                    at += 3;
                } else {
                    decoded.push(bytes[at]);
                    at += 1;
                }
            }
            (name.to_owned(), String::from_utf8(decoded).unwrap())
        })
        .collect()
}

/// One request, or `None` when nothing answers there.
async fn http(address: &str, method: &str, path: &str, body: &Value) -> Option<(u16, Value)> {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let mut stream = tokio::net::TcpStream::connect(address).await.ok()?;
    let body = body.to_string();
    let request = format!("{method} {path} HTTP/1.1\r\nHost: {address}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len());
    stream.write_all(request.as_bytes()).await.unwrap();
    let mut answer = String::new();
    stream.read_to_string(&mut answer).await.unwrap();
    let status = answer.split(' ').nth(1).unwrap().parse().unwrap();
    let body = answer.split_once("\r\n\r\n").map(|(_, body)| body).unwrap_or_default();
    Some((status, serde_json::from_str(body).unwrap_or_default()))
}

/// Claims a pairing from its link as a device would: the status the engine's relay answers.
async fn claim(link: &str, key: u8) -> u16 {
    let parts = link_parts(link);
    let secret: [u8; 32] = unb64(&parts["s"]).unwrap().try_into().unwrap();
    let origin = parts["r"].trim_start_matches("http://").to_owned();
    let body = json!({"claim": b64(&noise::claim(&secret)), "publicKey": b64(&[key; 32]), "name": "Desk"});
    http(&origin, "POST", &format!("/api/pairings/{}/claim", parts["p"]), &body).await.unwrap().0
}

#[tokio::test(flavor = "multi_thread")]
async fn the_persons_own_computers_pair_over_tailscale_with_no_link() {
    let scratch = tempfile::tempdir().unwrap();
    let (bin, home, data) = (scratch.path().join("bin"), scratch.path().join("home"), scratch.path().join("data"));
    for dir in [&bin, &home] {
        std::fs::create_dir_all(dir).unwrap();
    }
    std::fs::write(bin.join("tailscale"), TAILSCALE).unwrap();
    std::fs::set_permissions(bin.join("tailscale"), std::fs::Permissions::from_mode(0o755)).unwrap();
    let status = json!({
        "BackendState": "Running",
        "Self": node(1, Value::Null, true, DESK, "desk"),
        "Peer": {
            "nodekey:mini": node(1, Value::Null, true, MINI, "mini"),
            "nodekey:asleep": node(1, Value::Null, false, "100.101.102.105", "asleep"),
            "nodekey:friend": node(2, Value::Null, true, "100.101.102.106", "friend"),
            "nodekey:server": node(1, json!(["tag:server"]), true, "100.101.102.107", "server"),
        }
    });
    std::fs::write(home.join("status.json"), status.to_string()).unwrap();
    let whois = |user: i64, tags: Value| json!({"Node": {"Name": "desk.tailnet.ts.net.", "Tags": tags}, "UserProfile": {"ID": user}});
    std::fs::write(home.join(format!("whois-{DESK}.json")), whois(1, Value::Null).to_string()).unwrap();
    let pair_port = std::net::TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port();
    let pairing_at = format!("127.0.0.1:{pair_port}");
    std::env::set_var("PATH", format!("{}:/usr/bin:/bin", bin.display()));
    std::env::set_var("HOME", &home);
    std::env::set_var("UMBRATIC_TAILSCALE", "127.0.0.1");
    std::env::set_var("UMBRATIC_TAILNET_PAIR_PORT", pair_port.to_string());
    std::env::set_var("UMBRATIC_TAILNET_PEER", DESK);
    std::env::set_var("UMBRATIC_TAILNET_DIAL", "127.0.0.1");

    let engine = Engine::start(&data, false).unwrap();
    engine.ready().await;

    // With remote off nothing answers pairing, so there is no one to list, and asking gets the person's sentence.
    assert!(http(&pairing_at, "GET", "/api/tailnet/hello", &json!({})).await.is_none());
    assert_eq!(call(&engine, "environments.tailnet", json!({})).await, json!([]));
    assert_eq!(engine.call("environments.pairTailnet", &json!({"address": MINI})).await.unwrap_err(), "That computer did not answer. Turn on Remote control with Tailscale there.");

    // Remote on with Tailscale: the pairing port answers the person's own computer.
    call(&engine, "remote.set", json!({"on": true})).await;
    call(&engine, "remote.tailscale", json!({})).await;
    let ready = until(&engine, "ready over Tailscale", |state| state["status"] == "ready" && state["relay"]["origin"].is_string()).await;
    let own = ready["relay"]["origin"].as_str().unwrap().to_owned();
    let deadline = Instant::now() + Duration::from_secs(10);
    let hello = loop {
        if let Some(answered) = http(&pairing_at, "GET", "/api/tailnet/hello", &json!({})).await {
            break answered;
        }
        assert!(Instant::now() < deadline, "the pairing port never answered");
        tokio::time::sleep(Duration::from_millis(50)).await;
    };
    assert_eq!(hello.0, 200, "{hello:?}");
    assert!(hello.1["name"].as_str().is_some_and(|name| !name.is_empty()));
    assert_eq!(hello.1["version"], env!("CARGO_PKG_VERSION"));
    assert_eq!(http(&pairing_at, "GET", "/api/relay", &json!({})).await.unwrap().0, 404);

    // The asking side lists only the person's own computer that is online, untagged and answers.
    let listed = call(&engine, "environments.tailnet", json!({})).await;
    assert_eq!(listed, json!([{"address": MINI, "name": hello.1["name"], "host": "mini"}]));

    // Asked, it makes a pairing as `remote.pair` does, waiting to be claimed, without showing it.
    let link = call(&engine, "environments.pairTailnet", json!({"address": MINI})).await["link"].as_str().unwrap().to_owned();
    let parts = link_parts(&link);
    assert_eq!(parts["v"], "1");
    assert_eq!(parts["r"], own);
    assert_eq!(unb64(&parts["p"]).unwrap().len(), 16);
    assert_eq!(unb64(&parts["k"]).unwrap().len(), 32);
    assert_eq!(unb64(&parts["s"]).unwrap().len(), 32);
    assert!(call(&engine, "remote.get", json!({})).await["pairing"].is_null(), "nothing is put on screen");
    assert_eq!(claim(&link, 7).await, 200, "the pairing waits to be claimed");

    // Three wait at once: a fourth sends the oldest away.
    let mut links = Vec::new();
    for _ in 0..3 {
        links.push(call(&engine, "environments.pairTailnet", json!({"address": MINI})).await["link"].as_str().unwrap().to_owned());
    }
    let deadline = Instant::now() + Duration::from_secs(10);
    while claim(&link, 7).await != 404 {
        assert!(Instant::now() < deadline, "the oldest pairing was never sent away");
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    // The others still wait. (A claimed pairing counts toward the most phones until it is removed.)
    assert_eq!(claim(&links[0], 10).await, 200);
    // The pairing on screen is apart from them, and they from it.
    let shown = call(&engine, "remote.pair", json!({})).await;
    assert!(shown["pairing"]["link"].is_string());
    assert_eq!(claim(&links[2], 12).await, 200);

    // Only computers that are the person's, online and untagged, are asked.
    for address in ["100.101.102.105", "100.101.102.106", "100.101.102.107"] {
        assert_eq!(engine.call("environments.pairTailnet", &json!({"address": address})).await.unwrap_err(), "That computer is not online on your Tailscale network now.", "{address}");
    }
    assert_eq!(engine.call("environments.pairTailnet", &json!({"address": "192.168.1.2"})).await.unwrap_err(), "That is not an address on a Tailscale network.");

    // To a computer of another account, or a tagged one, nothing is there.
    for (user, tags) in [(2, Value::Null), (1, json!(["tag:ci"]))] {
        std::fs::write(home.join(format!("whois-{DESK}.json")), whois(user, tags).to_string()).unwrap();
        assert_eq!(http(&pairing_at, "GET", "/api/tailnet/hello", &json!({})).await.unwrap().0, 404);
        assert_eq!(http(&pairing_at, "POST", "/api/tailnet/pair", &json!({"name": "Mallory"})).await.unwrap().0, 404);
        assert_eq!(call(&engine, "environments.tailnet", json!({})).await, json!([]));
        assert_eq!(engine.call("environments.pairTailnet", &json!({"address": MINI})).await.unwrap_err(), "That computer did not answer. Turn on Remote control with Tailscale there.");
    }
    std::fs::write(home.join(format!("whois-{DESK}.json")), whois(1, Value::Null).to_string()).unwrap();
    assert_eq!(http(&pairing_at, "GET", "/api/tailnet/hello", &json!({})).await.unwrap().0, 200);

    // Off, the pairing port goes with the rest.
    call(&engine, "remote.set", json!({"on": false})).await;
    let deadline = Instant::now() + Duration::from_secs(10);
    while http(&pairing_at, "GET", "/api/tailnet/hello", &json!({})).await.is_some() {
        assert!(Instant::now() < deadline, "the pairing port still answers with remote off");
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert_eq!(call(&engine, "environments.tailnet", json!({})).await, json!([]));
}
