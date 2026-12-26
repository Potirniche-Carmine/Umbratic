//! End-to-end integration tests for the shared ACP v1 client (Antigravity, and as each moves over, Grok Build and OpenCode).
//! Covers: normal turns (steps + usage), resume (`session/resume` & `session/load` replay filtering), images, stop
//! (`session/cancel` + cancelled permission), lead with per-session `mcpServers` tools, workers (Read/Auto/Full, no
//! bridge server), permission questions answered both ways (Allow / Don't allow), and Antigravity's minimum version check.
#![cfg(unix)]

use std::os::unix::fs::PermissionsExt;
use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use serde_json::{json, Value};
use umbratic_engine::engine::Engine;

/// Reusable Python ACP v1 stand-in server for `agy`.
/// Inspects `$UMBRATIC_ACP_STATE` for test directives (`version`, `mode`, `load_only`, `no_image`, etc.) and writes
/// every received ACP JSON-RPC request to `$UMBRATIC_ACP_STATE/acp.jsonl` so tests can assert exact wire payloads.
const AGY_ACP_STAND_IN: &str = r#"#!/usr/bin/env python3
import json, os, subprocess, sys, time

state = os.environ["UMBRATIC_ACP_STATE"]
args = sys.argv[1:]

def read_flag(name, default=""):
    p = os.path.join(state, name)
    return open(p).read().strip() if os.path.exists(p) else default

if args and args[0] == "--version":
    print(f"agy {read_flag('agy_version', '1.6.0')}")
    sys.exit(0)
if args and args[0] == "models":
    print("stand-in-pro    Stand-in Pro\nstand-in-flash  Stand-in Flash")
    sys.exit(0)
if args and args[0] == "usage":
    print(json.dumps({"status": "SUCCESS", "command": {"name": "usage", "data": {"groups": []}}}))
    sys.exit(0)
if args and args[0] in ("plugin", "mcp"):
    print("[]")
    sys.exit(0)

with open(os.path.join(state, "calls.log"), "a") as f:
    f.write("agy " + " ".join(args) + "\n")

def send(obj):
    sys.stdout.write(json.dumps(obj) + "\n")
    sys.stdout.flush()

def log_rpc(obj):
    with open(os.path.join(state, "acp.jsonl"), "a") as f:
        f.write(json.dumps(obj) + "\n")

session_id = f"agy-{os.getpid()}"
bridge_env = {}
mcp_servers = []
cancelled = False

for raw in sys.stdin:
    raw = raw.strip()
    if not raw:
        continue
    msg = json.loads(raw)
    log_rpc(msg)
    method = msg.get("method")
    req_id = msg.get("id")
    params = msg.get("params") or {}

    if method == "initialize":
        load_only = os.path.exists(os.path.join(state, "load_only"))
        no_image = os.path.exists(os.path.join(state, "no_image"))
        caps = {
            "loadSession": True,
            "promptCapabilities": {"image": not no_image},
            "sessionCapabilities": {
                "additionalDirectories": {},
            },
        }
        if not load_only:
            caps["sessionCapabilities"]["resume"] = {}
        send({"jsonrpc": "2.0", "id": req_id, "result": {"protocolVersion": 1, "agentCapabilities": caps}})

    elif method == "session/new":
        mcp_servers = params.get("mcpServers") or []
        for s in mcp_servers:
            if s.get("name") == "umbratic":
                for e in s.get("env") or []:
                    bridge_env[e["name"]] = str(e["value"])
        send({
            "jsonrpc": "2.0",
            "id": req_id,
            "result": {
                "sessionId": session_id,
                "modes": {
                    "currentModeId": "default",
                    "availableModes": [{"id": "default"}, {"id": "auto"}, {"id": "plan"}, {"id": "accept-edits"}],
                },
                "configOptions": [
                    {"id": "model", "category": "model", "currentValue": "stand-in-pro", "options": [{"value": "stand-in-pro"}, {"value": "stand-in-flash"}]},
                    {"id": "thought_level", "category": "thought_level", "currentValue": "medium", "options": [{"value": "low"}, {"value": "medium"}, {"value": "high"}]},
                ],
            },
        })

    elif method in ("session/resume", "session/load"):
        session_id = params.get("sessionId") or session_id
        mcp_servers = params.get("mcpServers") or []
        for s in mcp_servers:
            if s.get("name") == "umbratic":
                for e in s.get("env") or []:
                    bridge_env[e["name"]] = str(e["value"])
        if method == "session/load":
            # Replay historical chunks that MUST be ignored before session/load resolves.
            send({
                "jsonrpc": "2.0",
                "method": "session/update",
                "params": {"sessionId": session_id, "update": {"sessionUpdate": "agent_message_chunk", "content": {"type": "text", "text": "REPLAYED OLD HISTORY MUST NOT APPEAR"}}},
            })
        send({"jsonrpc": "2.0", "id": req_id, "result": {"sessionId": session_id}})

    elif method in ("session/set_mode", "session/set_config_option"):
        send({"jsonrpc": "2.0", "id": req_id, "result": {}})

    elif method == "session/cancel":
        cancelled = True
        with open(os.path.join(state, "cancelled.flag"), "w") as f:
            f.write(session_id)

    elif method == "session/prompt":
        blocks = params.get("prompt") or []
        text = "\n".join(b.get("text", "") for b in blocks if b.get("type") == "text")
        images = [b for b in blocks if b.get("type") in ("image", "resource_link")]

        if "Ask before pushing" in text:
            # Request permission over ACP
            send({
                "jsonrpc": "2.0",
                "id": 9001,
                "method": "session/request_permission",
                "params": {
                    "sessionId": session_id,
                    "toolCall": {
                        "toolCallId": "perm-call-1",
                        "title": "Run git push",
                        "kind": "execute",
                        "rawInput": {"command": "git push"},
                    },
                    "options": [
                        {"optionId": "allow-once-opt", "name": "Allow once", "kind": "allow_once"},
                        {"optionId": "reject-once-opt", "name": "Deny", "kind": "reject_once"},
                    ],
                },
            })
            # Read response or cancel
            outcome_obj = None
            for reply_raw in sys.stdin:
                reply_raw = reply_raw.strip()
                if not reply_raw:
                    continue
                reply_msg = json.loads(reply_raw)
                log_rpc(reply_msg)
                if reply_msg.get("method") == "session/cancel":
                    cancelled = True
                    with open(os.path.join(state, "cancelled.flag"), "w") as f:
                        f.write(session_id)
                elif reply_msg.get("id") == 9001:
                    outcome_obj = (reply_msg.get("result") or {}).get("outcome") or {}
                    with open(os.path.join(state, "perm_outcome.json"), "w") as f:
                        json.dump(outcome_obj, f)
                    break
            if outcome_obj and outcome_obj.get("outcome") == "selected" and outcome_obj.get("optionId") == "allow-once-opt":
                with open(os.path.join(state, "pushed.txt"), "w") as f:
                    f.write("pushed\n")
                answer = "Pushed the branch."
            elif outcome_obj and outcome_obj.get("outcome") == "cancelled":
                send({"jsonrpc": "2.0", "id": req_id, "result": {"stopReason": "cancelled"}})
                sys.exit(0)
            else:
                answer = "You did not allow the push."
            send({"jsonrpc": "2.0", "method": "session/update", "params": {"sessionId": session_id, "update": {"sessionUpdate": "agent_message_chunk", "content": {"type": "text", "text": answer}}}})
            send({"jsonrpc": "2.0", "id": req_id, "result": {"stopReason": "end_turn"}})
            sys.exit(0)

        if "Wait until stopped" in text:
            with open(os.path.join(state, "running.flag"), "w") as f:
                f.write(str(os.getpid()))
            for reply_raw in sys.stdin:
                reply_raw = reply_raw.strip()
                if not reply_raw:
                    continue
                reply_msg = json.loads(reply_raw)
                log_rpc(reply_msg)
                if reply_msg.get("method") == "session/cancel":
                    with open(os.path.join(state, "cancelled.flag"), "w") as f:
                        f.write(session_id)
                    send({"jsonrpc": "2.0", "id": req_id, "result": {"stopReason": "cancelled"}})
                    sys.exit(0)
            sys.exit(0)

        if "Lead start a worker task" in text:
            env = dict(os.environ)
            env.update(bridge_env)
            reqs = "\n".join([
                json.dumps({"jsonrpc": "2.0", "id": 1, "method": "initialize", "params": {"protocolVersion": "2024-11-05", "capabilities": {}, "clientInfo": {"name": "agy-acp", "version": "1.0"}}}),
                json.dumps({"jsonrpc": "2.0", "method": "notifications/initialized"}),
                json.dumps({"jsonrpc": "2.0", "id": 2, "method": "tools/call", "params": {"name": "start_task", "arguments": {"title": "ACP task", "prompt": "Worker do ACP task.", "writes": False}}}),
            ]) + "\n"
            proc = subprocess.run([os.environ["UMBRATIC_BRIDGE_BIN"], "--mcp-bridge"], input=reqs, text=True, capture_output=True, env=env)
            with open(os.path.join(state, "lead_bridge.out"), "w") as f:
                f.write(proc.stdout)
            answer = "Started the ACP worker task."
        elif "reply with only NOTHING." in text:
            answer = "NOTHING"
        elif "Worker do ACP task." in text:
            with open(os.path.join(state, "worker_mcp.json"), "w") as f:
                json.dump(mcp_servers, f)
            answer = "Worker finished ACP task."
        elif images:
            with open(os.path.join(state, "images.json"), "w") as f:
                json.dump(images, f)
            answer = f"Saw {len(images)} image(s) of type {images[0].get('type')}."
        else:
            # Emit tool step + usage + message
            send({"jsonrpc": "2.0", "method": "session/update", "params": {"sessionId": session_id, "update": {"sessionUpdate": "tool_call", "toolCallId": "tc-1", "title": "Read README.md", "kind": "read", "status": "in_progress", "rawInput": {"file_path": "README.md"}}}})
            send({"jsonrpc": "2.0", "method": "session/update", "params": {"sessionId": session_id, "update": {"sessionUpdate": "tool_call_update", "toolCallId": "tc-1", "status": "completed", "content": [{"type": "content", "content": {"type": "text", "text": "hello"}}]}}})
            send({"jsonrpc": "2.0", "method": "session/update", "params": {"sessionId": session_id, "update": {"sessionUpdate": "usage_update", "used": 4200, "size": 200000}}})
            answer = f"ACP reply in {session_id}."

        send({"jsonrpc": "2.0", "method": "session/update", "params": {"sessionId": session_id, "update": {"sessionUpdate": "agent_message_chunk", "content": {"type": "text", "text": answer}}}})
        send({"jsonrpc": "2.0", "id": req_id, "result": {"stopReason": "end_turn"}})
        sys.exit(0)
"#;

async fn ask(engine: &Arc<Engine>, method: &str, params: Value) -> Value {
    engine.call(method, &params).await.unwrap_or_else(|e| panic!("{method}: {e}"))
}

async fn wait_idle(engine: &Arc<Engine>, id: &str) -> Value {
    for _ in 0..400 {
        tokio::time::sleep(Duration::from_millis(25)).await;
        let snap = ask(engine, "snapshot", json!({})).await;
        if let Some(ch) = snap["channels"].as_array().and_then(|l| l.iter().find(|c| c["id"] == id)) {
            if ch["working"] == false {
                return ch.clone();
            }
        }
    }
    panic!("channel {id} never became idle");
}

async fn wait_asking(engine: &Arc<Engine>, id: &str) -> Value {
    for _ in 0..400 {
        tokio::time::sleep(Duration::from_millis(25)).await;
        let snap = ask(engine, "snapshot", json!({})).await;
        if let Some(ch) = snap["channels"].as_array().and_then(|l| l.iter().find(|c| c["id"] == id)) {
            if !ch["asking"].is_null() {
                return ch["asking"].clone();
            }
        }
    }
    panic!("channel {id} never asked for permission");
}

fn read_rpcs(state: &Path) -> Vec<Value> {
    let raw = std::fs::read_to_string(state.join("acp.jsonl")).unwrap_or_default();
    raw.lines().filter(|l| !l.trim().is_empty()).map(|l| serde_json::from_str(l).unwrap()).collect()
}

fn clear_rpcs(state: &Path) {
    let _ = std::fs::remove_file(state.join("acp.jsonl"));
}

const GROK_ACP_STAND_IN: &str = r#"#!/usr/bin/env python3
import json, os, subprocess, sys

state = os.environ["UMBRATIC_ACP_STATE"]
args = sys.argv[1:]

if args and args[0] == "--version":
    print("grok 9.9.9 (0123abcd4567) [stable]")
    sys.exit(0)
if args and args[0] == "models":
    print("You are logged in with grok.com.\n\nDefault model: grok-stand-in\n\nAvailable models:\n  * grok-stand-in (default)\n")
    sys.exit(0)
if args and args[0] in ("plugin", "mcp"):
    print("[]")
    sys.exit(0)

with open(os.path.join(state, "grok_calls.log"), "a") as f:
    f.write("grok " + " ".join(args) + "\n")
if "GROK_CONFIG" in os.environ:
    with open(os.path.join(state, "grok_config.env"), "w") as f:
        f.write(os.environ["GROK_CONFIG"])

def send(obj):
    sys.stdout.write(json.dumps(obj) + "\n")
    sys.stdout.flush()

def log_rpc(obj):
    with open(os.path.join(state, "grok_acp.jsonl"), "a") as f:
        f.write(json.dumps(obj) + "\n")

session_id = f"grok-{os.getpid()}"
bridge_env = {}
mcp_servers = []

for raw in sys.stdin:
    raw = raw.strip()
    if not raw:
        continue
    msg = json.loads(raw)
    log_rpc(msg)
    method = msg.get("method")
    req_id = msg.get("id")
    params = msg.get("params") or {}

    if method == "initialize":
        load_only = os.path.exists(os.path.join(state, "load_only"))
        caps = {
            "loadSession": True,
            "promptCapabilities": {"image": True},
            "sessionCapabilities": {"additionalDirectories": {}},
        }
        if not load_only:
            caps["sessionCapabilities"]["resume"] = {}
        send({
            "jsonrpc": "2.0",
            "id": req_id,
            "result": {
                "protocolVersion": 1,
                "agentCapabilities": caps,
                "_meta": {
                    "agentVersion": "9.9.9",
                    "modelState": {
                        "currentModelId": "grok-stand-in",
                        "availableModels": [{
                            "modelId": "grok-stand-in",
                            "name": "Grok Stand-in",
                            "_meta": {"totalContextTokens": 256000, "supportsReasoningEffort": True, "reasoningEffort": "high", "reasoningEfforts": [{"id": "low", "value": "low"}, {"id": "high", "value": "high"}]},
                        }],
                    },
                },
            },
        })
    elif method == "_x.ai/billing":
        send({"jsonrpc": "2.0", "id": req_id, "result": {"config": {"creditUsagePercent": 10.0}, "subscription_tier": "SuperGrok"}})
    elif method == "session/new":
        mcp_servers = params.get("mcpServers") or []
        for s in mcp_servers:
            if s.get("name") == "umbratic":
                for e in s.get("env") or []:
                    bridge_env[e["name"]] = str(e["value"])
        send({
            "jsonrpc": "2.0",
            "id": req_id,
            "result": {
                "sessionId": session_id,
                "modes": {"currentModeId": "default", "availableModes": [{"id": "default"}, {"id": "auto"}, {"id": "plan"}, {"id": "bypassPermissions"}]},
                "configOptions": [{"id": "thought_level", "category": "thought_level", "currentValue": "medium", "options": [{"value": "low"}, {"value": "high"}]}],
            },
        })
    elif method in ("session/resume", "session/load"):
        session_id = params.get("sessionId") or session_id
        mcp_servers = params.get("mcpServers") or []
        for s in mcp_servers:
            if s.get("name") == "umbratic":
                for e in s.get("env") or []:
                    bridge_env[e["name"]] = str(e["value"])
        if method == "session/load":
            send({"jsonrpc": "2.0", "method": "session/update", "params": {"sessionId": session_id, "update": {"sessionUpdate": "agent_message_chunk", "content": {"type": "text", "text": "REPLAYED GROK HISTORY"}}}})
        send({"jsonrpc": "2.0", "id": req_id, "result": {"sessionId": session_id}})
    elif method in ("session/set_mode", "session/set_config_option"):
        send({"jsonrpc": "2.0", "id": req_id, "result": {}})
    elif method == "session/cancel":
        with open(os.path.join(state, "grok_cancelled.flag"), "w") as f:
            f.write(session_id)
    elif method == "session/prompt":
        blocks = params.get("prompt") or []
        text = "\n".join(b.get("text", "") for b in blocks if b.get("type") == "text")
        images = [b for b in blocks if b.get("type") in ("image", "resource_link")]
        if text.strip() == "/compact":
            send({"jsonrpc": "2.0", "method": "session/update", "params": {"sessionId": session_id, "update": {"sessionUpdate": "usage_update", "used": 1200, "size": 256000}}})
            send({"jsonrpc": "2.0", "id": req_id, "result": {"stopReason": "end_turn"}})
            sys.exit(0)
        if "Ask before deploying" in text:
            send({
                "jsonrpc": "2.0",
                "id": 7001,
                "method": "session/request_permission",
                "params": {
                    "sessionId": session_id,
                    "toolCall": {"toolCallId": "g-perm-1", "title": "Run deploy", "kind": "execute", "rawInput": {"command": "deploy.sh"}},
                    "options": [
                        {"optionId": "g-allow", "name": "Allow", "kind": "allow_once"},
                        {"optionId": "g-deny", "name": "Deny", "kind": "reject_once"},
                    ],
                },
            })
            outcome_obj = None
            for reply_raw in sys.stdin:
                reply_raw = reply_raw.strip()
                if not reply_raw:
                    continue
                reply_msg = json.loads(reply_raw)
                log_rpc(reply_msg)
                if reply_msg.get("id") == 7001:
                    outcome_obj = (reply_msg.get("result") or {}).get("outcome") or {}
                    with open(os.path.join(state, "grok_perm.json"), "w") as f:
                        json.dump(outcome_obj, f)
                    break
            if outcome_obj and outcome_obj.get("optionId") == "g-allow":
                answer = "Deployed."
            elif outcome_obj and outcome_obj.get("outcome") == "cancelled":
                send({"jsonrpc": "2.0", "id": req_id, "result": {"stopReason": "cancelled"}})
                sys.exit(0)
            else:
                answer = "Deploy denied."
            send({"jsonrpc": "2.0", "method": "session/update", "params": {"sessionId": session_id, "update": {"sessionUpdate": "agent_message_chunk", "content": {"type": "text", "text": answer}}}})
            send({"jsonrpc": "2.0", "id": req_id, "result": {"stopReason": "end_turn"}})
            sys.exit(0)
        if "Wait until stopped" in text:
            with open(os.path.join(state, "grok_running.flag"), "w") as f:
                f.write(str(os.getpid()))
            for reply_raw in sys.stdin:
                reply_raw = reply_raw.strip()
                if not reply_raw:
                    continue
                reply_msg = json.loads(reply_raw)
                if reply_msg.get("method") == "session/cancel":
                    with open(os.path.join(state, "grok_cancelled.flag"), "w") as f:
                        f.write(session_id)
                    send({"jsonrpc": "2.0", "id": req_id, "result": {"stopReason": "cancelled"}})
                    sys.exit(0)
            sys.exit(0)
        if "Lead start a grok task" in text:
            env = dict(os.environ)
            env.update(bridge_env)
            reqs = "\n".join([
                json.dumps({"jsonrpc": "2.0", "id": 1, "method": "initialize", "params": {"protocolVersion": "2024-11-05", "capabilities": {}, "clientInfo": {"name": "grok-acp", "version": "1.0"}}}),
                json.dumps({"jsonrpc": "2.0", "method": "notifications/initialized"}),
                json.dumps({"jsonrpc": "2.0", "id": 2, "method": "tools/call", "params": {"name": "start_task", "arguments": {"title": "Grok ACP task", "prompt": "Worker do grok task.", "writes": False}}}),
            ]) + "\n"
            subprocess.run([os.environ["UMBRATIC_BRIDGE_BIN"], "--mcp-bridge"], input=reqs, text=True, capture_output=True, env=env)
            answer = "Started Grok worker task."
        elif "reply with only NOTHING." in text:
            answer = "NOTHING"
        elif "Worker do grok task." in text:
            with open(os.path.join(state, "grok_worker_mcp.json"), "w") as f:
                json.dump(mcp_servers, f)
            answer = "Grok worker finished."
        elif images:
            answer = f"Grok saw {len(images)} {images[0].get('type')} block."
        else:
            send({"jsonrpc": "2.0", "method": "session/update", "params": {"sessionId": session_id, "update": {"sessionUpdate": "usage_update", "used": 9500, "size": 256000}}})
            answer = f"Grok ACP reply in {session_id}."
        send({"jsonrpc": "2.0", "method": "session/update", "params": {"sessionId": session_id, "update": {"sessionUpdate": "agent_message_chunk", "content": {"type": "text", "text": answer}}}})
        send({"jsonrpc": "2.0", "id": req_id, "result": {"stopReason": "end_turn"}})
        sys.exit(0)
"#;

async fn grok_acp_scenarios(engine: &Arc<Engine>, repo: &Path, state: &Path) {
    let project = ask(engine, "projects.create", json!({"name": "grok-acp", "folder": repo})).await;
    let dm = ask(engine, "dms.create", json!({"projectId": project["id"], "provider": "grok", "model": "grok-stand-in"})).await;
    let dm_id = dm["id"].as_str().unwrap().to_owned();

    // 1. Normal turn + GROK_CONFIG retry overlay + usage + per-session mcpServers
    ask(engine, "send", json!({"channelId": dm_id, "body": "Hello Grok ACP"})).await;
    let ch = wait_idle(engine, &dm_id).await;
    assert_eq!(ch["context"]["used"], 9500, "{ch}");
    assert_eq!(ch["context"]["window"], 256000, "{ch}");
    let cfg = std::fs::read_to_string(state.join("grok_config.env")).unwrap();
    assert!(cfg.contains("\"rate_limit_retry_threshold\":15"), "{cfg}");

    // 2. Resume via session/resume and session/load (replayed history ignored)
    ask(engine, "send", json!({"channelId": dm_id, "body": "Resume grok"})).await;
    wait_idle(engine, &dm_id).await;
    std::fs::write(state.join("load_only"), "1").unwrap();
    ask(engine, "send", json!({"channelId": dm_id, "body": "Load grok"})).await;
    wait_idle(engine, &dm_id).await;
    let opened = ask(engine, "channels.open", json!({"id": dm_id})).await;
    let body = opened["messages"].as_array().unwrap().last().unwrap()["body"].as_str().unwrap().to_owned();
    assert!(!body.contains("REPLAYED GROK HISTORY"), "{body}");
    std::fs::remove_file(state.join("load_only")).unwrap();

    // 3. Images
    let tiny_png = "data:image/png;base64,iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mNk+A8AAQUBAScY42YAAAAASUVORK5CYII=";
    ask(engine, "send", json!({"channelId": dm_id, "body": "Inspect image", "images": [{"uri": tiny_png, "mediaType": "image/png"}]})).await;
    wait_idle(engine, &dm_id).await;
    let opened = ask(engine, "channels.open", json!({"id": dm_id})).await;
    let body = opened["messages"].as_array().unwrap().last().unwrap()["body"].as_str().unwrap().to_owned();
    assert!(body.contains("Grok saw 1 image block."), "{body}");

    // 4. Permissions: Allow, Don't allow, and Stop mid-question
    ask(engine, "send", json!({"channelId": dm_id, "body": "Ask before deploying"})).await;
    let asking = wait_asking(engine, &dm_id).await;
    assert_eq!(asking["detail"], "deploy.sh", "{asking}");
    ask(engine, "channels.allow", json!({"channelId": dm_id, "id": asking["id"], "allow": true})).await;
    wait_idle(engine, &dm_id).await;
    let perm: Value = serde_json::from_str(&std::fs::read_to_string(state.join("grok_perm.json")).unwrap()).unwrap();
    assert_eq!(perm, json!({"outcome": "selected", "optionId": "g-allow"}));

    ask(engine, "send", json!({"channelId": dm_id, "body": "Ask before deploying"})).await;
    let asking = wait_asking(engine, &dm_id).await;
    ask(engine, "channels.allow", json!({"channelId": dm_id, "id": asking["id"], "allow": false})).await;
    wait_idle(engine, &dm_id).await;
    let perm: Value = serde_json::from_str(&std::fs::read_to_string(state.join("grok_perm.json")).unwrap()).unwrap();
    assert_eq!(perm, json!({"outcome": "selected", "optionId": "g-deny"}));

    let _ = std::fs::remove_file(state.join("grok_perm.json"));
    ask(engine, "send", json!({"channelId": dm_id, "body": "Ask before deploying"})).await;
    wait_asking(engine, &dm_id).await;
    ask(engine, "stop", json!({"channelId": dm_id})).await;
    wait_idle(engine, &dm_id).await;
    for _ in 0..80 {
        if state.join("grok_perm.json").exists() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    let perm: Value = serde_json::from_str(&std::fs::read_to_string(state.join("grok_perm.json")).unwrap()).unwrap();
    assert_eq!(perm, json!({"outcome": "cancelled"}));

    // 5. Stop during active turn sends session/cancel
    let _ = std::fs::remove_file(state.join("grok_running.flag"));
    let _ = std::fs::remove_file(state.join("grok_cancelled.flag"));
    ask(engine, "send", json!({"channelId": dm_id, "body": "Wait until stopped"})).await;
    for _ in 0..200 {
        if state.join("grok_running.flag").exists() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    ask(engine, "stop", json!({"channelId": dm_id})).await;
    wait_idle(engine, &dm_id).await;
    for _ in 0..80 {
        if state.join("grok_cancelled.flag").exists() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert!(state.join("grok_cancelled.flag").exists());

    // 6. Compact over ACP updates usage
    let compacted = ask(engine, "channels.compact", json!({"id": dm_id})).await;
    assert_eq!(compacted["used"], 1200, "{compacted}");

    // 7. Lead with tools + worker (no bridge MCP on worker)
    let ch = ask(engine, "channels.create", json!({"projectId": project["id"]})).await;
    let ch_id = ch["id"].as_str().unwrap().to_owned();
    let seat = json!({"provider": "grok", "model": "grok-stand-in", "effort": "default"});
    ask(engine, "team.set", json!({"lead": seat, "workers": [seat], "reviewer": null, "review": false, "access": "auto"})).await;
    ask(engine, "send", json!({"channelId": ch_id, "body": "Lead start a grok task"})).await;
    wait_idle(engine, &ch_id).await;
    let worker_mcp: Value = serde_json::from_str(&std::fs::read_to_string(state.join("grok_worker_mcp.json")).unwrap()).unwrap();
    assert!(!worker_mcp.as_array().unwrap().iter().any(|s| s["name"] == "umbratic"), "{worker_mcp}");
}

async fn antigravity_acp_scenarios(engine: Arc<Engine>, repo: std::path::PathBuf, home: std::path::PathBuf, state: std::path::PathBuf) {
    // 1. Normal turn: streams steps, usage, and saves ACP session id.
    let project = ask(&engine, "projects.create", json!({"name": "agy-acp", "folder": repo})).await;
    let dm = ask(&engine, "dms.create", json!({"projectId": project["id"], "provider": "antigravity", "model": "stand-in-pro"})).await;
    let dm_id = dm["id"].as_str().unwrap().to_owned();
    clear_rpcs(&state);
    ask(&engine, "send", json!({"channelId": dm_id, "body": "Say hello over ACP"})).await;
    let ch = wait_idle(&engine, &dm_id).await;
    assert_eq!(ch["context"]["used"], 4200, "{ch}");
    assert_eq!(ch["context"]["window"], 200000, "{ch}");
    assert_eq!(ch["context"]["hasSession"], true, "{ch}");
    let opened = ask(&engine, "channels.open", json!({"id": dm_id})).await;
    let last_body = opened["messages"].as_array().unwrap().last().unwrap()["body"].as_str().unwrap().to_owned();
    assert!(last_body.starts_with("ACP reply in agy-"), "{last_body}");
    let rpcs = read_rpcs(&state);
    assert!(rpcs.iter().any(|r| r["method"] == "initialize"));
    assert!(rpcs.iter().any(|r| r["method"] == "session/new"));
    assert!(rpcs.iter().any(|r| r["method"] == "session/set_mode" && r["params"]["modeId"] == "auto"));
    // Verify per-session mcpServers carries umbratic bridge (no global ~/.gemini registration).
    let session_new = rpcs.iter().find(|r| r["method"] == "session/new").unwrap();
    let servers = session_new["params"]["mcpServers"].as_array().unwrap();
    assert!(servers.iter().any(|s| s["name"] == "umbratic"), "{servers:?}");
    assert!(!home.join(".gemini/config/mcp_config.json").exists(), "should not globally register MCP");

    // 2. Resume via session/resume, then resume via session/load (ensuring replayed history is ignored).
    clear_rpcs(&state);
    ask(&engine, "send", json!({"channelId": dm_id, "body": "Follow up via resume"})).await;
    wait_idle(&engine, &dm_id).await;
    let rpcs = read_rpcs(&state);
    assert!(rpcs.iter().any(|r| r["method"] == "session/resume"), "{rpcs:?}");

    std::fs::write(state.join("load_only"), "1").unwrap();
    clear_rpcs(&state);
    ask(&engine, "send", json!({"channelId": dm_id, "body": "Follow up via load"})).await;
    wait_idle(&engine, &dm_id).await;
    let rpcs = read_rpcs(&state);
    assert!(rpcs.iter().any(|r| r["method"] == "session/load"), "{rpcs:?}");
    let opened = ask(&engine, "channels.open", json!({"id": dm_id})).await;
    let body = opened["messages"].as_array().unwrap().last().unwrap()["body"].as_str().unwrap().to_owned();
    assert!(!body.contains("REPLAYED OLD HISTORY"), "history replay leaked into reply: {body}");
    std::fs::remove_file(state.join("load_only")).unwrap();

    // 3. Images: base64 image block when supported, resource_link fallback when unsupported.
    let tiny_png = "data:image/png;base64,iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mNk+A8AAQUBAScY42YAAAAASUVORK5CYII=";
    ask(&engine, "send", json!({"channelId": dm_id, "body": "Look at this picture", "images": [{"uri": tiny_png, "mediaType": "image/png"}]})).await;
    wait_idle(&engine, &dm_id).await;
    let opened = ask(&engine, "channels.open", json!({"id": dm_id})).await;
    let body = opened["messages"].as_array().unwrap().last().unwrap()["body"].as_str().unwrap().to_owned();
    assert!(body.contains("Saw 1 image(s) of type image."), "{body}");

    std::fs::write(state.join("no_image"), "1").unwrap();
    ask(&engine, "send", json!({"channelId": dm_id, "body": "Look at fallback picture", "images": [{"uri": tiny_png, "mediaType": "image/png"}]})).await;
    wait_idle(&engine, &dm_id).await;
    let opened = ask(&engine, "channels.open", json!({"id": dm_id})).await;
    let body = opened["messages"].as_array().unwrap().last().unwrap()["body"].as_str().unwrap().to_owned();
    assert!(body.contains("Saw 1 image(s) of type resource_link."), "{body}");
    std::fs::remove_file(state.join("no_image")).unwrap();

    // 4. Permission question answered both ways (Allow -> allow_once, Don't allow -> reject_once) + stopped mid-question (cancelled).
    ask(&engine, "send", json!({"channelId": dm_id, "body": "Ask before pushing"})).await;
    let asking = wait_asking(&engine, &dm_id).await;
    assert_eq!(asking["detail"], "git push", "{asking}");
    ask(&engine, "channels.allow", json!({"channelId": dm_id, "id": asking["id"], "allow": true})).await;
    let done = wait_idle(&engine, &dm_id).await;
    assert!(done["asking"].is_null());
    assert!(state.join("pushed.txt").exists());
    let perm_out: Value = serde_json::from_str(&std::fs::read_to_string(state.join("perm_outcome.json")).unwrap()).unwrap();
    assert_eq!(perm_out, json!({"outcome": "selected", "optionId": "allow-once-opt"}));
    std::fs::remove_file(state.join("pushed.txt")).unwrap();

    ask(&engine, "send", json!({"channelId": dm_id, "body": "Ask before pushing"})).await;
    let asking = wait_asking(&engine, &dm_id).await;
    ask(&engine, "channels.allow", json!({"channelId": dm_id, "id": asking["id"], "allow": false})).await;
    wait_idle(&engine, &dm_id).await;
    assert!(!state.join("pushed.txt").exists());
    let perm_out: Value = serde_json::from_str(&std::fs::read_to_string(state.join("perm_outcome.json")).unwrap()).unwrap();
    assert_eq!(perm_out, json!({"outcome": "selected", "optionId": "reject-once-opt"}));

    // Stop while a permission prompt is pending sends cancelled outcome + session/cancel.
    let _ = std::fs::remove_file(state.join("cancelled.flag"));
    let _ = std::fs::remove_file(state.join("perm_outcome.json"));
    ask(&engine, "send", json!({"channelId": dm_id, "body": "Ask before pushing"})).await;
    wait_asking(&engine, &dm_id).await;
    ask(&engine, "stop", json!({"channelId": dm_id})).await;
    let stopped = wait_idle(&engine, &dm_id).await;
    assert!(stopped["asking"].is_null());
    assert!(!state.join("pushed.txt").exists());
    for _ in 0..80 {
        if state.join("perm_outcome.json").exists() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    let perm_out: Value = serde_json::from_str(&std::fs::read_to_string(state.join("perm_outcome.json")).unwrap()).unwrap();
    assert_eq!(perm_out, json!({"outcome": "cancelled"}));

    // 5. Stop during an active turn sends session/cancel cleanly.
    let _ = std::fs::remove_file(state.join("running.flag"));
    let _ = std::fs::remove_file(state.join("cancelled.flag"));
    ask(&engine, "send", json!({"channelId": dm_id, "body": "Wait until stopped"})).await;
    for _ in 0..200 {
        if state.join("running.flag").exists() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert!(state.join("running.flag").exists());
    ask(&engine, "stop", json!({"channelId": dm_id})).await;
    wait_idle(&engine, &dm_id).await;
    for _ in 0..80 {
        if state.join("cancelled.flag").exists() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert!(state.join("cancelled.flag").exists(), "stop did not send session/cancel");

    // 6. Lead with tools + worker (no bridge server in worker's mcpServers).
    let ch = ask(&engine, "channels.create", json!({"projectId": project["id"]})).await;
    let ch_id = ch["id"].as_str().unwrap().to_owned();
    let seat = json!({"provider": "antigravity", "model": "stand-in-pro", "effort": "default"});
    ask(&engine, "team.set", json!({"lead": seat, "workers": [seat], "reviewer": null, "review": false, "access": "auto"})).await;
    ask(&engine, "send", json!({"channelId": ch_id, "body": "Lead start a worker task"})).await;
    wait_idle(&engine, &ch_id).await;
    let worker_mcp: Value = serde_json::from_str(&std::fs::read_to_string(state.join("worker_mcp.json")).unwrap()).unwrap();
    assert!(!worker_mcp.as_array().unwrap().iter().any(|s| s["name"] == "umbratic"), "worker must not get bridge MCP: {worker_mcp}");

    // 7. Minimum Antigravity version check rejects versions below 1.5.0 with an upgrade note.
    std::fs::write(state.join("agy_version"), "1.4.9").unwrap();
    ask(&engine, "providers.refresh", json!({})).await;
    ask(&engine, "send", json!({"channelId": dm_id, "body": "Try on old agy"})).await;
    wait_idle(&engine, &dm_id).await;
    let opened = ask(&engine, "channels.open", json!({"id": dm_id})).await;
    let err_msg = opened["messages"].as_array().unwrap().last().unwrap()["body"].as_str().unwrap().to_owned();
    assert!(err_msg.contains("1.5.0") && err_msg.contains("Update"), "{err_msg}");
    std::fs::remove_file(state.join("agy_version")).unwrap();
}

const OPENCODE_ACP_STAND_IN: &str = r#"#!/usr/bin/env python3
import json, os, subprocess, sys

state = os.environ["UMBRATIC_ACP_STATE"]
args = sys.argv[1:]

if args and args[0] == "--version":
    print("opencode v2.9.9")
    sys.exit(0)
if args and args[0] == "models":
    print("ollama/qwen3-coder\nopencode/big-pickle")
    sys.exit(0)
if args and args[0] == "auth":
    print("[]")
    sys.exit(0)
if args and args[0] == "api":
    print(json.dumps({"data": [{"id": "qwen3-coder", "providerID": "ollama", "variants": [{"id": "high"}], "limit": {"context": 262144}}]}))
    sys.exit(0)

with open(os.path.join(state, "oc_calls.log"), "a") as f:
    f.write("opencode " + " ".join(args) + "\n")
if "OPENCODE_CONFIG_CONTENT" in os.environ:
    with open(os.path.join(state, "oc_config.json"), "w") as f:
        f.write(os.environ["OPENCODE_CONFIG_CONTENT"])

def send(obj):
    sys.stdout.write(json.dumps(obj) + "\n")
    sys.stdout.flush()

session_id = f"oc-{os.getpid()}"
bridge_env = {}
mcp_servers = []

for raw in sys.stdin:
    raw = raw.strip()
    if not raw:
        continue
    msg = json.loads(raw)
    method = msg.get("method")
    req_id = msg.get("id")
    params = msg.get("params") or {}

    if method == "initialize":
        load_only = os.path.exists(os.path.join(state, "load_only"))
        caps = {
            "loadSession": True,
            "promptCapabilities": {"image": True},
            "sessionCapabilities": {"additionalDirectories": {}},
        }
        if not load_only:
            caps["sessionCapabilities"]["resume"] = {}
        send({"jsonrpc": "2.0", "id": req_id, "result": {"protocolVersion": 1, "agentCapabilities": caps}})
    elif method == "session/new":
        mcp_servers = params.get("mcpServers") or []
        for s in mcp_servers:
            if s.get("name") == "umbratic":
                for e in s.get("env") or []:
                    bridge_env[e["name"]] = str(e["value"])
        send({
            "jsonrpc": "2.0",
            "id": req_id,
            "result": {
                "sessionId": session_id,
                "configOptions": [
                    {"id": "model", "category": "model", "currentValue": "opencode/big-pickle", "options": [{"value": "ollama/qwen3-coder"}, {"value": "opencode/big-pickle"}]},
                    {"id": "effort", "category": "thought_level", "currentValue": "default", "options": [{"value": "default"}, {"value": "high"}]},
                ],
            },
        })
    elif method in ("session/resume", "session/load"):
        session_id = params.get("sessionId") or session_id
        mcp_servers = params.get("mcpServers") or []
        for s in mcp_servers:
            if s.get("name") == "umbratic":
                for e in s.get("env") or []:
                    bridge_env[e["name"]] = str(e["value"])
        if method == "session/load":
            send({"jsonrpc": "2.0", "method": "session/update", "params": {"sessionId": session_id, "update": {"sessionUpdate": "agent_message_chunk", "content": {"type": "text", "text": "REPLAYED OPENCODE HISTORY"}}}})
        send({"jsonrpc": "2.0", "id": req_id, "result": {"sessionId": session_id}})
    elif method in ("session/set_mode", "session/set_config_option"):
        send({"jsonrpc": "2.0", "id": req_id, "result": {}})
    elif method == "session/cancel":
        with open(os.path.join(state, "oc_cancelled.flag"), "w") as f:
            f.write(session_id)
    elif method == "session/prompt":
        blocks = params.get("prompt") or []
        text = "\n".join(b.get("text", "") for b in blocks if b.get("type") == "text")
        images = [b for b in blocks if b.get("type") in ("image", "resource_link")]
        if "Ask before running rm" in text:
            send({
                "jsonrpc": "2.0",
                "id": 8001,
                "method": "session/request_permission",
                "params": {
                    "sessionId": session_id,
                    "toolCall": {"toolCallId": "oc-perm-1", "title": "Run rm -rf dist", "kind": "execute", "rawInput": {"command": "rm -rf dist"}},
                    "options": [
                        {"optionId": "oc-allow", "name": "Allow", "kind": "allow_once"},
                        {"optionId": "oc-deny", "name": "Deny", "kind": "reject_once"},
                    ],
                },
            })
            outcome_obj = None
            for reply_raw in sys.stdin:
                reply_raw = reply_raw.strip()
                if not reply_raw:
                    continue
                reply_msg = json.loads(reply_raw)
                if reply_msg.get("id") == 8001:
                    outcome_obj = (reply_msg.get("result") or {}).get("outcome") or {}
                    with open(os.path.join(state, "oc_perm.json"), "w") as f:
                        json.dump(outcome_obj, f)
                    break
            if outcome_obj and outcome_obj.get("optionId") == "oc-allow":
                answer = "Cleaned dist."
            elif outcome_obj and outcome_obj.get("outcome") == "cancelled":
                send({"jsonrpc": "2.0", "id": req_id, "result": {"stopReason": "cancelled"}})
                sys.exit(0)
            else:
                answer = "Clean denied."
            send({"jsonrpc": "2.0", "method": "session/update", "params": {"sessionId": session_id, "update": {"sessionUpdate": "agent_message_chunk", "content": {"type": "text", "text": answer}}}})
            send({"jsonrpc": "2.0", "id": req_id, "result": {"stopReason": "end_turn"}})
            sys.exit(0)
        if "Wait until stopped" in text:
            with open(os.path.join(state, "oc_running.flag"), "w") as f:
                f.write(str(os.getpid()))
            for reply_raw in sys.stdin:
                reply_raw = reply_raw.strip()
                if not reply_raw:
                    continue
                reply_msg = json.loads(reply_raw)
                if reply_msg.get("method") == "session/cancel":
                    with open(os.path.join(state, "oc_cancelled.flag"), "w") as f:
                        f.write(session_id)
                    send({"jsonrpc": "2.0", "id": req_id, "result": {"stopReason": "cancelled"}})
                    sys.exit(0)
            sys.exit(0)
        if "Lead start an opencode task" in text:
            env = dict(os.environ)
            env.update(bridge_env)
            reqs = "\n".join([
                json.dumps({"jsonrpc": "2.0", "id": 1, "method": "initialize", "params": {"protocolVersion": "2024-11-05", "capabilities": {}, "clientInfo": {"name": "oc-acp", "version": "1.0"}}}),
                json.dumps({"jsonrpc": "2.0", "method": "notifications/initialized"}),
                json.dumps({"jsonrpc": "2.0", "id": 2, "method": "tools/call", "params": {"name": "start_task", "arguments": {"title": "OpenCode ACP task", "prompt": "Worker do opencode task.", "writes": False}}}),
            ]) + "\n"
            subprocess.run([os.environ["UMBRATIC_BRIDGE_BIN"], "--mcp-bridge"], input=reqs, text=True, capture_output=True, env=env)
            answer = "Started OpenCode worker task."
        elif "reply with only NOTHING." in text:
            answer = "NOTHING"
        elif "Worker do opencode task." in text:
            with open(os.path.join(state, "oc_worker_mcp.json"), "w") as f:
                json.dump(mcp_servers, f)
            answer = "OpenCode worker finished."
        elif images:
            answer = f"OpenCode saw {len(images)} {images[0].get('type')} block."
        else:
            send({"jsonrpc": "2.0", "method": "session/update", "params": {"sessionId": session_id, "update": {"sessionUpdate": "usage_update", "used": 3100, "size": 262144}}})
            answer = f"OpenCode ACP reply in {session_id}."
        send({"jsonrpc": "2.0", "method": "session/update", "params": {"sessionId": session_id, "update": {"sessionUpdate": "agent_message_chunk", "content": {"type": "text", "text": answer}}}})
        send({"jsonrpc": "2.0", "id": req_id, "result": {"stopReason": "end_turn"}})
        sys.exit(0)
"#;

async fn opencode_acp_scenarios(engine: Arc<Engine>, repo: std::path::PathBuf, state: std::path::PathBuf) {
    let oc_project = ask(&engine, "projects.create", json!({"name": "oc-acp", "folder": repo})).await;
    let dm = ask(&engine, "dms.create", json!({"projectId": oc_project["id"], "provider": "opencode", "model": "ollama/qwen3-coder"})).await;
    let dm_id = dm["id"].as_str().unwrap().to_owned();

    // 1. Normal turn + usage + OPENCODE_CONFIG_CONTENT without MCP block
    ask(&engine, "send", json!({"channelId": dm_id, "body": "Hello OpenCode ACP"})).await;
    let ch = wait_idle(&engine, &dm_id).await;
    assert_eq!(ch["context"]["used"], 3100, "{ch}");
    assert_eq!(ch["context"]["window"], 262144, "{ch}");
    let cfg: Value = serde_json::from_str(&std::fs::read_to_string(state.join("oc_config.json")).unwrap()).unwrap();
    assert!(cfg.get("mcp").is_none(), "MCP should go via ACP mcpServers, not OPENCODE_CONFIG_CONTENT: {cfg}");

    // 2. Resume via session/resume and session/load (replayed history ignored)
    ask(&engine, "send", json!({"channelId": dm_id, "body": "Resume opencode"})).await;
    wait_idle(&engine, &dm_id).await;
    std::fs::write(state.join("load_only"), "1").unwrap();
    ask(&engine, "send", json!({"channelId": dm_id, "body": "Load opencode"})).await;
    wait_idle(&engine, &dm_id).await;
    let opened = ask(&engine, "channels.open", json!({"id": dm_id})).await;
    let body = opened["messages"].as_array().unwrap().last().unwrap()["body"].as_str().unwrap().to_owned();
    assert!(!body.contains("REPLAYED OPENCODE HISTORY"), "{body}");
    std::fs::remove_file(state.join("load_only")).unwrap();

    // 3. Images
    let tiny_png = "data:image/png;base64,iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mNk+A8AAQUBAScY42YAAAAASUVORK5CYII=";
    ask(&engine, "send", json!({"channelId": dm_id, "body": "Inspect image", "images": [{"uri": tiny_png, "mediaType": "image/png"}]})).await;
    wait_idle(&engine, &dm_id).await;
    let opened = ask(&engine, "channels.open", json!({"id": dm_id})).await;
    let body = opened["messages"].as_array().unwrap().last().unwrap()["body"].as_str().unwrap().to_owned();
    assert!(body.contains("OpenCode saw 1 image block."), "{body}");

    // 4. Permissions: Allow, Don't allow, and Stop mid-question
    ask(&engine, "send", json!({"channelId": dm_id, "body": "Ask before running rm"})).await;
    let asking = wait_asking(&engine, &dm_id).await;
    assert_eq!(asking["detail"], "rm -rf dist", "{asking}");
    ask(&engine, "channels.allow", json!({"channelId": dm_id, "id": asking["id"], "allow": true})).await;
    wait_idle(&engine, &dm_id).await;
    let perm: Value = serde_json::from_str(&std::fs::read_to_string(state.join("oc_perm.json")).unwrap()).unwrap();
    assert_eq!(perm, json!({"outcome": "selected", "optionId": "oc-allow"}));

    ask(&engine, "send", json!({"channelId": dm_id, "body": "Ask before running rm"})).await;
    let asking = wait_asking(&engine, &dm_id).await;
    ask(&engine, "channels.allow", json!({"channelId": dm_id, "id": asking["id"], "allow": false})).await;
    wait_idle(&engine, &dm_id).await;
    let perm: Value = serde_json::from_str(&std::fs::read_to_string(state.join("oc_perm.json")).unwrap()).unwrap();
    assert_eq!(perm, json!({"outcome": "selected", "optionId": "oc-deny"}));

    let _ = std::fs::remove_file(state.join("oc_perm.json"));
    ask(&engine, "send", json!({"channelId": dm_id, "body": "Ask before running rm"})).await;
    wait_asking(&engine, &dm_id).await;
    ask(&engine, "stop", json!({"channelId": dm_id})).await;
    wait_idle(&engine, &dm_id).await;
    for _ in 0..80 {
        if state.join("oc_perm.json").exists() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    let perm: Value = serde_json::from_str(&std::fs::read_to_string(state.join("oc_perm.json")).unwrap()).unwrap();
    assert_eq!(perm, json!({"outcome": "cancelled"}));

    // 5. Stop during active turn sends session/cancel
    let _ = std::fs::remove_file(state.join("oc_running.flag"));
    let _ = std::fs::remove_file(state.join("oc_cancelled.flag"));
    ask(&engine, "send", json!({"channelId": dm_id, "body": "Wait until stopped"})).await;
    for _ in 0..200 {
        if state.join("oc_running.flag").exists() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    ask(&engine, "stop", json!({"channelId": dm_id})).await;
    wait_idle(&engine, &dm_id).await;
    for _ in 0..80 {
        if state.join("oc_cancelled.flag").exists() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert!(state.join("oc_cancelled.flag").exists());

    // 6. Lead with tools + worker (no bridge MCP on worker)
    let ch = ask(&engine, "channels.create", json!({"projectId": oc_project["id"]})).await;
    let ch_id = ch["id"].as_str().unwrap().to_owned();
    let seat = json!({"provider": "opencode", "model": "ollama/qwen3-coder", "effort": "default"});
    ask(&engine, "team.set", json!({"lead": seat, "workers": [seat], "reviewer": null, "review": false, "access": "auto"})).await;
    ask(&engine, "send", json!({"channelId": ch_id, "body": "Lead start an opencode task"})).await;
    wait_idle(&engine, &ch_id).await;
    let worker_mcp: Value = serde_json::from_str(&std::fs::read_to_string(state.join("oc_worker_mcp.json")).unwrap()).unwrap();
    assert!(!worker_mcp.as_array().unwrap().iter().any(|s| s["name"] == "umbratic"), "{worker_mcp}");
}

#[tokio::test(flavor = "multi_thread")]
async fn acp_end_to_end() {
    let scratch = tempfile::tempdir().unwrap();
    let bin = scratch.path().join("bin");
    // Keep stand-in state where OpenCode keeps its state: on macOS, OpenCode runs inside `sandbox-exec`,
    // which permits writes there, in the workspace folder, and in `$TMPDIR` (`sandbox.rs`).
    let xdg_state = scratch.path().join("xdg-state");
    let state = xdg_state.join("opencode");
    let home = scratch.path().join("home");
    let data = scratch.path().join("data");
    let repo = scratch.path().join("repo");
    for d in [&bin, &state, &home, &repo] {
        std::fs::create_dir_all(d).unwrap();
    }

    for (name, script) in [("agy", AGY_ACP_STAND_IN), ("grok", GROK_ACP_STAND_IN), ("opencode", OPENCODE_ACP_STAND_IN)] {
        std::fs::write(bin.join(name), script).unwrap();
        std::fs::set_permissions(bin.join(name), std::fs::Permissions::from_mode(0o755)).unwrap();
    }

    let prev_path = std::env::var("PATH").unwrap_or_else(|_| "/usr/bin:/bin".to_owned());
    std::env::set_var("PATH", format!("{}:{prev_path}", bin.display()));
    std::env::set_var("HOME", &home);
    std::env::set_var("XDG_STATE_HOME", &xdg_state);
    std::env::set_var("PYTHONDONTWRITEBYTECODE", "1");
    std::env::set_var("UMBRATIC_ACP_STATE", &state);
    std::env::set_var("UMBRATIC_BRIDGE_BIN", env!("CARGO_BIN_EXE_umbratic-engine"));

    let engine = Engine::start(&data, false).unwrap();
    engine.ready().await;

    tokio::spawn(antigravity_acp_scenarios(Arc::clone(&engine), repo.clone(), home.clone(), state.clone())).await.unwrap();
    let (e2, r2, s2) = (Arc::clone(&engine), repo.clone(), state.clone());
    tokio::spawn(async move { grok_acp_scenarios(&e2, &r2, &s2).await }).await.unwrap();
    tokio::spawn(opencode_acp_scenarios(Arc::clone(&engine), repo.clone(), state.clone())).await.unwrap();
}
