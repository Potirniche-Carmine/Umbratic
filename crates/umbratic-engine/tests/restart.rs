//! The engine an app starts again after it stopped unexpectedly: with the key the app chose in `UMBRATIC_ENGINE_KEY`
//! and the port of the engine before it, it answers on the same address with the same key, so the interface's own
//! reconnect finds it.

use std::io::{BufRead, BufReader};
use std::process::{Child, Command, Stdio};

use serde_json::Value;

const KEY: &str = "00112233445566778899aabbccddeeff00112233445566778899aabbccddeeff";

fn start(home: &std::path::Path, port: u16, key: &str) -> (Child, Option<Value>) {
    let mut child = Command::new(env!("CARGO_BIN_EXE_umbratic-engine"))
        .args(["--owned", "--port", &port.to_string()])
        .env("UMBRATIC_HOME", home.join("data"))
        .env("HOME", home)
        .env("UMBRATIC_ENGINE_KEY", key)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    let mut line = String::new();
    BufReader::new(child.stdout.take().unwrap()).read_line(&mut line).unwrap();
    (child, serde_json::from_str(line.trim()).ok())
}

#[test]
fn started_again_it_answers_on_the_same_address_with_the_same_key() {
    let home = tempfile::tempdir().unwrap();
    let (mut first, said) = start(home.path(), 0, KEY);
    let said = said.expect("the engine printed its address");
    assert_eq!(said["key"], KEY);
    let url = said["url"].as_str().unwrap().to_owned();
    let port: u16 = url.trim_start_matches("ws://127.0.0.1:").trim_end_matches("/ws").parse().unwrap();

    // As a crash: no word to the engine, its process just ends.
    first.kill().unwrap();
    first.wait().unwrap();

    let (mut again, said) = start(home.path(), port, KEY);
    let said = said.expect("the engine started again");
    assert_eq!(said["url"], url.as_str());
    assert_eq!(said["key"], KEY);
    drop(again.stdin.take());
    assert!(again.wait().unwrap().success());
}

#[test]
fn a_key_that_is_not_one_is_refused() {
    let home = tempfile::tempdir().unwrap();
    let (mut child, said) = start(home.path(), 0, "not a key");
    assert!(said.is_none());
    assert!(!child.wait().unwrap().success());
}
