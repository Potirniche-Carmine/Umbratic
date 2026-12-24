//! The engine an app starts again after it stopped unexpectedly: with the key the app chose in `UMBRATIC_ENGINE_KEY`
//! and the port of the engine before it, it answers on the same address with the same key, so the interface's own
//! reconnect finds it.

use std::io::{BufRead, BufReader};
use std::process::{Child, Command, Stdio};

use serde_json::Value;

const KEY: &str = "00112233445566778899aabbccddeeff00112233445566778899aabbccddeeff";

fn start(home: &std::path::Path, port: u16, key: &str) -> (Child, Option<Value>) {
    start_with(home, port, key, &std::env::var("PATH").unwrap_or_default())
}

fn start_with(home: &std::path::Path, port: u16, key: &str, path: &str) -> (Child, Option<Value>) {
    let mut child = Command::new(env!("CARGO_BIN_EXE_umbratic-engine"))
        .env("PATH", path)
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

/// Two engines on one data folder would each take the other's work for left over. The second does not start, and the
/// first is not disturbed.
#[test]
fn a_second_engine_on_the_same_data_does_not_start() {
    let home = tempfile::tempdir().unwrap();
    let (mut first, said) = start(home.path(), 0, KEY);
    assert!(said.is_some());
    let second = Command::new(env!("CARGO_BIN_EXE_umbratic-engine"))
        .env("UMBRATIC_HOME", home.path().join("data"))
        .env("HOME", home.path())
        .stdin(Stdio::null())
        .output()
        .unwrap();
    assert!(!second.status.success() && second.stdout.is_empty());
    let why = String::from_utf8_lossy(&second.stderr).into_owned();
    assert!(why.contains("Umbratic is already running with the data folder"), "{why}");
    assert!(first.try_wait().unwrap().is_none());
    drop(first.stdin.take());
    assert!(first.wait().unwrap().success());
}

/// What the engine starts does not inherit its data folder: an agent working on Umbratic would open it with its own build.
#[cfg(unix)]
#[test]
fn agents_do_not_inherit_the_data_folder() {
    use std::os::unix::fs::PermissionsExt;
    let home = tempfile::tempdir().unwrap();
    let programs = home.path().join(".local/bin");
    std::fs::create_dir_all(&programs).unwrap();
    let codex = programs.join("codex");
    std::fs::write(&codex, "#!/bin/sh\necho \"folder=[$UMBRATIC_HOME]\" >> \"$HOME/seen\"\necho 'codex-cli 1.0.0'\n").unwrap();
    std::fs::set_permissions(&codex, std::fs::Permissions::from_mode(0o755)).unwrap();
    // Before any `codex` this computer has.
    let path = format!("{}:/usr/bin:/bin", programs.display());
    let (mut engine, said) = start_with(home.path(), 0, KEY, &path);
    assert!(said.is_some());
    let seen = home.path().join("seen");
    for _ in 0..400 {
        if seen.exists() {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(25));
    }
    drop(engine.stdin.take());
    engine.wait().unwrap();
    let seen = std::fs::read_to_string(&seen).expect("the engine ran codex");
    assert!(seen.lines().all(|line| line == "folder=[]"), "{seen}");
}
