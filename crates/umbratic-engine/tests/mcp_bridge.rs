//! End-to-end integration tests for a DM's built-in `--mcp-bridge` and cross-CLI subagents.
#![cfg(unix)]

use std::os::unix::fs::PermissionsExt;
use std::path::Path;
use std::process::{Command, Stdio};
use std::sync::Arc;
use std::time::Duration;

use serde_json::{json, Value};
use umbratic_engine::engine::Engine;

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
mcp_config=""
perm_mode=""
while [ $# -gt 0 ]; do
  case "$1" in
    --resume) session=$2; shift ;;
    --mcp-config) mcp_config=$2; shift ;;
    --permission-mode) perm_mode=$2; shift ;;
  esac
  shift
done
if [ -n "$streamed" ]; then
  # Written to as it runs, it is given its prompt as one line of JSON, and more lines after it.
  IFS= read -r line
  prompt=$(printf '%s\n' "$line" | perl -ne 'if (/"text":"((?:[^"\\]|\\.)*)"/) { $s = $1; $s =~ s/\\(.)/$1 eq "n" ? "\n" : $1 eq "t" ? "\t" : $1/ge; print $s }')
else
  prompt=$(cat)
fi

case "$prompt" in
  *'You are subagent '*)
    printf 'perm=%s\nmcp_config=%s\nport=%s\ntoken=%s\n' \
      "$perm_mode" "$mcp_config" "${UMBRATIC_BRIDGE_PORT:-}" "${UMBRATIC_BRIDGE_TOKEN:-}" \
      > "$UMBRATIC_STAND_IN/subagent_claude.env"
    reply='Read-only Claude subagent completed inspection.'
    ;;
  *)
    printf '%s\n' "$mcp_config" > "$UMBRATIC_STAND_IN/lead_mcp_config.path"
    printf 'UMBRATIC_BRIDGE_PORT=%s\nUMBRATIC_BRIDGE_TOKEN=%s\n' \
      "${UMBRATIC_BRIDGE_PORT:-}" "${UMBRATIC_BRIDGE_TOKEN:-}" \
      > "$UMBRATIC_STAND_IN/bridge.env"
    printf '%s\n%s\n%s\n%s\n%s\n%s\n%s\n' \
      '{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2024-11-05","capabilities":{},"clientInfo":{"name":"claude-standin","version":"1.0"}}}' \
      '{"jsonrpc":"2.0","method":"notifications/initialized"}' \
      '{"jsonrpc":"2.0","id":2,"method":"tools/list","params":{}}' \
      '{"jsonrpc":"2.0","id":3,"method":"tools/call","params":{"name":"umbratic_list_providers","arguments":{}}}' \
      '{"jsonrpc":"2.0","id":4,"method":"tools/call","params":{"name":"umbratic_spawn_agents","arguments":{"agents":[{"provider":"grok","label":"Grok worker","prompt":"Create grok_note.txt"},{"provider":"codex","label":"Codex worker","prompt":"Create codex_note.txt"},{"provider":"claude","read_only":true,"label":"Reader","prompt":"Inspect the workspace read-only"}]}}}' \
      '{"jsonrpc":"2.0","id":5,"method":"tools/call","params":{"name":"umbratic_name_chat","arguments":{"title":"  \"Cross-CLI   subagents.\"\nThree of them."}}}' \
      '{"jsonrpc":"2.0","id":6,"method":"tools/call","params":{"name":"umbratic_name_chat","arguments":{"title":"Something else"}}}' \
      | "$UMBRATIC_BRIDGE_BIN" --mcp-bridge > "$UMBRATIC_STAND_IN/mcp_replies.jsonl"
    if [ -f grok_note.txt ] && [ -f codex_note.txt ]; then
      printf 'files_visible=yes\n' > "$UMBRATIC_STAND_IN/direct_check.log"
    else
      printf 'files_visible=no\n' > "$UMBRATIC_STAND_IN/direct_check.log"
    fi
    reply='@You Spawned Grok, Codex, and read-only Claude subagents.'
    ;;
esac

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
prompt=$(cat)
case " $* " in
  *' resume '*)
    # Its next turn, in the session of its first: what the person wrote to it meanwhile.
    printf '%s' "$prompt" > "$UMBRATIC_STAND_IN/codex_followup.prompt"
    printf 'codex subagent wrote this too\n' > codex_second.txt
    reply='Codex created codex_second.txt.'
    ;;
  *)
    printf 'port=%s\ntoken=%s\n' "${UMBRATIC_BRIDGE_PORT:-}" "${UMBRATIC_BRIDGE_TOKEN:-}" > "$UMBRATIC_STAND_IN/subagent_codex.env"
    printf 'codex subagent wrote this\n' > codex_note.txt
    # It stays at work until the test has written to it.
    waited=0
    while [ ! -e "$UMBRATIC_STAND_IN/codex_go" ] && [ "$waited" -lt 400 ]; do sleep 0.05; waited=$((waited + 1)); done
    reply='Codex created codex_note.txt.'
    ;;
esac
printf '{"type":"thread.started","thread_id":"codex-%s"}\n' "$$"
printf '{"type":"turn.started"}\n'
printf '{"type":"item.completed","item":{"id":"item_1","type":"agent_message","text":"%s"}}\n' "$reply"
printf '{"type":"turn.completed","usage":{"input_tokens":10,"output_tokens":5}}\n'
"#;

const GROK_STAND_IN: &str = r#"#!/bin/sh
case "$1" in
  mcp) echo '[]'; exit 0 ;;
  --version) echo "grok 9.9.9 (0123abcd4567) [stable]"; exit 0 ;;
  models) printf 'You are logged in with grok.com.\n\nDefault model: grok-stand-in\n\nAvailable models:\n  * grok-stand-in (default)\n'; exit 0 ;;
  agent)
    session=grok-$$
    while IFS= read -r line; do
      req_id=$(printf '%s\n' "$line" | python3 -c 'import json,sys; print(json.load(sys.stdin).get("id",""))')
      case "$line" in
        *'"method":"initialize"'*)
          printf '{"jsonrpc":"2.0","id":%s,"result":{"protocolVersion":1,"agentCapabilities":{"loadSession":true,"sessionCapabilities":{"resume":{}}},"_meta":{"agentVersion":"9.9.9","modelState":{"currentModelId":"grok-stand-in","availableModels":[{"modelId":"grok-stand-in","name":"Grok Stand-in","_meta":{"totalContextTokens":256000,"supportsReasoningEffort":true,"reasoningEffort":"high","reasoningEfforts":[{"id":"xhigh","value":"xhigh","label":"Extra High","default":false},{"id":"high","value":"high","label":"High","default":true},{"id":"medium","value":"medium","label":"Medium","default":false},{"id":"low","value":"low","label":"Low","default":false}]}},{"modelId":"grok-small","name":"Grok Small","_meta":{"supportsReasoningEffort":true,"reasoningEffort":"high","reasoningEfforts":[{"id":"high","value":"high","label":"High","default":true},{"id":"medium","value":"medium","label":"Medium","default":false},{"id":"low","value":"low","label":"Low","default":false}]}}]}}}}\n' "$req_id" ;;
        *'"_x.ai/billing"'*)
          printf '{"jsonrpc":"2.0","id":%s,"result":{"config":{"creditUsagePercent":12.0},"subscription_tier":"SuperGrok"}}\n' "$req_id" ;;
        *'"method":"session/new"'*)
          echo "grok $*" >> "$UMBRATIC_STAND_IN/calls.log"
          printf 'port=%s\ntoken=%s\n' "${UMBRATIC_BRIDGE_PORT:-}" "${UMBRATIC_BRIDGE_TOKEN:-}" > "$UMBRATIC_STAND_IN/subagent_grok.env"
          printf '{"jsonrpc":"2.0","id":%s,"result":{"sessionId":"%s"}}\n' "$req_id" "$session" ;;
        *'"method":"session/set_mode"'*|*'"method":"session/set_config_option"'*)
          printf '{"jsonrpc":"2.0","id":%s,"result":{}}\n' "$req_id" ;;
        *'"method":"session/prompt"'*)
          printf 'grok subagent wrote this\n' > grok_note.txt
          reply='Grok created grok_note.txt.'
          printf '{"jsonrpc":"2.0","method":"session/update","params":{"sessionId":"%s","update":{"sessionUpdate":"agent_message_chunk","content":{"type":"text","text":"%s"}}}}\n' "$session" "$reply"
          printf '{"jsonrpc":"2.0","id":%s,"result":{"stopReason":"end_turn"}}\n' "$req_id"
          exit 0 ;;
      esac
    done
    exit 0 ;;
esac
exit 1
"#;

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

async fn wait_idle(engine: &Arc<Engine>, ws_id: &str) -> Value {
    for _ in 0..400 {
        tokio::time::sleep(Duration::from_millis(40)).await;
        let snap = ask(engine, "snapshot", json!({})).await;
        if let Some(ws) = snap["channels"].as_array().and_then(|list| list.iter().find(|w| w["id"] == ws_id)) {
            if ws["working"] == false {
                return ws.clone();
            }
        }
    }
    panic!("channel {ws_id} never became idle");
}

fn run_bridge_cli(bin: &str, port: Option<&str>, token: Option<&str>, requests: &[Value]) -> Vec<Value> {
    let mut cmd = Command::new(bin);
    cmd.arg("--mcp-bridge").stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped());
    match (port, token) {
        (Some(p), Some(t)) => {
            cmd.env("UMBRATIC_BRIDGE_PORT", p).env("UMBRATIC_BRIDGE_TOKEN", t);
        }
        _ => {
            cmd.env_remove("UMBRATIC_BRIDGE_PORT").env_remove("UMBRATIC_BRIDGE_TOKEN");
        }
    }
    let mut child = cmd.spawn().expect("spawn --mcp-bridge");
    {
        use std::io::Write;
        let mut stdin = child.stdin.take().expect("piped stdin");
        for req in requests {
            writeln!(stdin, "{req}").expect("write jsonrpc request");
        }
    }
    let output = child.wait_with_output().expect("wait --mcp-bridge");
    assert!(
        output.status.success(),
        "--mcp-bridge exited {}: {}",
        output.status,
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8(output.stdout)
        .expect("utf8 stdout")
        .lines()
        .filter(|line| !line.trim().is_empty())
        .map(|line| serde_json::from_str::<Value>(line).expect("jsonrpc reply line"))
        .collect()
}

#[tokio::test(flavor = "multi_thread")]
async fn a_dm_spawns_cross_cli_subagents_over_built_in_mcp_bridge() {
    let scratch = tempfile::tempdir().unwrap();
    let bin = scratch.path().join("bin");
    let state = scratch.path().join("state");
    let home = scratch.path().join("home");
    let data = scratch.path().join("data");
    let repo = scratch.path().join("repo");
    for dir in [&bin, &state, &home, &repo] {
        std::fs::create_dir_all(dir).unwrap();
    }

    for (name, body) in [("claude", CLAUDE_STAND_IN), ("codex", CODEX_STAND_IN), ("grok", GROK_STAND_IN)] {
        std::fs::write(bin.join(name), body).unwrap();
        std::fs::set_permissions(bin.join(name), std::fs::Permissions::from_mode(0o755)).unwrap();
    }

    let bridge_bin = env!("CARGO_BIN_EXE_umbratic-engine");
    let prev_path = std::env::var("PATH").unwrap_or_else(|_| "/usr/bin:/bin".to_owned());
    std::env::set_var("PATH", format!("{}:{prev_path}", bin.display()));
    std::env::set_var("HOME", &home);
    std::env::set_var("UMBRATIC_STAND_IN", &state);
    std::env::set_var("UMBRATIC_BRIDGE_BIN", bridge_bin);

    git(&repo, &["init", "-b", "main"]);
    git(&repo, &["config", "user.name", "Test User"]);
    git(&repo, &["config", "user.email", "test@example.com"]);
    std::fs::write(repo.join("README.md"), "base readme\n").unwrap();
    git(&repo, &["add", "README.md"]);
    git(&repo, &["commit", "--no-verify", "-m", "initial commit"]);

    let engine = Engine::start(&data, false).unwrap();
    engine.ready().await;

    let project = ask(&engine, "projects.create", json!({"name": "bridge", "folder": repo})).await;
    let dm = ask(&engine, "dms.create", json!({"projectId": project["id"], "provider": "claude", "model": "default"})).await;
    let ws_id = dm["id"].as_str().unwrap().to_owned();
    assert_eq!(dm["kind"], "dm");

    ask(
        &engine,
        "send",
        json!({"channelId": ws_id, "body": "Coordinate parallel grok, codex, and read-only claude subagents"}),
    )
    .await;

    // While the Codex subagent is at work the person writes to it: that is its next turn, not the lead's.
    let mut codex_at_work = false;
    for _ in 0..400 {
        tokio::time::sleep(Duration::from_millis(40)).await;
        let opened = ask(&engine, "channels.open", json!({"id": ws_id})).await;
        codex_at_work = opened["activity"].as_array().unwrap().iter().any(|doing| doing["handle"] == "subagent-2" && doing["working"] == true);
        if codex_at_work {
            break;
        }
    }
    assert!(codex_at_work, "the Codex subagent never started");
    let written = ask(&engine, "send", json!({"channelId": ws_id, "body": "@subagent-2 Also create codex_second.txt"})).await;
    assert_eq!(written["to"], json!(["subagent-2"]));
    assert_eq!(written["main"], true);
    std::fs::write(state.join("codex_go"), "").unwrap();

    let finished = wait_idle(&engine, &ws_id).await;

    // 1. The agent and its subagents worked in the folder itself: what they wrote is there, and Umbratic made no copy
    //    of the folder, no branch, no commit and no card for it.
    assert!(finished["landing"].is_null(), "{}", finished["landing"]);
    for file in ["grok_note.txt", "codex_note.txt", "codex_second.txt"] {
        assert!(repo.join(file).is_file(), "{file} is not in the folder");
    }
    assert_eq!(git(&repo, &["branch", "--format=%(refname:short)"]), "main");
    assert_eq!(git(&repo, &["rev-list", "--count", "--all"]), "1");
    assert_eq!(git(&repo, &["worktree", "list"]).lines().count(), 1);
    assert!(!data.join("worktrees").exists());

    // 2. The agent saw its subagents' files in the folder as soon as they were done.
    assert_eq!(std::fs::read_to_string(state.join("direct_check.log")).unwrap().trim(), "files_visible=yes");

    // 3. Verify Claude --mcp-config contains UMBRATIC_BRIDGE_BIN and zero secrets.
    let mcp_cfg_path = std::fs::read_to_string(state.join("lead_mcp_config.path")).unwrap();
    let mcp_cfg_raw = std::fs::read_to_string(mcp_cfg_path.trim()).unwrap();
    let mcp_cfg: Value = serde_json::from_str(&mcp_cfg_raw).unwrap();
    assert_eq!(mcp_cfg["mcpServers"]["umbratic"]["command"], bridge_bin);
    assert_eq!(mcp_cfg["mcpServers"]["umbratic"]["args"], json!(["--mcp-bridge"]));

    let bridge_env_raw = std::fs::read_to_string(state.join("bridge.env")).unwrap();
    let mut bridge_port = None;
    let mut bridge_token = None;
    for line in bridge_env_raw.lines() {
        if let Some((k, v)) = line.split_once('=') {
            match k {
                "UMBRATIC_BRIDGE_PORT" => bridge_port = Some(v.to_owned()),
                "UMBRATIC_BRIDGE_TOKEN" => bridge_token = Some(v.to_owned()),
                _ => {}
            }
        }
    }
    let bridge_port = bridge_port.expect("bridge port recorded");
    let bridge_token = bridge_token.expect("bridge token recorded");
    assert!(!bridge_port.is_empty() && !bridge_token.is_empty());
    assert!(!mcp_cfg_raw.contains(&bridge_token));

    // 4. Verify real --mcp-bridge MCP conversation succeeded during the DM run.
    let mcp_replies: Vec<Value> = std::fs::read_to_string(state.join("mcp_replies.jsonl"))
        .unwrap()
        .lines()
        .filter(|line| !line.trim().is_empty())
        .map(|line| serde_json::from_str(line).unwrap())
        .collect();
    assert_eq!(mcp_replies.len(), 6);
    let listed_tools = mcp_replies[1]["result"]["tools"].as_array().unwrap();
    let tool_names: Vec<_> = listed_tools.iter().filter_map(|t| t["name"].as_str()).collect();
    assert_eq!(
        tool_names,
        vec![
            "umbratic_list_providers",
            "umbratic_spawn_agents",
            "umbratic_name_chat",
            "umbratic_list_peers",
            "umbratic_read_peer",
            "umbratic_message_peer",
            "umbratic_add_server",
            "umbratic_read_notes",
            "umbratic_write_notes",
            "umbratic_save_artifact",
            "umbratic_list_artifacts",
        ]
    );
    // It named its chat, as it was told in its brief, once: the second title changed nothing.
    assert_eq!(mcp_replies[4]["result"]["isError"], false, "{}", mcp_replies[4]);
    assert_eq!(finished["name"], "Cross-CLI subagents");
    assert_eq!(mcp_replies[5]["result"]["isError"], false);
    assert!(mcp_replies[5]["result"]["content"][0]["text"].as_str().unwrap().contains("already named Cross-CLI subagents"), "{}", mcp_replies[5]);
    assert_eq!(mcp_replies[2]["result"]["isError"], false);
    assert!(mcp_replies[2]["result"]["content"][0]["text"].as_str().unwrap().contains("grok"));
    assert_eq!(mcp_replies[3]["result"]["isError"], false);
    let spawn_summary = mcp_replies[3]["result"]["content"][0]["text"].as_str().unwrap();
    assert!(spawn_summary.contains("subagent-1 (grok · Grok worker) [ok]"), "{spawn_summary}");
    assert!(spawn_summary.contains("subagent-2 (codex · Codex worker) [ok]"), "{spawn_summary}");
    assert!(spawn_summary.contains("subagent-3 (claude · Reader) [ok]"), "{spawn_summary}");

    // 5. Verify the strict recursion guard on every spawned subagent, and that a read-only one's CLI is told so.
    let claude_sub = std::fs::read_to_string(state.join("subagent_claude.env")).unwrap();
    assert!(claude_sub.contains("perm=plan\n"), "{claude_sub}");
    assert!(claude_sub.contains("mcp_config=\n"), "{claude_sub}");
    assert!(claude_sub.contains("port=\n") && claude_sub.contains("token=\n"), "{claude_sub}");

    for file in ["subagent_codex.env", "subagent_grok.env"] {
        let env_log = std::fs::read_to_string(state.join(file)).unwrap();
        assert!(env_log.contains("port=\n") && env_log.contains("token=\n"), "{file}: {env_log}");
    }

    // 6. Verify real internal Task / Report messages with proper per-subagent Authors.
    let opened = ask(&engine, "channels.open", json!({"id": ws_id})).await;
    let messages = opened["messages"].as_array().unwrap();
    for (handle, provider) in [("subagent-1", "grok"), ("subagent-2", "codex"), ("subagent-3", "claude")] {
        assert!(
            messages.iter().any(|m| m["kind"] == "task" && m["from"] == "lead" && m["to"] == json!([handle])),
            "missing task message for {handle}"
        );
        let report = messages
            .iter()
            .find(|m| m["kind"] == "report" && m["from"] == handle)
            .unwrap_or_else(|| panic!("missing report message for {handle}"));
        assert_eq!(report["author"]["provider"], provider);
        assert_eq!(report["main"], false);
    }

    // What the person wrote to the Codex subagent was its next turn, in the session of its first: its report, and
    // so what the lead was given, says what was asked and what it did about it. The lead had no turn of its own for it.
    let followup = std::fs::read_to_string(state.join("codex_followup.prompt")).unwrap();
    assert!(followup.contains("the person wrote to you directly"), "{followup}");
    assert!(followup.contains("@subagent-2 Also create codex_second.txt"), "{followup}");
    let codex_report = messages.iter().find(|m| m["kind"] == "report" && m["from"] == "subagent-2").unwrap()["body"].as_str().unwrap();
    assert!(
        codex_report.contains("[Note: the person wrote to subagent-2 while it worked: @subagent-2 Also create codex_second.txt]"),
        "{codex_report}"
    );
    assert!(codex_report.starts_with("Codex created codex_note.txt."), "{codex_report}");
    assert!(codex_report.ends_with("Codex created codex_second.txt."), "{codex_report}");
    assert!(spawn_summary.contains("Codex created codex_second.txt."), "{spawn_summary}");
    let calls = std::fs::read_to_string(state.join("calls.log")).unwrap();
    let turns_of = |cli: &str| calls.lines().filter(|line| line.starts_with(cli)).count();
    assert_eq!(turns_of("codex "), 2, "{calls}");
    assert!(calls.lines().any(|line| line.starts_with("codex ") && line.contains(" resume codex-")), "{calls}");
    assert_eq!(turns_of("claude "), 2, "{calls}");

    // 7. Verify bridge token is revoked immediately once the DM run completes.
    let revoked_replies = run_bridge_cli(
        bridge_bin,
        Some(&bridge_port),
        Some(&bridge_token),
        &[
            json!({"jsonrpc": "2.0", "id": 1, "method": "initialize", "params": {"protocolVersion": "2024-11-05"}}),
            json!({"jsonrpc": "2.0", "id": 2, "method": "tools/call", "params": {"name": "umbratic_list_providers", "arguments": {}}}),
        ],
    );
    assert_eq!(revoked_replies.len(), 2);
    assert_eq!(revoked_replies[1]["result"]["isError"], true);

    // 8. Verify --mcp-bridge still answers initialize and tools/list outside a DM, with no tools to list, and a call fails.
    let no_env_replies = run_bridge_cli(
        bridge_bin,
        None,
        None,
        &[
            json!({"jsonrpc": "2.0", "id": 1, "method": "initialize", "params": {"protocolVersion": "2024-11-05"}}),
            json!({"jsonrpc": "2.0", "method": "notifications/initialized"}),
            json!({"jsonrpc": "2.0", "id": 2, "method": "tools/list", "params": {}}),
            json!({"jsonrpc": "2.0", "id": 3, "method": "tools/call", "params": {"name": "umbratic_list_providers", "arguments": {}}}),
        ],
    );
    assert_eq!(no_env_replies.len(), 3);
    assert_eq!(no_env_replies[0]["result"]["serverInfo"]["name"], "umbratic");
    assert_eq!(no_env_replies[1]["result"]["tools"].as_array().unwrap().len(), 0);
    assert_eq!(no_env_replies[2]["result"]["isError"], true);
}
