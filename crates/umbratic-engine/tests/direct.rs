//! End-to-end integration tests for Direct mode with stand-in CLIs: a blank session on every model switch, the chat's
//! summary only when asked for (`/context`, or `bringChatOnSwitch`), the bounded cross-provider handoff teams keep,
//! fast topic-continuity checks, and `workstreams.newSession` boundary clearing.
#![cfg(unix)]

use std::os::unix::fs::PermissionsExt;
use std::path::Path;
use std::process::Command;
use std::sync::Arc;
use std::time::Duration;

use serde_json::{json, Value};
use umbratic_engine::engine::Engine;

const BRAIN: &str = r#"
last_line=$(printf '%s\n' "$prompt" | tail -n 1)
case "$last_line" in
  *'Direct edit with worker mention'*)
    printf '%s\n' 'direct mode edit' > direct_file.txt
    reply='Starting directly.\n\n@worker-1 This handle line must be ignored in Direct mode.\n\n@You Direct edit complete.' ;;
  *'Please analyze login timeout retry behavior in auth'*)
    reply='Found missing retry backoff in auth login handler.' ;;
  *'Implement the backoff fix for the login timeout'*)
    printf '%s\n' 'backoff = 250' > fix.txt
    reply='Codex applied the backoff fix in fix.txt.' ;;
  *'Summarize the backoff fix applied to login timeout'*)
    reply='Summarized both the auth analysis and backoff fix.' ;;
  *'Document unit test notes for the login timeout'*)
    reply='Documented unit test cases for login timeout recovery.' ;;
  *'Ask question about database migration target'*)
    reply='We need your decision.\n\nQUESTION: Which database engine should we target?\n- Postgres (recommended): reliable multi-user concurrency\n- SQLite: single-file embedded storage' ;;
  *'Configure nginx reverse proxy compression headers instead'*)
    reply='Understood, configuring nginx compression headers while keeping database open.' ;;
  *'New topic: adjust dark palette contrast tokens'*)
    reply='Adjusted dark palette contrast tokens.' ;;
  *'Unrelated: configure postgresql vacuum retention schedule'*)
    reply='Configured postgresql vacuum schedule.' ;;
  *'New topic: draft keyboard shortcut release notes'*)
    reply='Drafted keyboard shortcut release notes.' ;;
  *'Debug memory leak inside image decoder buffer'*)
    reply='Inspected image decoder buffer allocation.' ;;
  *'Build a standalone markdown formatter crate from scratch'*)
    reply='Created standalone markdown formatter.' ;;
  *'Hold the gate open for the reviewer'*)
    : > "$UMBRATIC_STAND_IN/gate.started"
    while [ ! -f "$UMBRATIC_STAND_IN/gate.go" ]; do sleep 0.05; done
    reply='Gate closed.' ;;
  *)
    reply='@You Handled cleanly.' ;;
esac
"#;

const CLAUDE_STAND_IN: &str = r#"#!/bin/sh
case "$1" in
  --version) echo "9.9.9 (stand-in)"; exit 0 ;;
  auth) echo '{"loggedIn": true, "authMethod": "claude.ai", "apiProvider": "firstParty", "email": "ada@example.com", "subscriptionType": "max"}'; exit 0 ;;
  plugin) echo '{"installed":[],"available":[]}'; exit 0 ;;
  mcp)
    case "$*" in
      *--json*) echo '[]' ;;
      *) echo 'No MCP servers configured.' ;;
    esac
    exit 0 ;;
esac
case "$*" in *--no-session-persistence*)
  echo '{"type":"system","subtype":"init","session_id":"asked"}'
  while read -r line; do
    case "$line" in

      *get_usage*) echo '{"type":"control_response","response":{"subtype":"success","request_id":"limits","response":{"subscription_type":"max","rate_limits_available":false}}}' ;;

      *initialize*) echo '{"type":"control_response","response":{"subtype":"success","request_id":"models","response":{"models":[{"value":"default","resolvedModel":"claude-opus-5-5","displayName":"Default (recommended)","description":"Use the default model (currently Opus 5.5) · $4/$20 per Mtok","supportsEffort":true,"supportedEffortLevels":["low","medium","high","xhigh","max"]},{"value":"opus","resolvedModel":"claude-opus-5-5","displayName":"Opus","description":"Opus 5.5 · Best for everyday, complex tasks · $4/$20 per Mtok","supportsEffort":true,"supportedEffortLevels":["low","medium","high","xhigh","max"]},{"value":"fable","resolvedModel":"claude-fable-5-2","displayName":"Fable","description":"Fable 5.2 · Most capable for your hardest and longest-running tasks","supportsEffort":true,"supportedEffortLevels":["low","medium","high","xhigh","max"]},{"value":"sonnet","resolvedModel":"claude-sonnet-5-5","displayName":"Sonnet","description":"Sonnet 5.5 · Efficient for routine tasks · $2/$10 per Mtok","supportsEffort":true,"supportedEffortLevels":["low","medium","high","xhigh","max"]},{"value":"haiku","resolvedModel":"claude-haiku-5-5","displayName":"Haiku","description":"Haiku 5.5 · Fastest for quick answers","supportsEffort":true,"supportedEffortLevels":["low","medium","high","xhigh","max"]}]}}}' ;;

    esac
  done
  exit 0 ;;
esac
streamed=; case "$*" in *--input-format*) streamed=1 ;; esac
echo "claude $*" >> "$UMBRATIC_STAND_IN/calls.log"
session="claude-$$"
resumed=0
model=
while [ $# -gt 0 ]; do
  if [ "$1" = --resume ]; then
    session=$2
    resumed=1
  fi
  if [ "$1" = --model ]; then model=$2; fi
  shift
done
if [ -n "$streamed" ]; then
  # Written to as it runs, it is given its prompt as one line of JSON, and more lines after it.
  IFS= read -r line
  prompt=$(printf '%s\n' "$line" | awk '{ bs = "\\"; s = substr($0, index($0, "\"text\":\"") + 8); gsub(/\\\\/, "\001", s); gsub(/\\"/, "\002", s); sub(/".*/, "", s); gsub(/\\n/, "\n", s); gsub(/\\t/, "\t", s); gsub(/\002/, "\"", s); n = split(s, part, "\001"); s = part[1]; for (i = 2; i <= n; i++) s = s bs part[i]; printf "%s", s }')
else
  prompt=$(cat)
fi
if [ "$resumed" = 1 ] && [ -f "$UMBRATIC_STAND_IN/fail-resume" ]; then
  echo "No conversation found with session ID: $session" >&2
  exit 1
fi
printf '<<<TURN:claude:%s:%s:%s>>>\n%s\n<<<END>>>\n' "$resumed" "$session" "$model" "$prompt" >> "$UMBRATIC_STAND_IN/turns.log"
. "$UMBRATIC_STAND_IN/brain"
printf '{"type":"system","subtype":"init","session_id":"%s"}\n' "$session"
printf '{"type":"assistant","message":{"content":[{"type":"text","text":"%s"}]}}\n' "$reply"
printf '{"type":"result","subtype":"success","is_error":false,"result":"%s","session_id":"%s"}\n' "$reply" "$session"
"#;

const CODEX_STAND_IN: &str = r#"#!/bin/sh
case "$1" in
  plugin|mcp) echo '[]'; exit 0 ;;
  --version) echo "codex-cli 9.9.9"; exit 0 ;;
  login) echo "Logged in using ChatGPT" >&2; exit 0 ;;
  debug) echo '{"models":[{"slug":"gpt-stand-in","display_name":"GPT Stand-in","visibility":"list","supported_reasoning_levels":[{"effort":"low"},{"effort":"high"}]}]}'; exit 0 ;;
  app-server) exit 0 ;;
esac
echo "codex $*" >> "$UMBRATIC_STAND_IN/calls.log"
session="codex-$$"
resumed=0
model=
while [ $# -gt 0 ]; do
  if [ "$1" = resume ]; then
    session=$2
    resumed=1
  fi
  if [ "$1" = --model ]; then model=$2; fi
  shift
done
prompt=$(cat)
printf '<<<TURN:codex:%s:%s:%s>>>\n%s\n<<<END>>>\n' "$resumed" "$session" "$model" "$prompt" >> "$UMBRATIC_STAND_IN/turns.log"
. "$UMBRATIC_STAND_IN/brain"
printf '{"type":"thread.started","thread_id":"%s"}\n' "$session"
printf '{"type":"turn.started"}\n'
printf '{"type":"item.completed","item":{"id":"item_1","type":"agent_message","text":"%s"}}\n' "$reply"
printf '{"type":"turn.completed","usage":{"input_tokens":10,"output_tokens":5}}\n'
"#;

#[derive(Debug, Clone)]
struct RecordedTurn {
    provider: String,
    resumed: bool,
    session: String,
    model: String,
    prompt: String,
}

fn read_turns(state_dir: &Path) -> Vec<RecordedTurn> {
    let raw = std::fs::read_to_string(state_dir.join("turns.log")).unwrap_or_default();
    let mut out = Vec::new();
    let mut rest = raw.as_str();
    while let Some(start) = rest.find("<<<TURN:") {
        let after_start = &rest[start + 8..];
        let Some(header_end) = after_start.find(">>>\n") else { break };
        let header = &after_start[..header_end];
        let body_start = &after_start[header_end + 4..];
        let Some(end) = body_start.find("\n<<<END>>>") else { break };
        let mut parts = header.splitn(4, ':');
        let provider = parts.next().unwrap_or("").to_owned();
        let resumed = parts.next() == Some("1");
        let session = parts.next().unwrap_or("").to_owned();
        let model = parts.next().unwrap_or("").to_owned();
        let prompt = body_start[..end].to_owned();
        out.push(RecordedTurn { provider, resumed, session, model, prompt });
        rest = &body_start[end + 10..];
    }
    out
}

fn git(dir: &Path, args: &[&str]) -> String {
    let out = Command::new("git").args(args).current_dir(dir).output().expect("git should run");
    assert!(
        out.status.success(),
        "git {:?} in {} failed:\nstdout: {}\nstderr: {}",
        args,
        dir.display(),
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8_lossy(&out.stdout).trim().to_owned()
}

async fn ask(engine: &Arc<Engine>, method: &str, params: Value) -> Value {
    engine.call(method, &params).await.unwrap_or_else(|error| panic!("{method}: {error}"))
}

async fn wait_workstream_idle(engine: &Arc<Engine>, ws_id: &str) -> Value {
    for _ in 0..400 {
        tokio::time::sleep(Duration::from_millis(40)).await;
        let snap = ask(engine, "snapshot", json!({})).await;
        if let Some(ws) = snap["workstreams"].as_array().and_then(|list| list.iter().find(|w| w["id"] == ws_id)) {
            if ws["working"] == false {
                return ws.clone();
            }
        }
    }
    panic!("workstream {ws_id} never became idle");
}

async fn run_prompt(engine: &Arc<Engine>, ws_id: &str, body: &str) -> Value {
    ask(engine, "send", json!({"workstreamId": ws_id, "body": body})).await;
    wait_workstream_idle(engine, ws_id).await
}

async fn create_ws(engine: &Arc<Engine>, folder_id: &str, name: &str) -> String {
    ask(engine, "workstreams.create", json!({"folderId": folder_id, "name": name}))
        .await["id"]
        .as_str()
        .unwrap()
        .to_owned()
}

fn seat(provider: &str, model: &str) -> Value {
    json!({"provider": provider, "model": model, "effort": "default"})
}

/// Puts a Direct workstream's one agent on a model, at an effort, and answers the workstream as it is then.
async fn direct_on(engine: &Arc<Engine>, ws_id: &str, provider: &str, model: &str, effort: &str) -> Value {
    let lead = json!({"provider": provider, "model": model, "effort": effort});
    ask(engine, "workstreams.setTeam", json!({"id": ws_id, "team": {"lead": lead, "workers": [], "reviewer": null, "access": "auto", "auto": null, "mode": "direct"}})).await
}

/// A new Direct workstream on Claude's Opus.
async fn create_direct(engine: &Arc<Engine>, folder_id: &str, name: &str) -> String {
    let ws_id = create_ws(engine, folder_id, name).await;
    direct_on(engine, &ws_id, "claude", "opus", "default").await;
    ws_id
}

/// Sends a message and answers the turn its CLI ran for it, once the workstream is idle again.
async fn turn(engine: &Arc<Engine>, state: &Path, ws_id: &str, body: &str) -> RecordedTurn {
    run_prompt(engine, ws_id, body).await;
    read_turns(state).last().expect("a turn was run").clone()
}

/// Whether a turn's prompt carries the summary of the chat, in either of its forms.
fn carries_summary(turn: &RecordedTurn) -> bool {
    turn.prompt.contains("Context handoff from earlier in this workstream") || turn.prompt.contains("Updates from another model while your session was paused")
}

const ANALYZE: &str = "Please analyze login timeout retry behavior in auth";
const ANALYZED: &str = "Found missing retry backoff in auth login handler.";
const IMPLEMENT: &str = "Implement the backoff fix for the login timeout";
const IMPLEMENTED: &str = "Codex applied the backoff fix in fix.txt.";
const SUMMARIZE: &str = "Summarize the backoff fix applied to login timeout";
const DOCUMENT: &str = "Document unit test notes for the login timeout";

/// Another model starts blank: another CLI, another model of the same CLI, and a model that was used earlier. Another
/// effort alone goes on in the same session.
async fn a_model_switch_starts_blank(engine: &Arc<Engine>, folder_id: &str, state: &Path) {
    let ws = create_ws(engine, folder_id, "Blank").await;
    direct_on(engine, &ws, "claude", "default", "default").await;
    let first = turn(engine, state, &ws, ANALYZE).await;
    assert_eq!((first.provider.as_str(), first.resumed), ("claude", false));

    // A seat left on its CLI's default model is on the first one listed: naming it, or another effort, is no switch.
    let named = direct_on(engine, &ws, "claude", "opus", "high").await;
    assert_eq!(named["context"]["hasSession"], true);
    let same = turn(engine, state, &ws, "Carry on with the analysis").await;
    assert!(same.resumed);
    assert_eq!(same.session, first.session);

    // Another CLI.
    let on_codex = direct_on(engine, &ws, "codex", "gpt-stand-in", "low").await;
    assert_eq!(on_codex["context"]["hasSession"], false);
    let codex = turn(engine, state, &ws, IMPLEMENT).await;
    assert_eq!((codex.provider.as_str(), codex.resumed), ("codex", false));
    assert!(!carries_summary(&codex));
    assert!(!codex.prompt.contains(ANALYZED));

    // Another effort alone keeps the session.
    let effort = direct_on(engine, &ws, "codex", "gpt-stand-in", "high").await;
    assert_eq!(effort["context"]["hasSession"], true);
    let kept = turn(engine, state, &ws, "Tighten the backoff a little").await;
    assert!(kept.resumed);
    assert_eq!(kept.session, codex.session);
    assert!(!carries_summary(&kept));

    // A model that was used earlier starts anew too: no note of what happened while it was away.
    let back = direct_on(engine, &ws, "claude", "opus", "high").await;
    assert_eq!(back["context"]["hasSession"], false);
    let again = turn(engine, state, &ws, SUMMARIZE).await;
    assert_eq!((again.provider.as_str(), again.resumed), ("claude", false));
    assert_ne!(again.session, first.session);
    assert!(!carries_summary(&again));
    assert!(!again.prompt.contains(IMPLEMENTED));

    // Another model of the same CLI.
    let fable = direct_on(engine, &ws, "claude", "fable", "high").await;
    assert_eq!(fable["context"]["hasSession"], false);
    let other = turn(engine, state, &ws, DOCUMENT).await;
    assert_eq!((other.provider.as_str(), other.model.as_str(), other.resumed), ("claude", "fable", false));
    assert_ne!(other.session, again.session);
    assert!(!carries_summary(&other));

    // An explicit new topic right after a switch needs no check: the session is new either way, and the chat stays.
    direct_on(engine, &ws, "codex", "gpt-stand-in", "high").await;
    let shifted = turn(engine, state, &ws, "New topic: adjust dark palette contrast tokens").await;
    assert_eq!((shifted.provider.as_str(), shifted.resumed), ("codex", false));
    assert!(!carries_summary(&shifted));
    let brought = turn(engine, state, &ws, "/context and now pick the thread up again").await;
    assert!(brought.prompt.contains("Context handoff from earlier in this workstream"));
    assert!(brought.prompt.contains(ANALYZE), "the chat from before the switch is still there to bring, from its first request on");
    assert!(brought.prompt.contains("Documented unit test cases for login timeout recovery."));
    assert!(!brought.prompt.contains("Adjusted dark palette contrast tokens."));
}

/// Put on another model and back with nothing sent there, a Direct agent goes on in its session: the sessions are
/// dropped by the first message another model gets.
async fn a_switch_back_before_a_message_goes_on(engine: &Arc<Engine>, folder_id: &str, state: &Path) {
    let ws = create_direct(engine, folder_id, "Back").await;
    let first = turn(engine, state, &ws, ANALYZE).await;
    assert_eq!((first.provider.as_str(), first.resumed), ("claude", false));

    // On another CLI, then on another model of its own: neither has a session, and its own is not offered there.
    let on_codex = direct_on(engine, &ws, "codex", "gpt-stand-in", "low").await;
    assert_eq!(on_codex["context"]["hasSession"], false);
    let on_fable = direct_on(engine, &ws, "claude", "fable", "default").await;
    assert_eq!(on_fable["context"]["hasSession"], false);
    let refused = engine.call("workstreams.compact", &json!({"id": ws})).await.unwrap_err();
    assert_eq!(refused, "There is no active lead session to compact yet.");

    // Back on the model it left, at another effort: the session is there, and the next message goes on in it.
    let back = direct_on(engine, &ws, "claude", "opus", "high").await;
    assert_eq!(back["context"]["hasSession"], true);
    let same = turn(engine, state, &ws, "Carry on with the analysis").await;
    assert_eq!((same.model.as_str(), same.resumed), ("opus", true));
    assert_eq!(same.session, first.session);
    assert!(!carries_summary(&same));

    // Through two models to a third, with a message only there: that message starts blank.
    direct_on(engine, &ws, "claude", "fable", "default").await;
    direct_on(engine, &ws, "codex", "gpt-stand-in", "low").await;
    let codex = turn(engine, state, &ws, IMPLEMENT).await;
    assert_eq!((codex.provider.as_str(), codex.resumed), ("codex", false));
    assert!(!carries_summary(&codex));

    // And the model it left starts blank too, once another one was written to.
    let again = direct_on(engine, &ws, "claude", "opus", "high").await;
    assert_eq!(again["context"]["hasSession"], false);
    let anew = turn(engine, state, &ws, SUMMARIZE).await;
    assert_eq!((anew.provider.as_str(), anew.resumed), ("claude", false));
    assert_ne!(anew.session, first.session);
}

/// With `bringChatOnSwitch` on, the first message after a switch carries the summary, and only that one.
async fn the_setting_brings_the_chat_on_a_switch(engine: &Arc<Engine>, folder_id: &str, state: &Path) {
    let ws = create_direct(engine, folder_id, "Setting").await;
    turn(engine, state, &ws, ANALYZE).await;
    let settings = ask(engine, "settings.set", json!({"bringChatOnSwitch": true})).await;
    assert_eq!(settings["bringChatOnSwitch"], true);

    direct_on(engine, &ws, "codex", "gpt-stand-in", "default").await;
    let first = turn(engine, state, &ws, IMPLEMENT).await;
    assert_eq!((first.provider.as_str(), first.resumed), ("codex", false));
    assert!(first.prompt.contains("Context handoff from earlier in this workstream"));
    assert!(first.prompt.contains(ANALYZED));
    assert!(first.prompt.ends_with(IMPLEMENT));
    assert!(first.prompt.len() < 7_000);

    let second = turn(engine, state, &ws, SUMMARIZE).await;
    assert!(second.resumed);
    assert!(!carries_summary(&second));

    // Going back to a model used earlier is a switch like any other: the whole summary, not a note of what was missed.
    direct_on(engine, &ws, "claude", "opus", "default").await;
    let back = turn(engine, state, &ws, DOCUMENT).await;
    assert_eq!((back.provider.as_str(), back.resumed), ("claude", false));
    assert!(back.prompt.contains("Context handoff from earlier in this workstream"));
    assert!(back.prompt.contains(IMPLEMENTED));
    assert!(!back.prompt.contains("Updates from another model"));

    ask(engine, "settings.set", json!({"bringChatOnSwitch": false})).await;
}

/// A message that opens with `/context` carries the summary of the chat from before the switch, and the agent reads
/// it without the command.
async fn context_command_brings_the_chat(engine: &Arc<Engine>, folder_id: &str, state: &Path) {
    let ws = create_direct(engine, folder_id, "Context").await;
    turn(engine, state, &ws, ANALYZE).await;
    direct_on(engine, &ws, "codex", "gpt-stand-in", "default").await;
    let blank = turn(engine, state, &ws, IMPLEMENT).await;
    assert!(!carries_summary(&blank));

    // Asked for some messages in: what the session has seen itself is left out.
    let asked = turn(engine, state, &ws, &format!("/context {SUMMARIZE}")).await;
    assert!(asked.resumed);
    assert_eq!(asked.session, blank.session);
    assert!(asked.prompt.contains("Context handoff from earlier in this workstream"));
    assert!(asked.prompt.contains(ANALYZED));
    assert!(!asked.prompt.contains(IMPLEMENTED));
    assert!(!asked.prompt.contains("/context"));
    assert!(asked.prompt.ends_with(SUMMARIZE));
    let opened = ask(engine, "workstreams.open", json!({"id": ws})).await;
    let messages = opened["messages"].as_array().unwrap();
    assert_eq!(messages[messages.len() - 2]["body"], format!("/context {SUMMARIZE}"), "the chat keeps the message as it was written");
    assert_eq!(messages[messages.len() - 1]["body"], "Summarized both the auth analysis and backoff fix.");

    let plain = turn(engine, state, &ws, DOCUMENT).await;
    assert!(!carries_summary(&plain));

    // As the first message after a switch it brings all of the chat so far.
    direct_on(engine, &ws, "claude", "opus", "default").await;
    let first = turn(engine, state, &ws, &format!("/context\n{DOCUMENT}")).await;
    assert_eq!((first.provider.as_str(), first.resumed), ("claude", false));
    assert!(first.prompt.contains(IMPLEMENTED));
    assert!(first.prompt.ends_with(&format!("---\n\n{DOCUMENT}")), "the command is off the message, whatever the summary quotes");

    // On its own it brings the summary with nothing after it.
    let alone = turn(engine, state, &ws, "/context").await;
    assert!(alone.resumed);
    assert!(alone.prompt.contains("Context handoff from earlier in this workstream"));
    assert!(alone.prompt.contains(IMPLEMENTED));
    assert!(!alone.prompt.trim_end().ends_with("---") && !alone.prompt.trim_end().ends_with("/context"));

    // With no chat to bring, the agent reads the message without the command, and the command alone as it is.
    let empty = create_direct(engine, folder_id, "NoChat").await;
    let nothing = turn(engine, state, &empty, "/context").await;
    assert!(nothing.prompt.ends_with("/context"));
    let fresh = create_direct(engine, folder_id, "NoChatYet").await;
    let said = turn(engine, state, &fresh, "/context hello there").await;
    assert!(said.prompt.ends_with("hello there"));
    assert!(!said.prompt.contains("/context"));
    assert!(!carries_summary(&said));
}

/// Written while the agent works, `/context` brings the summary with the agent's next turn.
async fn context_command_is_read_while_the_agent_works(engine: &Arc<Engine>, folder_id: &str, state: &Path) {
    let ws = create_direct(engine, folder_id, "Working").await;
    turn(engine, state, &ws, ANALYZE).await;
    direct_on(engine, &ws, "codex", "gpt-stand-in", "default").await;

    ask(engine, "send", json!({"workstreamId": ws, "body": "Hold the gate open for the reviewer"})).await;
    for _ in 0..400 {
        if state.join("gate.started").exists() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    assert!(state.join("gate.started").exists(), "the gated turn started");
    ask(engine, "send", json!({"workstreamId": ws, "body": format!("/context {SUMMARIZE}")})).await;
    std::fs::write(state.join("gate.go"), "").unwrap();
    wait_workstream_idle(engine, &ws).await;

    let turns = read_turns(state);
    let (gated, followup) = (&turns[turns.len() - 2], &turns[turns.len() - 1]);
    assert_eq!((gated.provider.as_str(), gated.resumed), ("codex", false));
    assert!(!carries_summary(gated));
    assert!(followup.resumed);
    assert_eq!(followup.session, gated.session);
    assert!(followup.prompt.contains("Context handoff from earlier in this workstream"));
    assert!(followup.prompt.contains(ANALYZED));
    assert!(!followup.prompt.contains("Gate closed."));
    assert!(!followup.prompt.contains("/context"));
    assert!(followup.prompt.ends_with(&format!("While the team was working, the person wrote:\n\n{SUMMARIZE}")));
}

/// A session its CLI can no longer continue restarts without the chat, and `/context` brings the chat back.
async fn context_command_brings_the_chat_back_after_a_failed_resume(engine: &Arc<Engine>, folder_id: &str, state: &Path) {
    let ws = create_direct(engine, folder_id, "Resume").await;
    let first = turn(engine, state, &ws, ANALYZE).await;
    let second = turn(engine, state, &ws, "Carry on with the analysis").await;
    assert!(second.resumed);

    std::fs::write(state.join("fail-resume"), "").unwrap();
    let restarted = turn(engine, state, &ws, DOCUMENT).await;
    std::fs::remove_file(state.join("fail-resume")).unwrap();
    assert_eq!((restarted.provider.as_str(), restarted.resumed), ("claude", false));
    assert_ne!(restarted.session, first.session);
    assert!(!carries_summary(&restarted));
    assert!(!restarted.prompt.contains(ANALYZED));

    let back = turn(engine, state, &ws, &format!("/context {SUMMARIZE}")).await;
    assert!(back.resumed);
    assert_eq!(back.session, restarted.session);
    assert!(back.prompt.contains("Context handoff from earlier in this workstream"));
    assert!(back.prompt.contains(ANALYZED));
    assert!(!back.prompt.contains("Documented unit test cases"));
    assert!(!back.prompt.contains("/context"));
}

/// A team whose lead changes CLI carries the summary on its own, and the note of what its paused session missed, as
/// before. `/context` is words like any other to it.
async fn a_team_keeps_its_handoff(engine: &Arc<Engine>, folder_id: &str, state: &Path) {
    let ws = create_ws(engine, folder_id, "TeamHandoff").await;
    let team = |lead: Value| json!({"lead": lead, "workers": [seat("claude", "opus")], "reviewer": null, "access": "auto", "auto": null, "mode": "custom"});
    ask(engine, "workstreams.setTeam", json!({"id": ws, "team": team(seat("claude", "opus"))})).await;
    let first = turn(engine, state, &ws, ANALYZE).await;
    assert_eq!((first.provider.as_str(), first.resumed), ("claude", false));

    let on_codex = ask(engine, "workstreams.setTeam", json!({"id": ws, "team": team(seat("codex", "gpt-stand-in"))})).await;
    assert_eq!(on_codex["context"]["hasSession"], false);
    let codex = turn(engine, state, &ws, IMPLEMENT).await;
    assert_eq!((codex.provider.as_str(), codex.resumed), ("codex", false));
    assert!(codex.prompt.contains("Context handoff from earlier in this workstream"));
    assert!(codex.prompt.contains(ANALYZED));

    let back = ask(engine, "workstreams.setTeam", json!({"id": ws, "team": team(seat("claude", "opus"))})).await;
    assert_eq!(back["context"]["hasSession"], true);
    let claude = turn(engine, state, &ws, SUMMARIZE).await;
    assert!(claude.resumed);
    assert_eq!(claude.session, first.session);
    assert!(claude.prompt.contains("Updates from another model while your session was paused"));
    assert!(claude.prompt.contains(IMPLEMENTED));
    assert!(!claude.prompt.contains(ANALYZE));

    // Another model of the same CLI goes on in the lead's session.
    ask(engine, "workstreams.setTeam", json!({"id": ws, "team": team(seat("claude", "fable"))})).await;
    let fable = turn(engine, state, &ws, DOCUMENT).await;
    assert_eq!((fable.model.as_str(), fable.resumed), ("fable", true));
    assert_eq!(fable.session, first.session);
    assert!(!carries_summary(&fable));

    let words = turn(engine, state, &ws, "/context of the login timeout tests").await;
    assert!(words.prompt.ends_with("/context of the login timeout tests"));
    assert!(!carries_summary(&words));
}


#[tokio::test(flavor = "multi_thread")]
async fn direct_mode_blank_switch_context_and_topic_continuity_end_to_end() {
    let scratch = tempfile::tempdir().unwrap();
    let bin = scratch.path().join("bin");
    let state = scratch.path().join("state");
    let home = scratch.path().join("home");
    let data = scratch.path().join("data");
    let repo = scratch.path().join("repo");
    for dir in [&bin, &state, &home, &repo] {
        std::fs::create_dir_all(dir).unwrap();
    }

    std::fs::write(bin.join("claude"), CLAUDE_STAND_IN).unwrap();
    std::fs::set_permissions(bin.join("claude"), std::fs::Permissions::from_mode(0o755)).unwrap();
    std::fs::write(bin.join("codex"), CODEX_STAND_IN).unwrap();
    std::fs::set_permissions(bin.join("codex"), std::fs::Permissions::from_mode(0o755)).unwrap();
    std::fs::write(state.join("brain"), BRAIN).unwrap();

    let prev_path = std::env::var("PATH").unwrap_or_else(|_| "/usr/bin:/bin".to_owned());
    std::env::set_var("PATH", format!("{}:{prev_path}", bin.display()));
    std::env::set_var("HOME", &home);
    std::env::set_var("UMBRATIC_STAND_IN", &state);

    git(&repo, &["init", "-b", "main"]);
    git(&repo, &["config", "user.name", "Test User"]);
    git(&repo, &["config", "user.email", "test@example.com"]);
    std::fs::write(repo.join("README.md"), "base readme\n").unwrap();
    git(&repo, &["add", "README.md"]);
    git(&repo, &["commit", "--no-verify", "-m", "initial commit"]);

    let engine = Engine::start(&data, false).unwrap();
    engine.ready().await;

    let folder = ask(&engine, "folders.add", json!({"path": repo})).await;
    let folder_id = folder["id"].as_str().unwrap().to_owned();
    let snap = ask(&engine, "snapshot", json!({})).await;
    let ws_direct = snap["workstreams"][0]["id"].as_str().unwrap().to_owned();

    // 1. Direct mode runs strictly 1 agent, skips @worker-1 delegation & reviewer, and works in the folder itself:
    //    what it writes is there, with no copy of the folder, no branch, no commit and no card.
    let updated_direct = ask(
        &engine,
        "workstreams.setTeam",
        json!({"id": ws_direct, "team": {"lead": seat("claude", "default"), "workers": [], "reviewer": null, "access": "auto", "auto": null, "mode": "direct"}}),
    )
    .await;
    assert_eq!(updated_direct["team"]["mode"], "direct");
    assert_eq!(updated_direct["team"]["agents"].as_array().unwrap().len(), 1);
    assert_eq!(updated_direct["team"]["agents"][0]["handle"], "lead");
    assert_eq!(updated_direct["context"]["hasSession"], false);

    let after_edit = run_prompt(&engine, &ws_direct, "Direct edit with worker mention").await;
    assert!(after_edit["landing"].is_null(), "{}", after_edit["landing"]);
    assert_eq!(std::fs::read_to_string(repo.join("direct_file.txt")).unwrap(), "direct mode edit\n");
    assert_eq!(git(&repo, &["branch", "--format=%(refname:short)"]), "main");
    assert_eq!(git(&repo, &["rev-list", "--count", "--all"]), "1");
    assert!(!data.join("worktrees").exists());
    let opened_direct = ask(&engine, "workstreams.open", json!({"id": ws_direct})).await;
    let msgs_direct = opened_direct["messages"].as_array().unwrap();
    assert!(!msgs_direct.iter().any(|m| matches!(m["kind"].as_str(), Some("task" | "report" | "review"))));
    let turns = read_turns(&state);
    assert_eq!(turns.len(), 1);
    assert!(!turns[0].prompt.contains("Your teammates:"));

    // 2. A model switch starts blank, and the chat comes along only when asked for.
    a_model_switch_starts_blank(&engine, &folder_id, &state).await;
    a_switch_back_before_a_message_goes_on(&engine, &folder_id, &state).await;
    the_setting_brings_the_chat_on_a_switch(&engine, &folder_id, &state).await;
    context_command_brings_the_chat(&engine, &folder_id, &state).await;
    context_command_is_read_while_the_agent_works(&engine, &folder_id, &state).await;
    context_command_brings_the_chat_back_after_a_failed_resume(&engine, &folder_id, &state).await;
    a_team_keeps_its_handoff(&engine, &folder_id, &state).await;

    // 3. Topic continuity & New session across Direct and Team modes.
    let ws_topic = create_ws(&engine, &folder_id, "Topic").await;
    ask(
        &engine,
        "workstreams.setTeam",
        json!({"id": ws_topic, "team": {"lead": seat("claude", "default"), "workers": [], "reviewer": null, "access": "auto", "auto": null, "mode": "direct"}}),
    )
    .await;
    run_prompt(&engine, &ws_topic, "Debug memory leak inside image decoder buffer").await;
    let topic_session_1 = read_turns(&state).last().unwrap().session.clone();

    // Direct default (`autoNewTopicDirect == false`) keeps warm session on same provider even on explicit topic shift.
    run_prompt(&engine, &ws_topic, "New topic: draft keyboard shortcut release notes").await;
    let direct_kept = read_turns(&state).last().unwrap().clone();
    assert!(direct_kept.resumed);
    assert_eq!(direct_kept.session, topic_session_1);

    direct_on(&engine, &ws_topic, "codex", "gpt-stand-in", "default").await;
    run_prompt(&engine, &ws_topic, "New topic: adjust dark palette contrast tokens").await;
    let codex_clean = read_turns(&state).last().unwrap().clone();
    assert_eq!(codex_clean.provider, "codex");
    assert!(!codex_clean.resumed);
    assert!(!codex_clean.prompt.contains("Context handoff"));
    assert!(!codex_clean.prompt.contains("memory leak"));

    // Opting into `autoNewTopicDirect: true` resets same-provider Direct session on unrelated topic.
    ask(&engine, "settings.set", json!({"autoNewTopicDirect": true})).await;
    run_prompt(&engine, &ws_topic, "Unrelated: configure postgresql vacuum retention schedule").await;
    let codex_auto_reset = read_turns(&state).last().unwrap().clone();
    assert_eq!(codex_auto_reset.provider, "codex");
    assert!(!codex_auto_reset.resumed);
    // What came before the new topic is no longer there to bring.
    let nothing_before = turn(&engine, &state, &ws_topic, "/context and the vacuum schedule once more").await;
    assert!(nothing_before.resumed);
    assert!(!carries_summary(&nothing_before));
    assert!(!nothing_before.prompt.contains("memory leak"));
    ask(&engine, "settings.set", json!({"autoNewTopicDirect": false})).await;

    // Explicit New session starts fresh, with nothing from before it left to bring.
    let reset_ctx = ask(&engine, "workstreams.newSession", json!({"id": ws_topic})).await;
    assert_eq!(reset_ctx["hasSession"], false);
    let after_manual_new = turn(&engine, &state, &ws_topic, "/context Please check one last small item").await;
    assert!(!after_manual_new.resumed);
    assert!(!carries_summary(&after_manual_new));
    assert!(after_manual_new.prompt.ends_with("Please check one last small item"));

    // Team mode preserves session when answering QUESTION: and resets on unrelated topic after normal answer.
    let ws_team = create_ws(&engine, &folder_id, "TeamTopic").await;
    let custom = json!({"lead": seat("claude", "opus"), "workers": [seat("claude", "opus")], "reviewer": null, "access": "auto", "auto": null, "mode": "custom"});
    assert_eq!(ask(&engine, "workstreams.setTeam", json!({"id": ws_team, "team": custom})).await["team"]["mode"], "custom");
    let after_q = run_prompt(&engine, &ws_team, "Ask question about database migration target").await;
    assert_eq!(after_q["waiting"], "question");
    let team_session_1 = read_turns(&state).last().unwrap().session.clone();

    run_prompt(&engine, &ws_team, "Configure nginx reverse proxy compression headers instead").await;
    let answer_q = read_turns(&state).last().unwrap().clone();
    assert!(answer_q.resumed);
    assert_eq!(answer_q.session, team_session_1);

    run_prompt(&engine, &ws_team, "Build a standalone markdown formatter crate from scratch").await;
    let new_topic_team = read_turns(&state).last().unwrap().clone();
    assert!(!new_topic_team.resumed);
}
