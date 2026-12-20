//! Pairing with the 16-word phrase over Tailscale, end to end and in the order a person does it (`docs/remote.md`,
//! Pairing): the computer shows the phrase, the dialog is closed and opened again, and only then is the phrase typed on
//! the other device, which claims the pairing, joins its room, learns the computer's key in the phrase handshake and
//! asks for the snapshot. The engine is its own relay on the address Tailscale would give it (here, this computer).
#![cfg(unix)]

use std::sync::Arc;
use std::time::{Duration, Instant};

use ed25519_dalek::{Signer, SigningKey};
use futures_util::{SinkExt, StreamExt};
use serde_json::{json, Value};
use tokio_tungstenite::tungstenite::Message;
use umbratic_engine::engine::Engine;
use umbratic_engine::remote::{b64, noise, phrase};

type Socket = tokio_tungstenite::WebSocketStream<tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>>;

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

/// A plain HTTP request, as the device's `fetch` makes it.
async fn http(origin: &str, path: &str, body: &Value) -> u16 {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let host = origin.trim_start_matches("http://");
    let mut stream = tokio::net::TcpStream::connect(host).await.unwrap();
    let body = body.to_string();
    let request =
        format!("POST {path} HTTP/1.1\r\nHost: {host}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len());
    stream.write_all(request.as_bytes()).await.unwrap();
    let mut answer = String::new();
    stream.read_to_string(&mut answer).await.unwrap();
    answer.split(' ').nth(1).unwrap().parse().unwrap()
}

async fn next(socket: &mut Socket) -> Message {
    tokio::time::timeout(Duration::from_secs(10), socket.next()).await.expect("the room said nothing").unwrap().unwrap()
}

async fn text(socket: &mut Socket) -> Value {
    loop {
        match next(socket).await {
            Message::Text(text) => return serde_json::from_str(text.as_str()).unwrap(),
            Message::Close(frame) => panic!("closed: {frame:?}"),
            _ => {}
        }
    }
}

async fn binary(socket: &mut Socket) -> Vec<u8> {
    loop {
        match next(socket).await {
            Message::Binary(bytes) => return bytes.to_vec(),
            Message::Close(frame) => panic!("closed: {frame:?}"),
            _ => {}
        }
    }
}

fn random32() -> [u8; 32] {
    let mut bytes = [0u8; 32];
    getrandom::fill(&mut bytes).unwrap();
    bytes
}

#[tokio::test(flavor = "multi_thread")]
async fn a_device_pairs_with_the_phrase_after_the_dialog_was_closed() {
    let scratch = tempfile::tempdir().unwrap();
    let data = scratch.path().join("data");
    std::env::set_var("HOME", scratch.path());
    std::env::set_var("UMBRATIC_TAILSCALE", "127.0.0.1");
    std::env::set_var("UMBRATIC_TAILSCALE_DNS", "mac.example.ts.net");
    let engine = Engine::start(&data, false).unwrap();
    engine.ready().await;
    call(&engine, "remote.set", json!({"on": true})).await;
    call(&engine, "remote.tailscale", json!({})).await;
    let ready = until(&engine, "ready over Tailscale", |state| state["status"] == "ready" && state["relay"]["origin"].is_string()).await;
    let own = ready["relay"]["origin"].as_str().unwrap().to_owned();

    // The phrase is shown; the dialog is closed (which asks nothing of the engine) and opened again: the same phrase.
    let shown = call(&engine, "remote.pair", json!({})).await;
    let words = shown["pairing"]["phrase"].as_str().expect("a phrase over Tailscale").to_owned();
    tokio::time::sleep(Duration::from_secs(2)).await;
    let again = call(&engine, "remote.pair", json!({})).await;
    assert_eq!(again["pairing"]["phrase"], words, "opening the dialog again shows the pairing still under way");

    // The other device reads the phrase as the app does (`parsePhrase`; the same bytes, tests/app/remote-vectors.json).
    let phrase::Decoded::Loopback { port, pairing_id, secret } = phrase::decode(&words, true).unwrap() else { panic!("a loopback phrase in a debug build") };
    assert_eq!(format!("http://127.0.0.1:{port}"), own);
    let device = SigningKey::from_bytes(&random32());
    let session = random32();
    let claim = json!({"claim": b64(&noise::claim(&secret)), "publicKey": b64(&device.verifying_key().to_bytes()), "name": "Test PC"});
    assert_eq!(http(&own, &format!("/api/pairings/{pairing_id}/claim"), &claim).await, 200);
    assert!(std::fs::read_to_string(data.join("remote/direct.json")).unwrap().contains(&pairing_id), "a claim is kept at once");

    let (mut socket, _) = tokio_tungstenite::connect_async(format!("ws://127.0.0.1:{port}/v1/rooms/{pairing_id}?role=phone")).await.unwrap();
    let challenge = text(&mut socket).await;
    let signature = device.sign(noise::hello_text(&pairing_id, "phone", challenge["nonce"].as_str().unwrap()).as_bytes());
    socket.send(Message::Text(json!({"type": "hello", "signature": b64(&signature.to_bytes())}).to_string().into())).await.unwrap();
    let joined = text(&mut socket).await;
    assert_eq!(joined["type"], "joined");
    if joined["peer"] != true {
        while text(&mut socket).await["here"] != true {}
    }

    // Noise_XXpsk0: the device learns the computer's key, then asks for the snapshot in the session that follows.
    let (hello, initiating) =
        noise::initiate_phrase(&pairing_id, &session, &secret, None, br#"{"v":1,"name":"Test PC","batch":true,"kind":"computer"}"#).unwrap();
    socket.send(Message::Binary(hello.into())).await.unwrap();
    let answer = binary(&mut socket).await;
    let (_computer, said, finish, mut channel) = initiating.finish(&answer, b"").unwrap();
    assert_eq!(serde_json::from_slice::<Value>(&said).unwrap()["role"], "computer");
    socket.send(Message::Binary(finish.into())).await.unwrap();
    for frame in channel.seal(json!({"id": 1, "method": "snapshot", "params": {}}).to_string().as_bytes()) {
        socket.send(Message::Binary(frame.into())).await.unwrap();
    }
    let reply = loop {
        if let Some(message) = channel.open(&binary(&mut socket).await).unwrap() {
            let message: Value = serde_json::from_slice(&message).unwrap();
            if message["id"] == 1 {
                break message;
            }
        }
    };
    assert_eq!(reply["ok"], true, "{reply}");

    let paired = until(&engine, "paired with the phrase", |state| state["pairing"].is_null() && state["phones"].as_array().unwrap().len() == 1).await;
    assert_eq!(paired["phones"][0]["id"], pairing_id);
    assert_eq!(paired["phones"][0]["name"], "Test PC");
    assert!(std::fs::read_to_string(data.join("remote/direct.json")).unwrap().contains(&pairing_id));
    // A used pairing is gone: the next one is new.
    let next = call(&engine, "remote.pair", json!({})).await;
    assert_ne!(next["pairing"]["phrase"], words);
    // Claiming the used phrase again with another key is refused; the app shows that as made too long ago or used.
    let other = json!({"claim": b64(&noise::claim(&secret)), "publicKey": b64(&random32()), "name": "Someone"});
    assert_eq!(http(&own, &format!("/api/pairings/{pairing_id}/claim"), &other).await, 409);

    // A device that keeps a pairing this computer no longer has is told it is no longer paired (4403), not left to
    // take a 404 for the computer being out of reach.
    let (mut stale, _) = tokio_tungstenite::connect_async(format!("ws://127.0.0.1:{port}/v1/rooms/{}?role=phone", b64(&[9; 16]))).await.unwrap();
    let closed = loop {
        match stale.next().await {
            Some(Ok(Message::Close(frame))) => break frame.map(|frame| u16::from(frame.code)),
            Some(Ok(_)) => continue,
            _ => break None,
        }
    };
    assert_eq!(closed, Some(4403));
}
