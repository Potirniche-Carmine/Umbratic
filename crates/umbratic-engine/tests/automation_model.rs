//! End-to-end tests for single-model automations with stand-in CLIs:
//! - an automation pinned to a signed-in model opens or reuses a DM with that seat in the channel's folder
//!   and runs exactly one turn of that CLI there (no lead or worker turns in the channel);
//! - its trigger message in the DM is `from: "automation", kind: "automation"` and its reply carries that model's
//!   `author` attribution;
//! - a second firing while the DM is busy queues like a person's message and runs after the first finishes;
//! - **Stop** on the DM stops the running automation;
//! - an unavailable model falls back to the team in the channel with a name-free lead prompt and posts a quiet notice;
//! - a missing skill posts an error in the DM and does not run the CLI;
//! - no CLI or model names reach agent prompts (including fallback prompts and handoffs).
#![cfg(unix)]

use std::os::unix::fs::PermissionsExt;
use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use serde_json::{json, Value};
use umbratic_engine::engine::Engine;

const CLAUDE_SCRIPT: &str = r#"#!/bin/sh
case "$1" in
  plugin|mcp) exit 0 ;;
  --version) echo "9.9.9 (stand-in)"; exit 0 ;;
  auth)
    echo '{"loggedIn": true, "authMethod": "claude.ai", "apiProvider": "firstParty", "email": "ada@example.com", "subscriptionType": null}'; exit 0 ;;
esac
case "$*" in *--no-session-persistence*)
  echo '{"type":"system","subtype":"init","session_id":"asked"}'
  while read -r line; do
    case "$line" in
      *initialize*) echo '{"type":"control_response","response":{"subtype":"success","request_id":"models","response":{"models":[{"value":"default","resolvedModel":"claude-opus-5-5","displayName":"Default (recommended)","description":"Opus","supportsEffort":true,"supportedEffortLevels":["low","medium","high"]},{"value":"haiku","resolvedModel":"claude-haiku-5-5","displayName":"Haiku","description":"Haiku","supportsEffort":true,"supportedEffortLevels":["low","medium","high"]}]}}}' ;;
      *get_usage*) echo '{"type":"control_response","response":{"subtype":"success","request_id":"limits","response":{"subscription_type":"max","rate_limits_available":false}}}' ;;
    esac
  done
  exit 0 ;;
esac
tool() {
  said=$(printf '%s\n%s\n%s\n' \
    '{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2024-11-05","capabilities":{},"clientInfo":{"name":"stand-in","version":"1"}}}' \
    '{"jsonrpc":"2.0","method":"notifications/initialized"}' \
    "{\"jsonrpc\":\"2.0\",\"id\":2,\"method\":\"tools/call\",\"params\":{\"name\":\"$1\",\"arguments\":$2}}" \
    | "$UMBRATIC_BRIDGE_BIN" --mcp-bridge | tail -n 1)
  printf '%s %s\n' "$1" "$said" >> "$UMBRATIC_STAND_IN/tools"
}
echo "claude $*" >> "$UMBRATIC_STAND_IN/calls"
if [ -n "$(echo "$*" | grep -- '--input-format')" ]; then
  IFS= read -r line
  prompt=$(printf '%s\n' "$line" | perl -ne 'if (/"text":"((?:[^"\\]|\\.)*)"/) { $s = $1; $s =~ s/\\(.)/$1 eq "n" ? "\n" : $1 eq "t" ? "\t" : $1/ge; print $s }')
else
  prompt=$(cat)
fi
printf '%s\n===END===\n' "$prompt" >> "$UMBRATIC_STAND_IN/prompts"
session="claude-$$"
case "$prompt" in
  *'(in general): Set up automations'*)
    tool schedule_models '{}'
    tool schedule '{"title":"Weekly digest","prompt":"Summarize what shipped.","schedule":{"kind":"daily","time":"09:00"},"model":{"provider":"claude","model":"haiku"}}'
    tool schedule '{"title":"Fallback check","prompt":"Run with the team instead.","schedule":{"kind":"daily","time":"10:00"},"model":{"provider":"codex","model":"gpt-missing"}}'
    reply="Scheduled all." ;;
  *'(in general): Add bad skill automation'*)
    tool save_skill '{"name":"temp-skill","description":"Temporary","body":"Do the temp steps."}'
    tool schedule '{"title":"Bad skill run","prompt":"Try with a missing skill.","schedule":{"kind":"daily","time":"12:00"},"skills":["temp-skill"],"model":{"provider":"claude","model":"haiku"}}'
    reply="Scheduled bad skill." ;;
  *"Automation 'Weekly digest'"*)
    if [ -e "$UMBRATIC_STAND_IN/hold_dm" ]; then
      : > "$UMBRATIC_STAND_IN/dm_started"
      while [ ! -e "$UMBRATIC_STAND_IN/release_dm" ]; do sleep 0.02; done
    fi
    reply="Single-model weekly digest ready." ;;
  *"Automation 'Fallback check'"*) reply="Team fallback ran this." ;;
  *) reply="Lead handled it." ;;
esac
printf '{"type":"system","subtype":"init","session_id":"%s"}\n' "$session"
printf '{"type":"assistant","message":{"content":[{"type":"text","text":"%s"}]}}\n' "$reply"
printf '{"type":"result","subtype":"success","is_error":false,"result":"%s","session_id":"%s"}\n' "$reply" "$session"
"#;

const CODEX_OUT_SCRIPT: &str = r#"#!/bin/sh
case "$1" in
  --version) echo "codex-cli 9.9.9"; exit 0 ;;
  login) echo "Not logged in"; exit 1 ;;
  *) echo "codex $*" >> "$UMBRATIC_STAND_IN/calls"; exit 1 ;;
esac
"#;

fn write_exec(path: &Path, body: &str) {
    std::fs::write(path, body).unwrap();
    let mut perms = std::fs::metadata(path).unwrap().permissions();
    perms.set_mode(0o755);
    std::fs::set_permissions(path, perms).unwrap();
}

async fn ask(engine: &Arc<Engine>, method: &str, params: Value) -> Value {
    engine.call(method, &params).await.unwrap_or_else(|e| panic!("{method} failed: {e}"))
}

async fn wait_idle(engine: &Arc<Engine>, channel: &str) -> Vec<Value> {
    for _ in 0..250 {
        let open = ask(engine, "channels.open", json!({"id": channel})).await;
        if open["channel"]["working"] != true {
            return open["messages"].as_array().cloned().unwrap_or_default();
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    panic!("channel {channel} stayed busy");
}

async fn wait_file(path: &Path) {
    for _ in 0..250 {
        if path.exists() {
            return;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    panic!("file {} did not appear", path.display());
}

fn find_dm(snap: &Value, provider: &str, model: &str, folder: &str) -> Option<Value> {
    snap["channels"].as_array().unwrap().iter().find(|c| {
        c["kind"] == "dm"
            && c["model"]["provider"] == provider
            && c["model"]["model"] == model
            && c["folder"] == folder
    }).cloned()
}

#[tokio::test]
async fn single_model_automation_runs_in_dm_with_queue_stop_fallback_and_anonymity() {
    let scratch = tempfile::tempdir().unwrap();
    let bin = scratch.path().join("bin");
    let state = scratch.path().join("xdg-state/opencode");
    let data = scratch.path().join("data");
    let project = scratch.path().join("project");
    let home = scratch.path().join("home");
    for dir in [&bin, &state, &data, &project, &home] {
        std::fs::create_dir_all(dir).unwrap();
    }
    write_exec(&bin.join("claude"), CLAUDE_SCRIPT);
    write_exec(&bin.join("codex"), CODEX_OUT_SCRIPT);

    std::env::set_var("PATH", format!("{}:/usr/bin:/bin", bin.display()));
    std::env::set_var("HOME", &home);
    std::env::set_var("XDG_STATE_HOME", scratch.path().join("xdg-state"));
    std::env::set_var("UMBRATIC_STAND_IN", &state);
    std::env::set_var("UMBRATIC_BRIDGE_BIN", env!("CARGO_BIN_EXE_umbratic-engine"));

    let engine = Engine::start(&data, false).unwrap();

    // Wait for provider probe to see claude signed in and codex signed out.
    let mut ready = false;
    for _ in 0..200 {
        let snap = ask(&engine, "snapshot", json!({})).await;
        let providers = snap["providers"].as_array().unwrap();
        let claude_ok = providers
            .iter()
            .any(|p| p["id"] == "claude" && p["installed"] == true && p["signedIn"] == true && !p["models"].as_array().unwrap().is_empty());
        let codex_out = providers.iter().any(|p| p["id"] == "codex" && p["signedIn"] == false);
        if claude_ok && codex_out {
            ready = true;
            break;
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    assert!(ready, "providers did not settle");

    let folder = project.display().to_string();
    let proj = ask(&engine, "projects.create", json!({"name": "general", "folder": folder})).await;
    let channel = ask(&engine, "channels.create", json!({"projectId": proj["id"]})).await["id"]
        .as_str()
        .unwrap()
        .to_owned();
    ask(&engine, "channels.rename", json!({"id": channel, "name": "general"})).await;

    // Have the lead call `schedule_models` and create two automations.
    ask(&engine, "send", json!({"channelId": channel, "body": "Set up automations"})).await;
    for _ in 0..250 {
        let msgs = wait_idle(&engine, &channel).await;
        if msgs.iter().any(|m| m["body"] == "Scheduled all.") {
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    let tool_log = std::fs::read_to_string(state.join("tools")).unwrap_or_default();
    assert!(tool_log.contains("schedule_models") && tool_log.contains("Team"), "schedule_models output missing:\n{tool_log}");
    assert!(tool_log.contains("provider: claude, model: haiku"), "schedule_models missing claude haiku:\n{tool_log}");

    let autos = ask(&engine, "automations.list", json!({})).await;
    let autos = autos.as_array().unwrap();
    let weekly_id = autos.iter().find(|a| a["title"] == "Weekly digest").unwrap()["id"].as_str().unwrap().to_owned();
    let fallback_id = autos.iter().find(|a| a["title"] == "Fallback check").unwrap()["id"].as_str().unwrap().to_owned();
    let channel_msgs_before = ask(&engine, "channels.open", json!({"id": channel})).await["messages"].as_array().unwrap().len();

    // 1. Model automation opens a DM with that seat in the channel's folder and runs exactly one CLI turn there.
    std::fs::remove_file(state.join("calls")).unwrap();
    ask(&engine, "automations.run", json!({"id": weekly_id})).await;

    let mut dm_id = String::new();
    for _ in 0..200 {
        let snap = ask(&engine, "snapshot", json!({})).await;
        if let Some(dm) = find_dm(&snap, "claude", "haiku", &folder) {
            dm_id = dm["id"].as_str().unwrap().to_owned();
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert!(!dm_id.is_empty(), "DM for claude/haiku in channel folder was not created");

    let mut dm_msgs = Vec::new();
    for _ in 0..250 {
        dm_msgs = wait_idle(&engine, &dm_id).await;
        if dm_msgs.iter().any(|m| m["body"] == "Single-model weekly digest ready.") {
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    let calls = std::fs::read_to_string(state.join("calls")).unwrap_or_default();
    let call_lines: Vec<&str> = calls.lines().collect();
    assert_eq!(call_lines.len(), 1, "expected exactly 1 CLI call, got:\n{calls}");
    assert!(call_lines[0].contains("claude") && call_lines[0].contains("--model haiku"), "unexpected call: {}", call_lines[0]);

    // Nothing ran in the team channel.
    let channel_msgs_after = ask(&engine, "channels.open", json!({"id": channel})).await["messages"].as_array().unwrap().len();
    assert_eq!(channel_msgs_after, channel_msgs_before, "team channel must not receive turns for a model automation");

    // DM shows an automation trigger (not a message from the person) and the model's attributed reply.
    assert!(
        dm_msgs.iter().any(|m| m["from"] == "automation" && m["kind"] == "automation" && m["author"].is_null()),
        "missing automation trigger in DM: {dm_msgs:?}"
    );
    let reply = dm_msgs
        .iter()
        .find(|m| m["body"] == "Single-model weekly digest ready.")
        .unwrap_or_else(|| panic!("missing DM reply in {dm_msgs:?}"));
    assert_eq!(reply["from"], "lead");
    assert_eq!(reply["author"]["provider"], "claude");
    assert_eq!(reply["author"]["model"], "haiku");

    let autos_after_dm = ask(&engine, "automations.list", json!({})).await;
    let weekly_after_dm = autos_after_dm.as_array().unwrap().iter().find(|a| a["id"] == weekly_id).unwrap();
    assert_eq!(weekly_after_dm["lastChannelId"], dm_id, "DM run must record lastChannelId");

    // 2. Second firing reuses the same DM and queues while the DM is busy, just like a person's message.
    std::fs::write(state.join("hold_dm"), "1").unwrap();
    let _ = std::fs::remove_file(state.join("calls"));
    ask(&engine, "automations.run", json!({"id": weekly_id})).await;
    wait_file(&state.join("dm_started")).await;
    let replies_before = ask(&engine, "channels.open", json!({"id": dm_id}))
        .await["messages"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|m| m["body"] == "Single-model weekly digest ready.")
        .count();
    ask(&engine, "automations.run", json!({"id": weekly_id})).await;
    let snap_during = ask(&engine, "snapshot", json!({})).await;
    let dm_during = snap_during["channels"].as_array().unwrap().iter().find(|c| c["id"] == dm_id).unwrap();
    let queued = dm_during["queued"].as_array().cloned().unwrap_or_default();
    assert_eq!(queued.len(), 1, "second firing while DM is busy should queue like a person's message: {dm_during:?}");
    std::fs::write(state.join("release_dm"), "go").unwrap();
    let mut replies_after = replies_before;
    for _ in 0..300 {
        let msgs = wait_idle(&engine, &dm_id).await;
        replies_after = msgs.iter().filter(|m| m["body"] == "Single-model weekly digest ready.").count();
        if replies_after == replies_before + 2 {
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert_eq!(replies_after, replies_before + 2, "both first and queued DM automation runs should finish");
    let snap_reused = ask(&engine, "snapshot", json!({})).await;
    let dm_count = snap_reused["channels"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|c| c["kind"] == "dm" && c["model"]["provider"] == "claude" && c["model"]["model"] == "haiku" && c["folder"] == folder)
        .count();
    assert_eq!(dm_count, 1, "subsequent firings must reuse the same DM");

    // 3. Stop on the DM stops the running automation.
    let _ = std::fs::remove_file(state.join("dm_started"));
    let _ = std::fs::remove_file(state.join("release_dm"));
    ask(&engine, "automations.run", json!({"id": weekly_id})).await;
    wait_file(&state.join("dm_started")).await;
    ask(&engine, "stop", json!({"channelId": dm_id})).await;
    let stopped_open = wait_idle(&engine, &dm_id).await;
    let _ = std::fs::remove_file(state.join("hold_dm"));
    assert!(stopped_open.iter().any(|m| m["kind"] == "stopped" || m["body"].as_str().unwrap_or("").contains("Stopped")), "expected stop marker in DM: {stopped_open:?}");

    // 4. Fallback notice: unavailable model falls back to the team in the channel with a name-free lead prompt.
    let _ = std::fs::remove_file(state.join("prompts"));
    ask(&engine, "automations.run", json!({"id": fallback_id})).await;
    let mut msgs = Vec::new();
    for _ in 0..250 {
        msgs = wait_idle(&engine, &channel).await;
        if msgs.iter().any(|m| m["body"] == "Team fallback ran this.") {
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    let notice = msgs
        .iter()
        .find(|m| m["from"] == "automation" && m["kind"] == "message" && m["author"].is_null())
        .unwrap_or_else(|| panic!("missing fallback notice in {msgs:?}"));
    let notice_body = notice["body"].as_str().unwrap_or("");
    assert!(notice_body.contains("isn't signed in") && notice_body.contains("so the team ran this."), "unexpected notice: {notice_body}");

    let fallback_prompt = std::fs::read_to_string(state.join("prompts")).unwrap_or_default().to_lowercase();
    assert!(
        fallback_prompt.contains("the model chosen for this automation isn't available, so the team runs it."),
        "missing name-free fallback note:\n{fallback_prompt}"
    );
    for forbidden in ["claude", "codex", "antigravity", "agy", "grok", "gpt", "haiku", "missing", "anthropic", "openai"] {
        assert!(!fallback_prompt.contains(forbidden), "`{forbidden}` leaked into fallback prompt:\n{fallback_prompt}");
    }
    let autos_after_fallback = ask(&engine, "automations.list", json!({})).await;
    let fallback_after = autos_after_fallback.as_array().unwrap().iter().find(|a| a["id"] == fallback_id).unwrap();
    assert!(fallback_after["lastChannelId"].is_null(), "team fallback must clear lastChannelId: {fallback_after:?}");

    // 5. Missing skill opens its own dedicated DM, posts an error there without touching the other automation's DM, and does not run the CLI.
    ask(&engine, "send", json!({"channelId": channel, "body": "Add bad skill automation"})).await;
    for _ in 0..250 {
        let msgs = wait_idle(&engine, &channel).await;
        if msgs.iter().any(|m| m["body"] == "Scheduled bad skill.") {
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    let autos = ask(&engine, "automations.list", json!({})).await;
    let bad_id = autos.as_array().unwrap().iter().find(|a| a["title"] == "Bad skill run").unwrap()["id"].as_str().unwrap().to_owned();
    std::fs::remove_file(data.join("skills/temp-skill.md")).unwrap();
    let _ = std::fs::remove_file(state.join("calls"));

    ask(&engine, "automations.run", json!({"id": bad_id})).await;
    let autos_after_bad = ask(&engine, "automations.list", json!({})).await;
    let bad_dm_id = autos_after_bad
        .as_array()
        .unwrap()
        .iter()
        .find(|a| a["id"] == bad_id)
        .unwrap()["lastChannelId"]
        .as_str()
        .expect("bad skill automation must record its own dedicated DM")
        .to_owned();
    assert_ne!(bad_dm_id, dm_id, "a second automation must not reuse another automation's DM");
    let bad_dm_msgs = wait_idle(&engine, &bad_dm_id).await;
    assert!(
        bad_dm_msgs.iter().any(|m| m["kind"] == "error" && m["from"] == "automation" && m["body"].as_str().unwrap_or("").contains("temp-skill")),
        "expected missing skill error in its own DM: {bad_dm_msgs:?}"
    );
    let weekly_dm_msgs = wait_idle(&engine, &dm_id).await;
    assert!(
        !weekly_dm_msgs.iter().any(|m| m["body"].as_str().unwrap_or("").contains("temp-skill")),
        "another automation's DM must stay clean: {weekly_dm_msgs:?}"
    );
    assert!(!state.join("calls").exists(), "CLI must not run when a skill is missing");
}
