//! A DM's agent names its chat and suggests the person's next message, for real, by hand only (`--ignored`): real first messages sent to a real CLI through
//! the engine, from a scratch data folder, and the name and suggestion each chat ends with.
//!
//! UMBRATIC_E2E_DATA     a scratch data folder
//! UMBRATIC_E2E_PROJECT  a scratch folder the chats work in
//! UMBRATIC_E2E_SEAT     the CLI and its model, as `opencode opencode/big-pickle` or `claude haiku`
//! UMBRATIC_E2E_ASK      which of the first messages below to send, as `0,2`; all of them without it
//!
//! Run an OpenCode one with HOME set to a scratch folder and no XDG variables, so that its own folders are scratch too.

use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant};

use serde_json::{json, Value};
use umbratic_engine::engine::Engine;

const FIRST: [&str; 4] = [
    "1. it looks super compressed here the image we pasted\n2. the send button should sit a bit higher, it is cramped against the bottom edge",
    "How do I make git forget a file I already committed but keep it on disk? I added .env by mistake.",
    "Scrivi una funzione Python che converte i gradi Celsius in Fahrenheit, con un piccolo test.",
    "Make greet.py with a function greet(name) that returns a friendly greeting. Nothing else yet.",
];

async fn ask(engine: &Arc<Engine>, method: &str, params: Value) -> Value {
    engine.call(method, &params).await.unwrap_or_else(|error| panic!("{method}: {error}"))
}

#[tokio::test(flavor = "multi_thread")]
#[ignore]
async fn titles_e2e() {
    let data = PathBuf::from(std::env::var("UMBRATIC_E2E_DATA").expect("UMBRATIC_E2E_DATA"));
    let project = PathBuf::from(std::env::var("UMBRATIC_E2E_PROJECT").expect("UMBRATIC_E2E_PROJECT"));
    let seat = std::env::var("UMBRATIC_E2E_SEAT").expect("UMBRATIC_E2E_SEAT");
    let (provider, model) = seat.split_once(' ').expect("a CLI and a model");
    let chosen: Vec<usize> = match std::env::var("UMBRATIC_E2E_ASK") {
        Ok(list) => list.split(',').filter_map(|at| at.trim().parse().ok()).collect(),
        Err(_) => (0..FIRST.len()).collect(),
    };
    std::fs::create_dir_all(&project).unwrap();
    std::env::set_var("UMBRATIC_BRIDGE_BIN", env!("CARGO_BIN_EXE_umbratic-engine"));
    let engine = Engine::start(&data, false).unwrap();
    engine.ready().await;

    let proj = ask(&engine, "projects.create", json!({"name": "titles", "folder": project})).await;
    for at in chosen {
        let first = FIRST[at];
        let id = ask(&engine, "dms.create", json!({"projectId": proj["id"], "provider": provider, "model": model})).await["id"].as_str().unwrap().to_owned();
        let started = Instant::now();
        ask(&engine, "send", json!({"channelId": id, "body": first})).await;
        let fallback: String = first.lines().next().unwrap().chars().take(60).collect::<String>().trim_end().to_owned();
        let mut named_at = None;
        let channel = loop {
            tokio::time::sleep(Duration::from_millis(250)).await;
            let snapshot = ask(&engine, "snapshot", json!({})).await;
            let channel = snapshot["channels"].as_array().unwrap().iter().find(|channel| channel["id"] == id.as_str()).cloned().unwrap();
            if named_at.is_none() && channel["name"].as_str() != Some(fallback.as_str()) {
                named_at = Some(started.elapsed().as_secs_f64());
            }
            if channel["working"] == false || started.elapsed() > Duration::from_secs(600) {
                break channel;
            }
        };
        let opened = ask(&engine, "channels.open", json!({"id": id})).await;
        let reply = opened["messages"].as_array().unwrap().iter().rev().find(|message| message["from"] != "user").map(|message| message["body"].clone());
        eprintln!(
            "\n=== {seat} | first message {at}: {first:?}\n--- name: {:?} (named after {named_at:?}s, turn {:.1}s)\n--- suggests: {}\n--- reply:\n{}\n",
            channel["name"],
            started.elapsed().as_secs_f64(),
            channel["suggestion"],
            reply.and_then(|reply| reply.as_str().map(str::to_owned)).unwrap_or_default()
        );
    }
    umbratic_engine::providers::stop_all();
    tokio::time::sleep(Duration::from_millis(500)).await;
}
