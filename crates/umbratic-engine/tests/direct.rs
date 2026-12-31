//! End-to-end integration tests for DMs with stand-in CLIs: one agent on one model, in a folder, a scratch folder or
//! a worktree of its own; another effort or fast mode goes on in its session, and a new session is a new chat. A
//! channel's lead starts a fresh session, with its brief, when another CLI or model sits in its seat.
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
    reply='Starting directly.\n\n@worker-1 This handle line must be ignored in Direct mode.\n\n@You Direct edit complete.\n\n<suggested-reply>Run the tests</suggested-reply>' ;;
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
  *'Ask before writing the note'*)
    printf '%s\n' '{"type":"control_request","request_id":"ask-1","request":{"subtype":"can_use_tool","tool_name":"Write","display_name":"Write","input":{"file_path":"note.txt","content":"hi"},"description":"note.txt","tool_use_id":"toolu_1"}}'
    IFS= read -r answer
    case "$answer" in
      *'"behavior":"allow"'*) printf '%s\n' 'noted' > "$UMBRATIC_STAND_IN/note.txt"; reply='The note is written.' ;;
      *) reply='You did not allow the note.' ;;
    esac ;;
  *'Ask before pushing the branch'*)
    answer=$(printf '%s' '{"hook_event_name":"PermissionRequest","tool_name":"Bash","tool_input":{"command":"git push","description":"Allow pushing to origin?"}}' | "$UMBRATIC_BRIDGE_BIN" --ask 2>> "$UMBRATIC_STAND_IN/hook.log")
    case "$answer" in
      *'"behavior":"allow"'*) printf '%s\n' 'pushed' > "$UMBRATIC_STAND_IN/note.txt"; reply='The branch is pushed.' ;;
      *'"behavior":"deny"'*) reply='You did not allow the push.' ;;
      *) reply='Nobody answered.' ;;
    esac ;;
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

      *initialize*) echo '{"type":"control_response","response":{"subtype":"success","request_id":"models","response":{"models":[{"value":"default","resolvedModel":"claude-opus-5-5","displayName":"Default (recommended)","description":"Use the default model (currently Opus 5.5) · $4/$20 per Mtok","supportsEffort":true,"supportedEffortLevels":["low","medium","high","xhigh","max"]},{"value":"opus","resolvedModel":"claude-opus-5-5","displayName":"Opus","description":"Opus 5.5 · Best for everyday, complex tasks · $4/$20 per Mtok","supportsEffort":true,"supportedEffortLevels":["low","medium","high","xhigh","max"],"supportsFastMode":true},{"value":"fable","resolvedModel":"claude-fable-5-2","displayName":"Fable","description":"Fable 5.2 · Most capable for your hardest and longest-running tasks","supportsEffort":true,"supportedEffortLevels":["low","medium","high","xhigh","max"]},{"value":"sonnet","resolvedModel":"claude-sonnet-5-5","displayName":"Sonnet","description":"Sonnet 5.5 · Efficient for routine tasks · $2/$10 per Mtok","supportsEffort":true,"supportedEffortLevels":["low","medium","high","xhigh","max"]},{"value":"haiku","resolvedModel":"claude-haiku-5-5","displayName":"Haiku","description":"Haiku 5.5 · Fastest for quick answers","supportsEffort":true,"supportedEffortLevels":["low","medium","high","xhigh","max"]}]}}}' ;;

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
  prompt=$(printf '%s\n' "$line" | perl -ne 'if (/"text":"((?:[^"\\]|\\.)*)"/) { $s = $1; $s =~ s/\\(.)/$1 eq "n" ? "\n" : $1 eq "t" ? "\t" : $1/ge; print $s }')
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
  debug) echo '{"models":[{"slug":"gpt-stand-in","display_name":"GPT Stand-in","visibility":"list","supported_reasoning_levels":[{"effort":"low"},{"effort":"high"}],"service_tiers":[{"id":"priority"}]}]}'; exit 0 ;;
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

/// OpenCode 2 by default, OpenCode 1 once `opencode-version` says so. Speaks ACP v1 (`opencode acp`), records
/// model/effort/mcpServers/config choices so `a_dm_with_opencode` can verify per-session ACP setup.
const OPENCODE_STAND_IN: &str = r#"#!/bin/sh
version=$(cat "$UMBRATIC_STAND_IN/opencode-version" 2>/dev/null || echo "opencode v2.9.9")
case "$1" in
  --version) echo "$version"; exit 0 ;;
  models)
    case "$version" in
      opencode*) printf 'ollama/qwen3-coder\nopencode/big-pickle\nopenrouter/kimi-k3\n' ;;
      *) printf 'opencode/big-pickle\n{\n  "id": "big-pickle",\n  "variants": {}\n}\nollama/qwen3-coder\n{\n  "id": "qwen3-coder",\n  "limit": {\n    "context": 262144\n  },\n  "variants": {\n    "high": {}\n  }\n}\n' ;;
    esac
    exit 0 ;;
  auth) echo '[]'; exit 0 ;;
  api) echo '{"data":[{"id":"qwen3-coder","providerID":"ollama","variants":[{"id":"low"},{"id":"high"}],"limit":{"context":262144}}]}'; exit 0 ;;
esac
echo "opencode $* autoupdate=$OPENCODE_DISABLE_AUTOUPDATE" >> "$UMBRATIC_STAND_IN/calls.log"
printf '%s\n' "$OPENCODE_CONFIG_CONTENT" > "$UMBRATIC_STAND_IN/opencode-config"
session="ses_$$"
resumed=0
model="opencode/big-pickle"
effort="default"
while IFS= read -r line; do
  req_id=$(printf '%s\n' "$line" | python3 -c 'import json,sys; print(json.load(sys.stdin).get("id",""))')
  case "$line" in
    *'"method":"initialize"'*)
      printf '{"jsonrpc":"2.0","id":%s,"result":{"protocolVersion":1,"agentCapabilities":{"loadSession":true,"promptCapabilities":{"image":true},"sessionCapabilities":{"resume":{},"additionalDirectories":{}}}}}\n' "$req_id" ;;
    *'"method":"session/new"'*)
      printf '%s\n' "$line" | python3 -c 'import json,sys; json.dump(json.load(sys.stdin)["params"].get("mcpServers",[]), open(sys.argv[1],"w"))' "$UMBRATIC_STAND_IN/opencode-mcp.json"
      printf '{"jsonrpc":"2.0","id":%s,"result":{"sessionId":"%s","configOptions":[{"id":"model","category":"model","currentValue":"opencode/big-pickle","options":[{"value":"ollama/qwen3-coder"},{"value":"opencode/big-pickle"}]},{"id":"effort","category":"thought_level","currentValue":"default","options":[{"value":"default"},{"value":"low"},{"value":"high"}]}]}}\n' "$req_id" "$session" ;;
    *'"method":"session/resume"'*|*'"method":"session/load"'*)
      session=$(printf '%s\n' "$line" | python3 -c 'import json,sys; print(json.load(sys.stdin)["params"]["sessionId"])')
      resumed=1
      printf '{"jsonrpc":"2.0","id":%s,"result":{"sessionId":"%s","configOptions":[{"id":"model","category":"model","currentValue":"ollama/qwen3-coder","options":[{"value":"ollama/qwen3-coder"},{"value":"opencode/big-pickle"}]},{"id":"effort","category":"thought_level","currentValue":"default","options":[{"value":"default"},{"value":"low"},{"value":"high"}]}]}}\n' "$req_id" "$session" ;;
    *'"method":"session/set_config_option"'*)
      cfg_id=$(printf '%s\n' "$line" | python3 -c 'import json,sys; print(json.load(sys.stdin)["params"]["configId"])')
      cfg_val=$(printf '%s\n' "$line" | python3 -c 'import json,sys; print(json.load(sys.stdin)["params"]["value"])')
      [ "$cfg_id" = model ] && model="$cfg_val"
      [ "$cfg_id" = effort ] && effort="$cfg_val"
      printf '%s=%s\n' "$cfg_id" "$cfg_val" >> "$UMBRATIC_STAND_IN/opencode-opts.log"
      printf '{"jsonrpc":"2.0","id":%s,"result":{}}\n' "$req_id" ;;
    *'"method":"session/set_mode"'*)
      printf '{"jsonrpc":"2.0","id":%s,"result":{}}\n' "$req_id" ;;
    *'"method":"session/prompt"'*)
      prompt=$(printf '%s\n' "$line" | python3 -c 'import json,sys; blocks=json.load(sys.stdin)["params"]["prompt"]; print("\n".join(b.get("text","") for b in blocks if b.get("type")=="text"))')
      printf '<<<TURN:opencode:%s:%s:%s>>>\n%s\n<<<END>>>\n' "$resumed" "$session" "$model" "$prompt" >> "$UMBRATIC_STAND_IN/turns.log"
      case "$prompt" in *'Break in colour'*)
        printf '{"jsonrpc":"2.0","id":%s,"error":{"code":-32000,"message":"\\u001b[91m\\u001b[1mError: \\u001b[0mModel not found: ollama/nope"}}\n' "$req_id"
        exit 0 ;;
      esac
      . "$UMBRATIC_STAND_IN/brain"
      printf '{"jsonrpc":"2.0","method":"session/update","params":{"sessionId":"%s","update":{"sessionUpdate":"tool_call","toolCallId":"call_1","title":"Run git status --short","kind":"execute","status":"in_progress","rawInput":{"command":"git status --short"}}}}\n' "$session"
      printf '{"jsonrpc":"2.0","method":"session/update","params":{"sessionId":"%s","update":{"sessionUpdate":"agent_message_chunk","content":{"type":"text","text":"%s"}}}}\n' "$session" "$reply"
      printf '{"jsonrpc":"2.0","method":"session/update","params":{"sessionId":"%s","update":{"sessionUpdate":"usage_update","used":2000,"size":262144}}}\n' "$session"
      printf '{"jsonrpc":"2.0","id":%s,"result":{"stopReason":"end_turn"}}\n' "$req_id"
      exit 0 ;;
  esac
done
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

/// The command line of the last turn a CLI ran.
fn last_call(state_dir: &Path, cli: &str) -> String {
    let raw = std::fs::read_to_string(state_dir.join("calls.log")).unwrap_or_default();
    raw.lines().rfind(|line| line.starts_with(&format!("{cli} "))).unwrap_or_default().to_owned()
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

async fn wait_idle(engine: &Arc<Engine>, id: &str) -> Value {
    for _ in 0..400 {
        tokio::time::sleep(Duration::from_millis(40)).await;
        let snap = ask(engine, "snapshot", json!({})).await;
        if let Some(channel) = snap["channels"].as_array().and_then(|list| list.iter().find(|channel| channel["id"] == id)) {
            if channel["working"] == false {
                return channel.clone();
            }
        }
    }
    panic!("channel {id} never became idle");
}

async fn run_prompt(engine: &Arc<Engine>, id: &str, body: &str) -> Value {
    ask(engine, "send", json!({"channelId": id, "body": body})).await;
    wait_idle(engine, id).await
}

/// Sends a message and answers the turn its CLI ran for it, once the chat is idle again.
async fn turn(engine: &Arc<Engine>, state: &Path, id: &str, body: &str) -> RecordedTurn {
    run_prompt(engine, id, body).await;
    read_turns(state).last().expect("a turn was run").clone()
}

fn seat(provider: &str, model: &str) -> Value {
    json!({"provider": provider, "model": model, "effort": "default"})
}

/// A new direct chat with a model in a folder, or in a scratch folder of its own with none.
async fn new_dm(engine: &Arc<Engine>, provider: &str, model: &str, folder: Option<&Path>) -> String {
    let project = ask(engine, "projects.create", json!({"name": "test", "folder": folder})).await;
    let fresh = ask(engine, "dms.create", json!({"projectId": project["id"], "provider": provider, "model": model})).await;
    fresh["id"].as_str().unwrap().to_owned()
}

/// Whether a turn's prompt carries the summary of the chat, in either of its forms.
fn carries_summary(turn: &RecordedTurn) -> bool {
    turn.prompt.contains("Context handoff from earlier in this chat") || turn.prompt.contains("Updates from another model while your session was paused")
}

const ANALYZE: &str = "Please analyze login timeout retry behavior in auth";
const ANALYZED: &str = "Found missing retry backoff in auth login handler.";
const IMPLEMENT: &str = "Implement the backoff fix for the login timeout";
const IMPLEMENTED: &str = "Codex applied the backoff fix in fix.txt.";
const SUMMARIZE: &str = "Summarize the backoff fix applied to login timeout";
const DOCUMENT: &str = "Document unit test notes for the login timeout";

/// Another effort, and fast mode, go on in the chat's session; fast mode reaches the CLI only for a model it lists one
/// for.
async fn effort_and_fast_mode_keep_the_session(engine: &Arc<Engine>, repo: &Path, state: &Path) {
    let dm = new_dm(engine, "claude", "opus", Some(repo)).await;
    let first = turn(engine, state, &dm, ANALYZE).await;
    assert_eq!((first.provider.as_str(), first.model.as_str(), first.resumed), ("claude", "opus", false));
    assert!(!last_call(state, "claude").contains("fastMode"));

    let faster = ask(engine, "dms.setEffort", json!({"id": dm, "effort": "high", "fast": true})).await;
    assert_eq!(faster["context"]["hasSession"], true);
    let fast = turn(engine, state, &dm, "Carry on with the analysis").await;
    assert!(fast.resumed);
    assert_eq!(fast.session, first.session);
    let call = last_call(state, "claude");
    assert!(call.contains(r#"--settings {"fastMode":true}"#), "{call}");
    assert!(call.contains("--effort high"), "{call}");

    // Codex runs its fast tier; a model whose CLI lists no fast mode runs without one.
    let proj_codex = ask(engine, "projects.create", json!({"name": "codex", "folder": repo})).await;
    let codex = ask(engine, "dms.create", json!({"projectId": proj_codex["id"], "provider": "codex", "model": "gpt-stand-in", "fast": true})).await;
    let codex = codex["id"].as_str().unwrap();
    turn(engine, state, codex, IMPLEMENT).await;
    assert!(last_call(state, "codex").contains(r#"-c service_tier="fast""#));
    let proj_haiku = ask(engine, "projects.create", json!({"name": "haiku", "folder": repo})).await;
    let haiku = ask(engine, "dms.create", json!({"projectId": proj_haiku["id"], "provider": "claude", "model": "haiku", "fast": true})).await;
    turn(engine, state, haiku["id"].as_str().unwrap(), DOCUMENT).await;
    assert!(!last_call(state, "claude").contains("fastMode"));
}

async fn wait_asking(engine: &Arc<Engine>, id: &str) -> Value {
    for _ in 0..400 {
        tokio::time::sleep(Duration::from_millis(40)).await;
        let snap = ask(engine, "snapshot", json!({})).await;
        let channel = snap["channels"].as_array().and_then(|list| list.iter().find(|channel| channel["id"] == id)).cloned().unwrap_or_default();
        if !channel["asking"].is_null() {
            return channel["asking"].clone();
        }
    }
    panic!("channel {id} was never asked anything");
}

/// What Claude Code asks before it uses a tool on Auto is the chat's to answer: allowed, it goes on and uses it; not
/// allowed, it goes on without; and a turn that is stopped asks no more.
async fn a_dm_asks_before_a_tool_needs_a_yes(engine: &Arc<Engine>, repo: &Path, state: &Path) {
    const PROMPT: &str = "Ask before writing the note";
    let dm = new_dm(engine, "claude", "opus", Some(repo)).await;
    let last = |opened: Value| opened["messages"].as_array().unwrap().last().unwrap()["body"].as_str().unwrap().to_owned();

    ask(engine, "send", json!({"channelId": dm, "body": PROMPT})).await;
    let asking = wait_asking(engine, &dm).await;
    assert_eq!((&asking["id"], &asking["tool"], &asking["detail"]), (&json!("ask-1"), &json!("Write"), &json!("note.txt")), "{asking}");
    assert!(asking["agent"].as_str().is_some_and(|agent| !agent.is_empty()), "{asking}");
    let call = last_call(state, "claude");
    assert!(call.contains("--permission-prompts host --permission-prompt-tool stdio --permission-mode auto --input-format stream-json"), "{call}");
    ask(engine, "channels.allow", json!({"channelId": dm, "id": "ask-1", "allow": true})).await;
    let done = wait_idle(engine, &dm).await;
    assert!(done["asking"].is_null(), "{done}");
    assert_eq!(std::fs::read_to_string(state.join("note.txt")).unwrap(), "noted\n");
    assert!(last(ask(engine, "channels.open", json!({"id": dm})).await).contains("The note is written."));
    std::fs::remove_file(state.join("note.txt")).unwrap();

    ask(engine, "send", json!({"channelId": dm, "body": PROMPT})).await;
    wait_asking(engine, &dm).await;
    ask(engine, "channels.allow", json!({"channelId": dm, "id": "ask-1", "allow": false})).await;
    // An answer to what is asked no longer changes nothing.
    ask(engine, "channels.allow", json!({"channelId": dm, "id": "ask-1", "allow": true})).await;
    wait_idle(engine, &dm).await;
    assert!(!state.join("note.txt").exists());
    assert!(last(ask(engine, "channels.open", json!({"id": dm})).await).contains("You did not allow the note."));

    ask(engine, "send", json!({"channelId": dm, "body": PROMPT})).await;
    wait_asking(engine, &dm).await;
    ask(engine, "stop", json!({"channelId": dm})).await;
    let stopped = wait_idle(engine, &dm).await;
    assert!(stopped["asking"].is_null() && !state.join("note.txt").exists(), "{stopped}");
}

/// Codex asks through its hook, which is the engine's own program: the stand-in runs it as Codex would, where it
/// would ask a person, and does what it is answered.
async fn a_codex_dm_asks_through_its_hook(engine: &Arc<Engine>, repo: &Path, state: &Path) {
    const PROMPT: &str = "Ask before pushing the branch";
    let dm = new_dm(engine, "codex", "gpt-stand-in", Some(repo)).await;
    let last = |opened: Value| opened["messages"].as_array().unwrap().last().unwrap()["body"].as_str().unwrap().to_owned();

    ask(engine, "send", json!({"channelId": dm, "body": PROMPT})).await;
    let asking = wait_asking(engine, &dm).await;
    assert_eq!((&asking["tool"], &asking["detail"]), (&json!("Bash"), &json!("git push")), "{asking}");
    let call = last_call(state, "codex");
    assert!(call.contains(r#"approval_policy="on-request""#) && call.contains("hooks.PermissionRequest=") && call.contains("hooks.state="), "{call}");
    ask(engine, "channels.allow", json!({"channelId": dm, "id": asking["id"], "allow": true})).await;
    let done = wait_idle(engine, &dm).await;
    assert!(done["asking"].is_null(), "{done}");
    assert_eq!(std::fs::read_to_string(state.join("note.txt")).unwrap(), "pushed\n");
    assert!(last(ask(engine, "channels.open", json!({"id": dm})).await).contains("The branch is pushed."));
    std::fs::remove_file(state.join("note.txt")).unwrap();

    ask(engine, "send", json!({"channelId": dm, "body": PROMPT})).await;
    let asking = wait_asking(engine, &dm).await;
    ask(engine, "channels.allow", json!({"channelId": dm, "id": asking["id"], "allow": false})).await;
    wait_idle(engine, &dm).await;
    assert!(!state.join("note.txt").exists());
    assert!(last(ask(engine, "channels.open", json!({"id": dm})).await).contains("You did not allow the push."));

    ask(engine, "send", json!({"channelId": dm, "body": PROMPT})).await;
    wait_asking(engine, &dm).await;
    ask(engine, "stop", json!({"channelId": dm})).await;
    let stopped = wait_idle(engine, &dm).await;
    assert!(stopped["asking"].is_null() && !state.join("note.txt").exists(), "{stopped}");
}

/// A session its CLI can no longer continue restarts without the chat.
async fn a_failed_resume_starts_over(engine: &Arc<Engine>, repo: &Path, state: &Path) {
    let dm = new_dm(engine, "claude", "opus", Some(repo)).await;
    let first = turn(engine, state, &dm, ANALYZE).await;
    let second = turn(engine, state, &dm, "Carry on with the analysis").await;
    assert!(second.resumed);

    std::fs::write(state.join("fail-resume"), "").unwrap();
    let restarted = turn(engine, state, &dm, DOCUMENT).await;
    std::fs::remove_file(state.join("fail-resume")).unwrap();
    assert_eq!((restarted.provider.as_str(), restarted.resumed), ("claude", false));
    assert_ne!(restarted.session, first.session);
    assert!(!restarted.prompt.contains(ANALYZED));
}

/// A new direct chat takes the last one's model, and its CLI starts blank there.
async fn a_new_direct_chat_starts_blank(engine: &Arc<Engine>, repo: &Path, state: &Path) {
    let dm = new_dm(engine, "claude", "opus", Some(repo)).await;
    let first = turn(engine, state, &dm, ANALYZE).await;
    let snap = ask(engine, "snapshot", json!({})).await;
    let from = snap["channels"].as_array().unwrap().iter().find(|chat| chat["id"] == dm).unwrap().clone();
    let fresh = ask(engine, "dms.create", json!({"projectId": from["projectId"]})).await;
    assert_eq!((&fresh["model"], &fresh["folder"]), (&from["model"], &from["folder"]));
    let fresh = fresh["id"].as_str().unwrap().to_owned();
    assert_ne!(fresh, dm);
    let blank = turn(engine, state, &fresh, SUMMARIZE).await;
    assert!(!blank.resumed);
    assert_ne!(blank.session, first.session);
    assert!(!carries_summary(&blank));
    assert!(!blank.prompt.contains(ANALYZED));

    // The earlier chat is still there, and goes on in its own session.
    let snap = ask(engine, "snapshot", json!({})).await;
    assert!(snap["channels"].as_array().unwrap().iter().any(|chat| chat["id"] == dm));
    let again = turn(engine, state, &dm, "Carry on with the analysis").await;
    assert!(again.resumed);
    assert_eq!(again.session, first.session);
}

/// A channel's lead goes on in its session while its seat stays, and starts a fresh one when another CLI or model sits
/// in it: its brief then tells it the conversation so far.
async fn a_channel_lead_starts_fresh_with_its_brief(engine: &Arc<Engine>, repo: &Path, state: &Path) {
    let project = ask(engine, "projects.create", json!({"name": "handoff", "folder": repo})).await;
    let created = ask(engine, "channels.create", json!({"projectId": project["id"]})).await;
    let channel = created["id"].as_str().unwrap();
    ask(engine, "channels.rename", json!({"id": channel, "name": "handoff"})).await;
    let team = |lead: Value| json!({"lead": lead, "workers": [seat("claude", "opus")], "reviewer": null, "review": false, "access": "auto"});
    ask(engine, "team.set", team(seat("claude", "opus"))).await;

    let first = turn(engine, state, channel, ANALYZE).await;
    assert_eq!((first.provider.as_str(), first.resumed), ("claude", false));
    assert!(first.prompt.contains("You are lead, the front desk"), "{}", first.prompt);
    assert!(first.prompt.ends_with(&format!("You (in handoff): {ANALYZE}")), "{}", first.prompt);
    // With access: "auto", the channel lead can edit directly (`--permission-mode auto`), while Umbratic's tools stay allowed and CLI-internal subagents stay off.
    let call = last_call(state, "claude");
    assert!(call.contains("--permission-mode auto") && call.contains("--allowedTools mcp__umbratic"), "{call}");
    assert!(call.contains("--disallowedTools Task,Agent,Workflow") && !call.contains("Edit,Write,NotebookEdit") && call.contains("--mcp-config"), "{call}");

    let again = turn(engine, state, channel, SUMMARIZE).await;
    assert!(again.resumed);
    assert_eq!(again.session, first.session);
    assert!(!again.prompt.contains("You are lead"));

    // Another CLI starts fresh, from the brief, and also follows channel access.
    ask(engine, "team.set", team(seat("codex", "gpt-stand-in"))).await;
    let codex = turn(engine, state, channel, IMPLEMENT).await;
    assert_eq!((codex.provider.as_str(), codex.resumed), ("codex", false));
    assert!(codex.prompt.contains("The conversation so far"), "{}", codex.prompt);
    assert!(codex.prompt.contains(ANALYZED), "{}", codex.prompt);
    let call = last_call(state, "codex");
    assert!(call.contains("--sandbox workspace-write") && call.contains("mcp_servers.umbratic.tool_timeout_sec=3600"), "{call}");

    // Switching back to Claude keeps the session fresh, and switching channel access to "read" locks down edits:
    // what would need a yes is asked of Umbratic, which refuses it, so that its questions to the person still reach them.
    ask(engine, "team.set", json!({"lead": seat("claude", "opus"), "workers": [seat("claude", "opus")], "reviewer": null, "review": false, "access": "read"}))
        .await;
    let back = turn(engine, state, channel, DOCUMENT).await;
    assert_eq!((back.provider.as_str(), back.resumed), ("claude", false));
    assert_ne!(back.session, first.session);
    assert!(back.prompt.contains(IMPLEMENTED), "{}", back.prompt);
    let call = last_call(state, "claude");
    assert!(call.contains("--permission-prompts host --permission-prompt-tool stdio --permission-mode default"), "{call}");
    assert!(call.contains("--disallowedTools Task,Agent,Workflow,Edit,Write,NotebookEdit"), "{call}");

    // And another model of the same CLI.
    ask(engine, "team.set", team(seat("claude", "fable"))).await;
    let fable = turn(engine, state, channel, DOCUMENT).await;
    assert_eq!((fable.model.as_str(), fable.resumed), ("fable", false));
    assert!(fable.prompt.contains("You are lead"));

    // Answering the lead's question goes on in its session.
    let asked = run_prompt(engine, channel, "Ask question about database migration target").await;
    assert_eq!(asked["waiting"], "question");
    let answered = turn(engine, state, channel, "Configure nginx reverse proxy compression headers instead").await;
    assert!(answered.resumed);
    assert_eq!(answered.session, fable.session);
}

/// A DM with OpenCode, on a model of a provider the person set up in it: the prompt goes in on stdin, Umbratic's
/// tools reach it in the configuration of its turn, its session goes on, and an effort is the model's variant, said
/// the way the OpenCode installed takes it.
async fn a_dm_with_opencode(engine: &Arc<Engine>, repo: &Path, state: &Path) {
    let snapshot = ask(engine, "snapshot", json!({})).await;
    let opencode = snapshot["providers"].as_array().unwrap().iter().find(|provider| provider["id"] == "opencode").unwrap().clone();
    assert_eq!(
        (&opencode["name"], &opencode["version"], &opencode["signedIn"], &opencode["freeOnly"]),
        (&json!("OpenCode"), &json!("2.9.9"), &json!(true), &json!(false))
    );
    assert_eq!((&opencode["canSignIn"], &opencode["canSignOut"], &opencode["tellsLimits"]), (&json!(false), &json!(false), &json!(false)));
    assert_eq!(opencode["signIn"], "opencode auth login");
    assert_eq!(
        opencode["models"][0],
        json!({"id": "ollama/qwen3-coder", "label": "ollama/qwen3-coder", "efforts": ["low", "high"], "contextWindow": 262144, "fast": false, "default": false})
    );

    let dm = new_dm(engine, "opencode", "ollama/qwen3-coder", Some(repo)).await;
    let first = turn(engine, state, &dm, ANALYZE).await;
    assert_eq!((first.provider.as_str(), first.model.as_str(), first.resumed), ("opencode", "ollama/qwen3-coder", false));
    assert!(first.prompt.ends_with(ANALYZE), "{}", first.prompt);
    let opened = ask(engine, "channels.open", json!({"id": dm})).await;
    assert_eq!(opened["messages"].as_array().unwrap().last().unwrap()["body"], ANALYZED);
    assert_eq!(last_call(state, "opencode"), "opencode acp autoupdate=1");
    let config: Value = serde_json::from_str(&std::fs::read_to_string(state.join("opencode-config")).unwrap()).unwrap();
    assert_eq!(
        config["permissions"],
        json!([
            {"action": "external_directory", "resource": "*", "effect": "deny"},
            {"action": "subagent", "resource": "*", "effect": "deny"},
            {"action": "umbratic_*", "resource": "*", "effect": "allow"}
        ])
    );
    let mcp: Value = serde_json::from_str(&std::fs::read_to_string(state.join("opencode-mcp.json")).unwrap()).unwrap();
    let bridge = mcp.as_array().unwrap().iter().find(|s| s["name"] == "umbratic").unwrap();
    assert_eq!(bridge["args"], json!(["--mcp-bridge"]));
    assert!(bridge["env"].as_array().unwrap().iter().any(|e| e["name"] == "UMBRATIC_BRIDGE_TOOLS" && e["value"] == "dm"));

    ask(engine, "dms.setEffort", json!({"id": dm, "effort": "high", "fast": false})).await;
    let again = turn(engine, state, &dm, "Carry on with the analysis").await;
    assert!(again.resumed);
    assert_eq!(again.session, first.session);
    let opts = std::fs::read_to_string(state.join("opencode-opts.log")).unwrap();
    assert!(opts.contains("effort=high"), "{opts}");

    // OpenCode 1 uses its older permission config shape while still running over ACP.
    std::fs::write(state.join("opencode-version"), "1.19.6\n").unwrap();
    let looked = ask(engine, "providers.refresh", json!({})).await;
    let older = looked["providers"].as_array().unwrap().iter().find(|provider| provider["id"] == "opencode").unwrap().clone();
    assert_eq!(older["models"].as_array().unwrap().len(), 1);
    assert_eq!(
        (&older["version"], &older["models"][0]["id"], &older["models"][0]["efforts"]),
        (&json!("1.19.6"), &json!("ollama/qwen3-coder"), &json!(["high"]))
    );
    turn(engine, state, &dm, "Carry on with the analysis").await;
    assert_eq!(last_call(state, "opencode"), "opencode acp autoupdate=1");
    let config: Value = serde_json::from_str(&std::fs::read_to_string(state.join("opencode-config")).unwrap()).unwrap();
    assert_eq!((&config["permission"]["umbratic_*"], &config["permission"]["external_directory"]), (&json!("allow"), &json!("deny")));

    // What it complained of reaches the chat without a terminal's colours.
    run_prompt(engine, &dm, "Break in colour").await;
    let opened = ask(engine, "channels.open", json!({"id": dm})).await;
    let failed = opened["messages"].as_array().unwrap().last().unwrap()["body"].as_str().unwrap().to_owned();
    assert!(failed.contains("OpenCode could not finish its turn: Error: Model not found: ollama/nope") && !failed.contains('\u{1b}'), "{failed}");
    std::fs::remove_file(state.join("opencode-version")).unwrap();
}

#[tokio::test(flavor = "multi_thread")]
async fn dms_end_to_end() {
    let scratch = tempfile::tempdir().unwrap();
    let bin = scratch.path().join("bin");
    let home = scratch.path().join("home");
    // The stand-ins keep what they saw where OpenCode keeps its state: on a Mac its turns run in a sandbox that lets
    // them write there, and in the folders they work in, and nowhere else (`sandbox.rs`).
    let state = scratch.path().join("xdg-state/opencode");
    let data = scratch.path().join("data");
    let repo = scratch.path().join("repo");
    for dir in [&bin, &state, &home, &repo] {
        std::fs::create_dir_all(dir).unwrap();
    }

    std::fs::write(bin.join("claude"), CLAUDE_STAND_IN).unwrap();
    std::fs::set_permissions(bin.join("claude"), std::fs::Permissions::from_mode(0o755)).unwrap();
    std::fs::write(bin.join("codex"), CODEX_STAND_IN).unwrap();
    std::fs::set_permissions(bin.join("codex"), std::fs::Permissions::from_mode(0o755)).unwrap();
    std::fs::write(bin.join("opencode"), OPENCODE_STAND_IN).unwrap();
    std::fs::set_permissions(bin.join("opencode"), std::fs::Permissions::from_mode(0o755)).unwrap();
    std::fs::write(state.join("brain"), BRAIN).unwrap();

    let prev_path = std::env::var("PATH").unwrap_or_else(|_| "/usr/bin:/bin".to_owned());
    std::env::set_var("PATH", format!("{}:{prev_path}", bin.display()));
    std::env::set_var("HOME", &home);
    std::env::set_var("XDG_STATE_HOME", scratch.path().join("xdg-state"));
    std::env::set_var("UMBRATIC_STAND_IN", &state);
    // The program a CLI starts for Umbratic's tools, and to ask the person: the engine's own.
    std::env::set_var("UMBRATIC_BRIDGE_BIN", env!("CARGO_BIN_EXE_umbratic-engine"));

    git(&repo, &["init", "-b", "main"]);
    git(&repo, &["config", "user.name", "Test User"]);
    git(&repo, &["config", "user.email", "test@example.com"]);
    std::fs::write(repo.join("README.md"), "base readme\n").unwrap();
    git(&repo, &["add", "README.md"]);
    git(&repo, &["commit", "--no-verify", "-m", "initial commit"]);

    let engine = Engine::start(&data, false).unwrap();
    engine.ready().await;

    // 1. A DM in a folder runs one agent, which hands nothing on and works in the folder itself: what it writes is
    //    there, with no copy of the folder, no branch, no commit and no card. Its first message names it.
    let project = ask(&engine, "projects.create", json!({"name": "direct", "folder": repo})).await;
    let opened = ask(&engine, "dms.create", json!({"projectId": project["id"], "provider": "claude", "model": "default"})).await;
    let dm = opened["id"].as_str().unwrap().to_owned();
    assert_eq!(opened["name"], "New chat");
    assert_eq!(opened["context"]["hasSession"], false);
    let after_edit = run_prompt(&engine, &dm, "Direct edit with worker mention").await;
    assert_eq!(after_edit["name"], "Direct edit with worker mention");
    // The next message its reply suggests is offered beside the chat, and is no part of the reply.
    assert_eq!(after_edit["suggestion"], "Run the tests");
    let said = ask(&engine, "channels.open", json!({"id": dm})).await["messages"].to_string();
    assert!(said.contains("Direct edit complete.") && !said.contains("suggested-reply"), "{said}");
    assert!(after_edit["landing"].is_null(), "{}", after_edit["landing"]);
    assert_eq!(std::fs::read_to_string(repo.join("direct_file.txt")).unwrap(), "direct mode edit\n");
    assert_eq!(git(&repo, &["branch", "--format=%(refname:short)"]), "main");
    assert_eq!(git(&repo, &["rev-list", "--count", "--all"]), "1");
    assert!(!data.join("worktrees").exists());
    let opened = ask(&engine, "channels.open", json!({"id": dm})).await;
    let messages = opened["messages"].as_array().unwrap();
    assert!(!messages.iter().any(|m| matches!(m["kind"].as_str(), Some("task" | "report" | "review"))));
    let turns = read_turns(&state);
    assert_eq!(turns.len(), 1);
    assert!(!turns[0].prompt.contains("Your teammates:"));
    std::fs::remove_file(repo.join("direct_file.txt")).unwrap();

    // 2. Without a folder it works in a scratch folder of its own.
    let loose = new_dm(&engine, "claude", "opus", None).await;
    run_prompt(&engine, &loose, "Direct edit with worker mention").await;
    assert_eq!(std::fs::read_to_string(data.join("scratch").join(&loose).join("direct_file.txt")).unwrap(), "direct mode edit\n");
    assert!(!repo.join("direct_file.txt").exists());

    // 3. On a worktree, its changes are on a branch of their own, and the folder is untouched until they land.
    let isolated = new_dm(&engine, "claude", "opus", Some(&repo)).await;
    ask(&engine, "dms.setWorkspace", json!({"id": isolated, "worktree": true})).await;
    let done = run_prompt(&engine, &isolated, "Direct edit with worker mention").await;
    assert!(!repo.join("direct_file.txt").exists());
    assert_eq!(done["landing"]["status"], "ready", "{}", done["landing"]);
    assert_eq!(done["landing"]["filesChanged"], 1);
    assert!(engine.call("dms.setWorkspace", &json!({"id": isolated, "worktree": false})).await.is_err());
    let landed = ask(&engine, "channels.land", json!({"id": isolated, "action": "apply"})).await;
    assert_eq!(landed["landing"]["status"], "appliedLocal", "{}", landed["landing"]);
    assert_eq!(std::fs::read_to_string(repo.join("direct_file.txt")).unwrap(), "direct mode edit\n");
    git(&repo, &["reset", "--hard", "HEAD~1"]);

    effort_and_fast_mode_keep_the_session(&engine, &repo, &state).await;
    a_failed_resume_starts_over(&engine, &repo, &state).await;
    a_dm_asks_before_a_tool_needs_a_yes(&engine, &repo, &state).await;
    a_codex_dm_asks_through_its_hook(&engine, &repo, &state).await;
    a_new_direct_chat_starts_blank(&engine, &repo, &state).await;
    a_channel_lead_starts_fresh_with_its_brief(&engine, &repo, &state).await;
    a_dm_with_opencode(&engine, &repo, &state).await;
}
