//! End-to-end integration tests for Phase 4 Direct mode, bounded cross-provider handoff,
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
case "$*" in *--input-format*)
  echo '{"type":"system","subtype":"init","session_id":"asked"}'
  while read -r line; do
    case "$line" in *get_usage*) echo '{"type":"control_response","response":{"subtype":"success","request_id":"limits","response":{"subscription_type":"max","rate_limits_available":false}}}' ;; esac
  done
  exit 0 ;;
esac
echo "claude $*" >> "$UMBRATIC_STAND_IN/calls.log"
session="claude-$$"
resumed=0
while [ $# -gt 0 ]; do
  if [ "$1" = --resume ]; then
    session=$2
    resumed=1
  fi
  shift
done
prompt=$(cat)
printf '<<<TURN:claude:%s:%s>>>\n%s\n<<<END>>>\n' "$resumed" "$session" "$prompt" >> "$UMBRATIC_STAND_IN/turns.log"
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
while [ $# -gt 0 ]; do
  if [ "$1" = resume ]; then
    session=$2
    resumed=1
  fi
  shift
done
prompt=$(cat)
printf '<<<TURN:codex:%s:%s>>>\n%s\n<<<END>>>\n' "$resumed" "$session" "$prompt" >> "$UMBRATIC_STAND_IN/turns.log"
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
        let mut parts = header.splitn(3, ':');
        let provider = parts.next().unwrap_or("").to_owned();
        let resumed = parts.next() == Some("1");
        let session = parts.next().unwrap_or("").to_owned();
        let prompt = body_start[..end].to_owned();
        out.push(RecordedTurn { provider, resumed, session, prompt });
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

#[tokio::test(flavor = "multi_thread")]
async fn direct_mode_handoff_and_topic_continuity_end_to_end() {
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

    // 1. Direct mode runs strictly 1 agent, skips @worker-1 delegation & reviewer, and produces a Landing card.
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
    assert_eq!(after_edit["landing"]["status"], "ready");
    let opened_direct = ask(&engine, "workstreams.open", json!({"id": ws_direct})).await;
    let msgs_direct = opened_direct["messages"].as_array().unwrap();
    assert!(!msgs_direct.iter().any(|m| matches!(m["kind"].as_str(), Some("task" | "report" | "review"))));
    let turns = read_turns(&state);
    assert_eq!(turns.len(), 1);
    assert!(!turns[0].prompt.contains("Your teammates:"));

    // 2. Cross-provider bounded handoff: Claude -> Codex -> Claude -> Claude.
    let ws_handoff = create_ws(&engine, &folder_id, "Handoff").await;
    ask(
        &engine,
        "workstreams.setTeam",
        json!({"id": ws_handoff, "team": {"lead": seat("claude", "default"), "workers": [], "reviewer": null, "access": "auto", "auto": null, "mode": "direct"}}),
    )
    .await;

    let t_claude_1 = run_prompt(&engine, &ws_handoff, "Please analyze login timeout retry behavior in auth").await;
    assert_eq!(t_claude_1["context"]["hasSession"], true);
    let turns = read_turns(&state);
    let claude_turn_1 = turns.last().unwrap().clone();
    assert_eq!(claude_turn_1.provider, "claude");
    assert!(!claude_turn_1.resumed);
    let claude_session_id = claude_turn_1.session.clone();

    let switched_to_codex = ask(
        &engine,
        "workstreams.setTeam",
        json!({"id": ws_handoff, "team": {"lead": seat("codex", "gpt-stand-in"), "workers": [], "reviewer": null, "access": "auto", "auto": null, "mode": "direct"}}),
    )
    .await;
    assert_eq!(switched_to_codex["context"]["hasSession"], false);

    run_prompt(&engine, &ws_handoff, "Implement the backoff fix for the login timeout").await;
    let turns = read_turns(&state);
    let codex_turn_2 = turns.last().unwrap().clone();
    assert_eq!(codex_turn_2.provider, "codex");
    assert!(!codex_turn_2.resumed);
    assert!(codex_turn_2.prompt.contains("Context handoff from earlier in this workstream"));
    assert!(codex_turn_2.prompt.contains("Found missing retry backoff in auth login handler."));
    assert!(codex_turn_2.prompt.len() < 7_000);

    let switched_back_claude = ask(
        &engine,
        "workstreams.setTeam",
        json!({"id": ws_handoff, "team": {"lead": seat("claude", "default"), "workers": [], "reviewer": null, "access": "auto", "auto": null, "mode": "direct"}}),
    )
    .await;
    assert_eq!(switched_back_claude["context"]["hasSession"], true);

    run_prompt(&engine, &ws_handoff, "Summarize the backoff fix applied to login timeout").await;
    let turns = read_turns(&state);
    let claude_turn_3 = turns.last().unwrap().clone();
    assert_eq!(claude_turn_3.provider, "claude");
    assert!(claude_turn_3.resumed);
    assert_eq!(claude_turn_3.session, claude_session_id);
    assert!(claude_turn_3.prompt.contains("Updates from another model while your session was paused"));
    assert!(claude_turn_3.prompt.contains("Codex applied the backoff fix in fix.txt."));
    assert!(!claude_turn_3.prompt.contains("Please analyze login timeout retry behavior in auth"));

    run_prompt(&engine, &ws_handoff, "Document unit test notes for the login timeout").await;
    let turns = read_turns(&state);
    let claude_turn_4 = turns.last().unwrap().clone();
    assert_eq!(claude_turn_4.provider, "claude");
    assert!(claude_turn_4.resumed);
    assert_eq!(claude_turn_4.session, claude_session_id);
    assert!(!claude_turn_4.prompt.contains("Context handoff from earlier"));
    assert!(!claude_turn_4.prompt.contains("Updates from another model"));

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

    // Switching providers on an unrelated topic skips dragging in stale handoff.
    ask(
        &engine,
        "workstreams.setTeam",
        json!({"id": ws_topic, "team": {"lead": seat("codex", "gpt-stand-in"), "workers": [], "reviewer": null, "access": "auto", "auto": null, "mode": "direct"}}),
    )
    .await;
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

    // Explicit New session clears cached handoffs and starts fresh.
    let reset_ctx = ask(&engine, "workstreams.newSession", json!({"id": ws_handoff})).await;
    assert_eq!(reset_ctx["hasSession"], false);
    run_prompt(&engine, &ws_handoff, "Please check one last small item").await;
    let after_manual_new = read_turns(&state).last().unwrap().clone();
    assert!(!after_manual_new.resumed);
    assert!(!after_manual_new.prompt.contains("Context handoff"));

    // Team mode preserves session when answering QUESTION: and resets on unrelated topic after normal answer.
    let ws_team = create_ws(&engine, &folder_id, "TeamTopic").await;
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
