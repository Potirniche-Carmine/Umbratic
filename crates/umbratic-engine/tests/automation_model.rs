//! End-to-end tests for single-model automations with stand-in CLIs:
//! - an automation pinned to a signed-in model runs exactly one turn of that CLI (no lead or worker turns),
//!   and its reply is posted with that model's attribution (`from: "lead"` + `author` with provider & model);
//! - a missing skill posts an error in the channel and does not run the CLI;
//! - an unavailable model falls back to the team with a name-free lead prompt and posts a quiet notice in the channel;
//! - a model automation arriving while the channel is busy waits until idle and advances its schedule only once;
//! - a team automation arriving during a model run goes to the lead afterwards, not to the model run.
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
  *'(in #general): Set up automations'*)
    tool schedule_models '{}'
    tool schedule '{"title":"Weekly digest","prompt":"Summarize what shipped.","schedule":{"kind":"daily","time":"09:00"},"model":{"provider":"claude","model":"haiku"}}'
    tool schedule '{"title":"Fallback check","prompt":"Run with the team instead.","schedule":{"kind":"daily","time":"10:00"},"model":{"provider":"codex","model":"gpt-missing"}}'
    tool schedule '{"title":"Team followup","prompt":"Team handles this.","schedule":{"kind":"daily","time":"11:00"}}'
    reply="Scheduled all." ;;
  *'(in #general): Slow lead turn'*)
    : > "$UMBRATIC_STAND_IN/lead_started"
    while [ ! -e "$UMBRATIC_STAND_IN/release_lead" ]; do sleep 0.02; done
    reply="Slow lead done." ;;
  *'(in #general): Add bad skill automation'*)
    tool save_skill '{"name":"temp-skill","description":"Temporary","body":"Do the temp steps."}'
    tool schedule '{"title":"Bad skill run","prompt":"Try with a missing skill.","schedule":{"kind":"daily","time":"12:00"},"skills":["temp-skill"],"model":{"provider":"claude","model":"haiku"}}'
    reply="Scheduled bad skill." ;;
  *"Automation 'Weekly digest'"*)
    if [ -e "$UMBRATIC_STAND_IN/hold_model" ]; then
      : > "$UMBRATIC_STAND_IN/model_started"
      while [ ! -e "$UMBRATIC_STAND_IN/release_model" ]; do sleep 0.02; done
    fi
    reply="Single-model weekly digest ready." ;;
  *"Automation 'Fallback check'"*) reply="Team fallback ran this." ;;
  *"Automation 'Team followup'"*) reply="Lead handled team followup." ;;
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
    for _ in 0..300 {
        let snap = ask(engine, "snapshot", json!({})).await;
        let working = snap["channels"]
            .as_array()
            .unwrap()
            .iter()
            .find(|c| c["id"] == channel)
            .and_then(|c| c["working"].as_bool())
            .unwrap_or(false);
        let msgs = ask(engine, "channels.open", json!({"id": channel})).await["messages"].as_array().cloned().unwrap();
        if !working {
            return msgs;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    panic!("channel {channel} stayed working");
}

async fn wait_file(path: &Path) {
    for _ in 0..250 {
        if path.exists() {
            return;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    panic!("timed out waiting for {}", path.display());
}

#[tokio::test]
async fn single_model_automation_lifecycle_anonymity_and_queueing() {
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

    let channel = ask(&engine, "channels.create", json!({"name": "general", "folder": project.display().to_string()})).await["id"]
        .as_str()
        .unwrap()
        .to_owned();

    // Have the lead call `schedule_models` and create three automations.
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
    let team_id = autos.iter().find(|a| a["title"] == "Team followup").unwrap()["id"].as_str().unwrap().to_owned();

    // Clear recorded CLI calls before running the single-model automation.
    std::fs::remove_file(state.join("calls")).unwrap();

    // 1. Single-model automation runs exactly one turn of the chosen CLI, with that model's attribution.
    ask(&engine, "automations.run", json!({"id": weekly_id})).await;
    let mut msgs = Vec::new();
    for _ in 0..250 {
        msgs = wait_idle(&engine, &channel).await;
        if msgs.iter().any(|m| m["body"] == "Single-model weekly digest ready.") {
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    let calls = std::fs::read_to_string(state.join("calls")).unwrap_or_default();
    let call_lines: Vec<&str> = calls.lines().collect();
    assert_eq!(call_lines.len(), 1, "expected exactly 1 CLI call, got:\n{calls}");
    assert!(call_lines[0].contains("claude") && call_lines[0].contains("--model haiku"), "unexpected call: {}", call_lines[0]);
    let reply = msgs
        .iter()
        .find(|m| m["body"] == "Single-model weekly digest ready.")
        .unwrap_or_else(|| panic!("missing single-model reply in {msgs:?}"));
    assert_eq!(reply["from"], "lead", "reply must use a different sender than automation trigger");
    assert_eq!(reply["author"]["provider"], "claude");
    assert_eq!(reply["author"]["model"], "haiku");

    // 2. Fallback notice: unavailable model falls back to the team, posts a quiet notice line in the channel,
    //    and gives the lead a name-free fallback note.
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

    // 3. Busy channel: a model automation arriving while the lead is busy waits until the lead ends, then runs.
    let weekly_before = ask(&engine, "automations.list", json!({}))
        .await
        .as_array()
        .unwrap()
        .iter()
        .find(|a| a["id"] == weekly_id)
        .unwrap()["nextRun"]
        .as_i64()
        .unwrap();
    ask(&engine, "send", json!({"channelId": channel, "body": "Slow lead turn"})).await;
    wait_file(&state.join("lead_started")).await;
    let replies_before = ask(&engine, "channels.open", json!({"id": channel}))
        .await["messages"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|m| m["body"] == "Single-model weekly digest ready.")
        .count();
    ask(&engine, "automations.run", json!({"id": weekly_id})).await;
    // While the lead is still busy, the model automation must NOT have run yet or changed its schedule.
    let weekly_during = ask(&engine, "automations.list", json!({}))
        .await
        .as_array()
        .unwrap()
        .iter()
        .find(|a| a["id"] == weekly_id)
        .unwrap()["nextRun"]
        .as_i64()
        .unwrap();
    assert_eq!(weekly_during, weekly_before, "schedule must not advance while waiting on busy channel");
    std::fs::write(state.join("release_lead"), "go").unwrap();
    let mut replies_after = replies_before;
    for _ in 0..300 {
        let msgs = wait_idle(&engine, &channel).await;
        replies_after = msgs.iter().filter(|m| m["body"] == "Single-model weekly digest ready.").count();
        if replies_after == replies_before + 1 {
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert_eq!(replies_after, replies_before + 1, "queued model automation should run once after lead finishes");

    // 4. Isolation: a team automation arriving during a model automation run goes to the lead afterwards,
    //    never into the model automation's turn.
    std::fs::write(state.join("hold_model"), "1").unwrap();
    let _ = std::fs::remove_file(state.join("calls"));
    let _ = std::fs::remove_file(state.join("prompts"));
    ask(&engine, "automations.run", json!({"id": weekly_id})).await;
    wait_file(&state.join("model_started")).await;
    ask(&engine, "automations.run", json!({"id": team_id})).await;
    std::fs::write(state.join("release_model"), "go").unwrap();
    let mut msgs = Vec::new();
    for _ in 0..300 {
        msgs = wait_idle(&engine, &channel).await;
        if msgs.iter().any(|m| m["body"] == "Lead handled team followup.") {
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert!(msgs.iter().any(|m| m["body"] == "Lead handled team followup."), "team automation should run on the lead after model run finishes");
    let calls_during_isolation = std::fs::read_to_string(state.join("calls")).unwrap_or_default();
    let call_lines: Vec<&str> = calls_during_isolation.lines().collect();
    assert_eq!(call_lines.len(), 2, "expected 1 model call then 1 lead call, got:\n{calls_during_isolation}");
    assert!(call_lines[0].contains("--model haiku"), "first call must be the model automation: {}", call_lines[0]);
    assert!(!call_lines[1].contains("--model haiku"), "second call must be the lead handling the team automation: {}", call_lines[1]);

    // 5. Missing skill refuses to run and posts an error in the channel without invoking any CLI.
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
    let skill_path = data.join("skills/temp-skill.md");
    std::fs::remove_file(&skill_path).unwrap();
    let _ = std::fs::remove_file(state.join("calls"));

    ask(&engine, "automations.run", json!({"id": bad_id})).await;
    let msgs = wait_idle(&engine, &channel).await;
    assert!(
        msgs.iter().any(|m| m["kind"] == "error" && m["from"] == "automation" && m["body"].as_str().unwrap_or("").contains("temp-skill")),
        "expected missing skill error in {msgs:?}"
    );
    assert!(!state.join("calls").exists(), "CLI must not run when a skill is missing");
}
