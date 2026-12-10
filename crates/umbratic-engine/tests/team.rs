//! Whole runs of a team through the engine, with stand-ins for the CLIs: small programs that take the command
//! lines the engine gives the real ones and print what each real CLI's headless mode prints. What they answer
//! depends only on what they are asked, so every seat can sit on any of them. A stand-in for `curl` plays the
//! makers' installers and the places that say which version is the newest.
#![cfg(unix)]

use std::os::unix::fs::PermissionsExt;
use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use serde_json::{json, Value};
use umbratic_engine::engine::Engine;

/// What a stand-in answers, written as the inside of a JSON string.
const BRAIN: &str = r#"
match_prompt="$prompt"
case "$prompt" in
  *'Context handoff from earlier in this workstream'*|*'Updates from another model while your session was paused'*)
    match_prompt=$(printf '%s\n' "$prompt" | awk '!seen && $0=="---"{seen=1; buf=""; next} {buf = (buf=="" ? $0 : buf "\n" $0)} END{print buf}') ;;
esac
case "$match_prompt" in
  *'End with `VERDICT: PASS`'*)
    case "$prompt" in
      *'part three'*) reply='Part three cannot work as it was asked.\nVERDICT: FAIL' ;;
      *'first try'*) reply='The tests are missing.\nVERDICT: FAIL' ;;
      *) reply='Ran the tests; they pass.\nVERDICT: PASS' ;;
    esac ;;
  *'Results from your team:'*'JSON or CSV'*) reply='@worker-1 Use JSON for part five.' ;;
  *'Results from your team:'*'prod or staging'*) reply='@You We need your call before continuing.\n\nQUESTION: Should part six target prod or staging?\n- Staging (recommended): safe to test first\n- Production: deploy live immediately' ;;
  *'Results from your team:'*'Steered worker finished'*) reply='@You All finished after steering.' ;;
  *'Results from your team:'*'Built part five with JSON'*) reply='@You Part five is done with JSON.' ;;
  *'Results from your team:'*) reply='All done: both parts are verified.' ;;
  *'While your team was working'*'Steer check'*) reply='@You Heard you while worker-1 is still running.' ;;
  *'sent it back'*'cannot work'*) reply='BLOCKED: the task has to change before this can pass.' ;;
  *'sent it back'*) reply='Did part one again, with tests. Fixed.' ;;
  *'Task from'*'gated slow task'*) : > "$UMBRATIC_STAND_IN/gated.started"; while [ ! -f "$UMBRATIC_STAND_IN/gated.go" ]; do sleep 0.05; done; reply='Steered worker finished.' ;;
  *'Task from'*'Use JSON for part five'*) reply='Built part five with JSON.' ;;
  *'Task from'*'part five'*) reply='QUESTION: Should part five use JSON or CSV?' ;;
  *'Task from'*'part six'*) reply='QUESTION: Should part six target prod or staging?' ;;
  *'Task from'*'part one'*) reply='Did part one, first try.' ;;
  *'Task from'*'part two'*) reply='Did part two.' ;;
  *'Task from'*'part three'*) reply='Did part three.' ;;
  *'Task from'*'part four'*) echo "error: model gpt-stand-in is overloaded" >&2; exit 1 ;;
  *'Take your time'*) echo $$ > "$UMBRATIC_STAND_IN/slow.pid"; sleep 30; reply='Done at last.' ;;
  *'Run gated task'*) reply='Starting worker-1.\n\n@worker-1 Do the gated slow task.' ;;
  *'Ship part three'*) reply='@worker-1 Do part three.' ;;
  *'Ship part four'*) reply='@worker-1 Do part four.' ;;
  *'Ship part five'*) reply='@worker-1 Do part five.' ;;
  *'Ship part six'*) reply='@worker-1 Do part six.' ;;
  *'Ship part seven'*) echo "error: the stand-in lead is overloaded" >&2; exit 1 ;;
  *'Ship the feature'*) reply='Two parts, one each.\n\n@worker-1 Do part one.\n@worker-2 Do part two.' ;;
  *) reply='Hello.' ;;
esac
"#;

/// The `plugin` and `mcp` commands of every stand-in. What is installed is kept as files, a folder for each CLI.
/// Claude Code says in JSON how a change went and lists its servers as text; Antigravity lists the installed
/// plugins alone and keeps its servers in its own file; the others list both as JSON.
const EXTENSIONS: &str = r#"
kept="$UMBRATIC_STAND_IN/kept-$cli"; mkdir -p "$kept/plugins" "$kept/servers" "$kept/off"
market=stand-in-plugins
plugin=${3%@*}
said() {
  if [ "$cli" = claude ]; then echo "{\"command\":\"$2\",\"outcome\":\"$1\",\"message\":\"$3\"}"
  elif [ "$1" = ok ]; then echo "$3"; else echo "$3" >&2; fi
  [ "$1" = ok ]; exit
}
offered() { case "$plugin" in commit-commands|code-review|frontend-design) ;; *) said failed "$1" "Plugin $plugin not found in any marketplace" ;; esac; }
# What the marketplace offers: a plugin's name, what it is for, the repository it comes from and who made it.
catalogue() {
  cat <<LIST
commit-commands|Commit, push and open a pull request in one step.|anthropics/claude-plugins-official|Anthropic
code-review|Reviews a change with several agents and reports what holds.|anthropics/claude-plugins-official|Anthropic
frontend-design|Guidance for interfaces that do not look generated.|stand-in/frontend-design|Stand-in Studio
LIST
}
servers() {
  [ "$cli" = agy ] || return 0
  mkdir -p "$HOME/.gemini/config"; list=
  for server in "$kept"/servers/*; do
    [ -f "$server" ] || continue
    reached=$(cat "$server"); case "$reached" in http*) how="\"serverUrl\":\"$reached\"" ;; *) how="\"command\":\"$reached\"" ;; esac
    [ -f "$kept/off/$(basename "$server")" ] && how="$how,\"disabled\":true"
    list="$list${list:+,}\"$(basename "$server")\":{$how}"
  done
  echo "{\"mcpServers\":{$list}}" > "$HOME/.gemini/config/mcp_config.json"
}
case "$1 $2" in
  'plugin marketplace')
    case "$3" in
      list) if [ -f "$kept/market" ]; then echo "[{\"name\":\"$market\",\"source\":\"github\",\"repo\":\"$(cat "$kept/market")\",\"installLocation\":\"$kept/marketplace\"}]"; else echo '[]'; fi ;;
      add)
        echo "$4" > "$kept/market"; mkdir -p "$kept/marketplace/.claude-plugin"; entries=
        while IFS='|' read -r name about repo author; do
          entries="$entries${entries:+,}{\"name\":\"$name\",\"source\":{\"source\":\"url\",\"url\":\"https://github.com/$repo.git\"},\"author\":{\"name\":\"$author\"}}"
        done <<LIST
$(catalogue)
LIST
        echo "{\"name\":\"$market\",\"plugins\":[$entries]}" > "$kept/marketplace/.claude-plugin/marketplace.json"
        echo "Successfully added marketplace: $market" ;;
      update|upgrade) echo "$3" >> "$kept/refreshed" ;;
    esac ;;
  'plugin list')
    installed=; available=
    while IFS='|' read -r name about repo author; do
      entry="\"pluginId\":\"$name@$market\",\"id\":\"$name@$market\",\"name\":\"$name\",\"marketplaceName\":\"$market\",\"version\":\"1.0.0\""
      if [ -f "$kept/plugins/$name" ]; then installed="$installed${installed:+,}{$entry,\"enabled\":$(cat "$kept/plugins/$name"),\"installPath\":\"$kept/installed/$name\"}"
      else available="$available${available:+,}{$entry,\"description\":\"$about\",\"source\":{\"source\":\"url\",\"url\":\"https://github.com/$repo.git\"}}"; fi
    done <<LIST
$(catalogue)
LIST
    if [ "$cli" = claude ] && [ ! -f "$kept/market" ]; then available=; fi
    if [ "$cli" = agy ]; then echo "[$installed]"; else echo "{\"installed\":[$installed],\"available\":[$available]}"; fi ;;
  'plugin install'|'plugin add')
    offered install; echo true > "$kept/plugins/$plugin"; mkdir -p "$kept/installed/$plugin/.claude-plugin"
    catalogue | while IFS='|' read -r name about repo author; do
      [ "$name" = "$plugin" ] && echo "{\"name\":\"$name\",\"description\":\"$about\",\"author\":{\"name\":\"$author\"}}" > "$kept/installed/$plugin/.claude-plugin/plugin.json"
    done
    said ok install "Successfully installed plugin: $3" ;;
  'plugin uninstall'|'plugin remove') rm -rf "$kept/plugins/$plugin" "$kept/installed/$plugin"; said ok uninstall "Successfully uninstalled plugin: $3" ;;
  'plugin enable')
    if [ "$(cat "$kept/plugins/$plugin")" = true ]; then echo "{\"command\":\"enable\",\"outcome\":\"failed\",\"message\":\"Plugin $plugin is already enabled\",\"alreadyInGoalState\":true}"; exit 1; fi
    echo true > "$kept/plugins/$plugin"; said ok enable "Enabled $3" ;;
  'plugin disable') echo false > "$kept/plugins/$plugin"; said ok disable "Disabled $3" ;;
  'mcp list')
    case "$*" in
      *--json*)
        list=
        for server in "$kept"/servers/*; do
          [ -f "$server" ] || continue
          reached=$(cat "$server"); case "$reached" in http*) how="\"type\":\"streamable_http\",\"url\":\"$reached\"" ;; *) how="\"type\":\"stdio\",\"command\":\"${reached%% *}\",\"args\":[\"${reached#* }\"],\"env\":{\"KEY\":\"kept-to-itself\"}" ;; esac
          list="$list${list:+,}{\"name\":\"$(basename "$server")\",\"enabled\":true,\"transport\":{$how}}"
        done
        echo "[$list]" ;;
      *)
        echo 'Checking MCP server health...'; echo; found=
        for server in "$kept"/servers/*; do
          [ -f "$server" ] || continue
          found=1; reached=$(cat "$server")
          case "$reached" in http*) echo "$(basename "$server"): $reached (HTTP) - ! Needs authentication" ;; *) echo "$(basename "$server"): $reached - ✓ Connected" ;; esac
        done
        [ -n "$found" ] || echo 'No MCP servers configured. Use `claude mcp add` to add a server.' ;;
    esac ;;
  'mcp add')
    shift 2; name=; reached=
    while [ $# -gt 0 ]; do
      case "$1" in
        --scope|--transport|-t) shift ;;
        --url) reached=$2; shift ;;
        --) shift; reached="$*"; break ;;
        *) if [ -z "$name" ]; then name=$1; else reached=$1; fi ;;
      esac
      shift
    done
    if [ -f "$kept/servers/$name" ]; then echo "MCP server $name already exists" >&2; exit 1; fi
    echo "$reached" > "$kept/servers/$name"; servers; echo "Added MCP server $name" ;;
  'mcp remove')
    if [ ! -f "$kept/servers/$3" ]; then echo "No MCP server found with name: $3" >&2; exit 1; fi
    rm -f "$kept/servers/$3" "$kept/off/$3"; servers; echo "Removed MCP server $3" ;;
  'mcp disable') : > "$kept/off/$3"; servers ;;
  'mcp enable') rm -f "$kept/off/$3"; servers ;;
esac
exit 0
"#;

const CLAUDE: &str = r#"#!/bin/sh
case "$1" in
  plugin|mcp) cli=claude; . "$UMBRATIC_STAND_IN/extensions" ;;
  --version) echo "$(cat "$UMBRATIC_STAND_IN/claude-version" 2>/dev/null || echo 9.9.9) (stand-in)"; exit 0 ;;
  auth)
    case "$2" in
      logout) : > "$UMBRATIC_STAND_IN/claude-out"; exit 0 ;;
      login) rm -f "$UMBRATIC_STAND_IN/claude-out"; exit 0 ;;
    esac
    [ -e "$UMBRATIC_STAND_IN/claude-out" ] && { echo '{"loggedIn": false, "authMethod": "none"}'; exit 1; }
    echo '{"loggedIn": true, "authMethod": "claude.ai", "apiProvider": "firstParty", "email": "ada@example.com", "subscriptionType": null}'; exit 0 ;;
  update) echo 9.9.10 > "$UMBRATIC_STAND_IN/claude-version"; echo "Updated to 9.9.10"; exit 0 ;;
esac
case "$*" in *--no-session-persistence*)
  echo '{"type":"system","subtype":"init","session_id":"asked"}'
  while read -r line; do
    case "$line" in

      *get_usage*) echo '{"type":"control_response","response":{"subtype":"success","request_id":"limits","response":{"subscription_type":"max","rate_limits_available":true,"rate_limits":{"five_hour":{"utilization":30,"utilization_precise":30.5,"resets_at":"2030-03-17T17:46:40+00:00"},"seven_day":{"utilization":6,"resets_at":"2030-03-22T08:53:20Z"},"model_scoped":[{"display_name":"Fable","utilization":21,"resets_at":"2030-03-22T08:53:20Z"}]}}}}' ;;

      *initialize*) echo '{"type":"control_response","response":{"subtype":"success","request_id":"models","response":{"models":[{"value":"default","resolvedModel":"claude-opus-5-5","displayName":"Default (recommended)","description":"Use the default model (currently Opus 5.5) · $4/$20 per Mtok","supportsEffort":true,"supportedEffortLevels":["low","medium","high","xhigh","max"]},{"value":"opus","resolvedModel":"claude-opus-5-5","displayName":"Opus","description":"Opus 5.5 · Best for everyday, complex tasks · $4/$20 per Mtok","supportsEffort":true,"supportedEffortLevels":["low","medium","high","xhigh","max"]},{"value":"claude-fable-5-2[1m]","resolvedModel":"claude-fable-5-2","displayName":"Fable","description":"Fable 5.2 · Most capable for your hardest and longest-running tasks","supportsEffort":true,"supportedEffortLevels":["low","medium","high","xhigh","max"]},{"value":"sonnet","resolvedModel":"claude-sonnet-5-5","displayName":"Sonnet","description":"Sonnet 5.5 · Efficient for routine tasks · $2/$10 per Mtok","supportsEffort":true,"supportedEffortLevels":["low","medium","high","xhigh","max"]},{"value":"haiku","resolvedModel":"claude-haiku-5-5","displayName":"Haiku","description":"Haiku 5.5 · Fastest for quick answers","supportsEffort":true,"supportedEffortLevels":["low","medium","high","xhigh","max"]}]}}}' ;;

    esac
  done
  exit 0 ;;
esac
streamed=; case "$*" in *--input-format*) streamed=1 ;; esac
echo "claude $*" >> "$UMBRATIC_STAND_IN/calls"
session=claude-$$
while [ $# -gt 0 ]; do [ "$1" = --resume ] && session=$2; shift; done
if [ -n "$streamed" ]; then
  # Written to as it runs, it is given its prompt as one line of JSON, and more lines after it.
  IFS= read -r line
  prompt=$(printf '%s\n' "$line" | awk '{ bs = "\\"; s = substr($0, index($0, "\"text\":\"") + 8); gsub(/\\\\/, "\001", s); gsub(/\\"/, "\002", s); sub(/".*/, "", s); gsub(/\\n/, "\n", s); gsub(/\\t/, "\t", s); gsub(/\002/, "\"", s); n = split(s, part, "\001"); s = part[1]; for (i = 2; i <= n; i++) s = s bs part[i]; printf "%s", s }')
else
  prompt=$(cat)
fi
printf '%s\n' "$prompt" >> "$UMBRATIC_STAND_IN/prompts"
. "$UMBRATIC_STAND_IN/brain"
printf '{"type":"system","subtype":"init","session_id":"%s"}\n' "$session"
printf '{"type":"rate_limit_event","rate_limit_info":{"status":"allowed","unifiedWindows":{"five_hour":{"utilization":0.42,"resetsAt":1900000000}}}}\n'
printf '{"type":"assistant","parent_tool_use_id":null,"message":{"content":[{"type":"tool_use","id":"toolu_0","name":"Read","input":{"file_path":"%s/src/app.ts"}}]}}\n' "$(cat "$UMBRATIC_STAND_IN/folder")"
printf '{"type":"user","parent_tool_use_id":null,"message":{"content":[{"tool_use_id":"toolu_0","type":"tool_result","content":"1\\texport {}"}]}}\n'
printf '{"type":"assistant","parent_tool_use_id":null,"message":{"content":[{"type":"tool_use","id":"toolu_1","name":"Bash","input":{"command":"cargo test"}}]}}\n'
printf '{"type":"user","parent_tool_use_id":null,"message":{"content":[{"tool_use_id":"toolu_1","type":"tool_result","content":"test result: ok. 3 passed","is_error":false}]}}\n'
printf '{"type":"assistant","message":{"content":[{"type":"text","text":"%s"}]}}\n' "$reply"
printf '{"type":"result","subtype":"success","is_error":false,"result":"%s","session_id":"%s"}\n' "$reply" "$session"
"#;

const CODEX: &str = r#"#!/bin/sh
case "$1" in
  plugin|mcp) cli=codex; . "$UMBRATIC_STAND_IN/extensions" ;;
  --version) echo "codex-cli 9.9.9"; exit 0 ;;
  login)
    [ "$2" = status ] || { rm -f "$UMBRATIC_STAND_IN/codex-out"; exit 0; }
    [ -e "$UMBRATIC_STAND_IN/codex-out" ] && { echo "Not logged in" >&2; exit 1; }
    echo "Logged in using ChatGPT" >&2; exit 0 ;;
  logout) : > "$UMBRATIC_STAND_IN/codex-out"; echo "Successfully logged out" >&2; exit 0 ;;
  debug) echo '{"models":[{"slug":"gpt-stand-in","display_name":"GPT Stand-in","visibility":"list","supported_reasoning_levels":[{"effort":"low"},{"effort":"high"}]},{"slug":"gpt-small","display_name":"GPT Small","visibility":"list","supported_reasoning_levels":[{"effort":"low"}]},{"slug":"gpt-hidden","display_name":"Hidden","visibility":"hide"}]}'; exit 0 ;;
  update) echo "codex update failed: the stand-in has no network" >&2; exit 1 ;;
  app-server)
    while read -r line; do
      case "$line" in
        *'"initialize"'*) echo '{"id":0,"result":{"userAgent":"stand-in"}}' ;;
        *account/rateLimits/read*) echo '{"method":"account/rateLimits/updated","params":{}}'; echo '{"id":1,"result":{"rateLimits":{"primary":{"usedPercent":63,"windowDurationMins":300,"resetsAt":1900000000},"secondary":{"usedPercent":12,"windowDurationMins":10080,"resetsAt":1900400000}}}}' ;;
        *account/read*) echo '{"id":2,"result":{"account":{"type":"chatgpt","email":"ada@example.com","planType":"plus"},"requiresOpenaiAuth":true}}' ;;
        *plugin/list*) echo '{"id":1,"error":{"code":-32601,"message":"Method not found"}}' ;;
      esac
    done
    exit 0 ;;
esac
echo "codex $*" >> "$UMBRATIC_STAND_IN/calls"
session=codex-$$
while [ $# -gt 0 ]; do [ "$1" = resume ] && session=$2; shift; done
prompt=$(cat)
printf '%s\n' "$prompt" >> "$UMBRATIC_STAND_IN/prompts"
. "$UMBRATIC_STAND_IN/brain"
printf '{"type":"thread.started","thread_id":"%s"}\n' "$session"
printf '{"type":"turn.started"}\n'
printf '{"type":"item.completed","item":{"id":"item_0","type":"command_execution","command":"npm test","aggregated_output":"3 passing\\n","exit_code":0,"status":"completed"}}\n'
printf '{"type":"item.completed","item":{"id":"item_1","type":"agent_message","text":"%s"}}\n' "$reply"
printf '{"type":"turn.completed","usage":{"input_tokens":1,"output_tokens":1}}\n'
"#;

const AGY: &str = r#"#!/bin/sh
case "$1" in
  plugin|mcp) cli=agy; . "$UMBRATIC_STAND_IN/extensions" ;;
  --version) echo "agy 9.9.9"; exit 0 ;;
  models) printf 'stand-in-pro    Stand-in Pro\nstand-in-flash  Stand-in Flash\n'; exit 0 ;;
  usage) echo '{"status":"SUCCESS","command":{"name":"usage","data":{"groups":[{"name":"Gemini Models","buckets":[{"window":"5h","remaining_fraction":0.95,"reset_time":"2030-03-17T17:46:40Z"},{"window":"weekly","remaining_fraction":0.98,"reset_time":"2030-03-22T08:53:20Z"}]}]}}}'; exit 0 ;;
esac
echo "agy $*" >> "$UMBRATIC_STAND_IN/calls"
session=agy-$$
prompt=$2
while [ $# -gt 0 ]; do [ "$1" = --conversation ] && session=$2; shift; done
printf '%s\n' "$prompt" >> "$UMBRATIC_STAND_IN/prompts"
. "$UMBRATIC_STAND_IN/brain"
printf '{"event":"init","conversation_id":"%s"}\n' "$session"
printf '{"event":"step_update","step_update":{"conversation_id":"%s","step_type":"agent_response"}}\n' "$session"
printf '{"event":"result","result":{"conversation_id":"%s","status":"SUCCESS","response":"%s"}}\n' "$session" "$reply"
"#;

/// Grok Build takes its prompt as part of an option and writes its answer in pieces.
const GROK: &str = r#"#!/bin/sh
case "$1" in
  plugin|mcp) cli=grok; . "$UMBRATIC_STAND_IN/extensions" ;;
  --version) echo "grok 9.9.9 (0123abcd4567) [stable]"; exit 0 ;;
  logout) : > "$UMBRATIC_STAND_IN/grok-out"; exit 0 ;;
  login) rm -f "$UMBRATIC_STAND_IN/grok-out"; exit 0 ;;
  models)
    [ -e "$UMBRATIC_STAND_IN/grok-out" ] && { echo "You are not authenticated."; exit 0; }
    printf 'You are logged in with grok.com.\n\nDefault model: grok-stand-in\n\nAvailable models:\n  * grok-stand-in (default)\n  - grok-small\n'; exit 0 ;;
  agent)
    while read -r line; do
      case "$line" in
        *'"initialize"'*) echo '{"jsonrpc":"2.0","id":0,"result":{"protocolVersion":1,"_meta":{"agentVersion":"9.9.9","modelState":{"currentModelId":"grok-stand-in","availableModels":[{"modelId":"grok-stand-in","name":"Grok Stand-in","_meta":{"totalContextTokens":256000,"supportsReasoningEffort":true,"reasoningEffort":"high","reasoningEfforts":[{"id":"xhigh","value":"xhigh","label":"Extra High","default":false},{"id":"high","value":"high","label":"High","default":true},{"id":"medium","value":"medium","label":"Medium","default":false},{"id":"low","value":"low","label":"Low","default":false}]}},{"modelId":"grok-small","name":"Grok Small","_meta":{"supportsReasoningEffort":true,"reasoningEffort":"high","reasoningEfforts":[{"id":"high","value":"high","label":"High","default":true},{"id":"medium","value":"medium","label":"Medium","default":false},{"id":"low","value":"low","label":"Low","default":false}]}}]}}}}' ;;
        *_x.ai/billing*) echo '{"jsonrpc":"2.0","id":1,"result":{"config":{"creditUsagePercent":88.5,"currentPeriod":{"type":"USAGE_PERIOD_TYPE_WEEKLY","end":"2030-03-17T17:46:40Z"}},"subscription_tier":"SuperGrok"}}' ;;
      esac
    done
    exit 0 ;;
esac
session=grok-$$
prompt=
said=grok
while [ $# -gt 0 ]; do
  case "$1" in --single=*) prompt=${1#--single=} ;; *) said="$said $1" ;; esac
  [ "$1" = --resume ] && session=$2
  shift
done
echo "$said" >> "$UMBRATIC_STAND_IN/calls"
printf '%s\n' "$prompt" >> "$UMBRATIC_STAND_IN/prompts"
. "$UMBRATIC_STAND_IN/brain"
printf '{"type":"thought","data":"Looking."}\n'
printf '{"type":"text","data":"Let me look."}\n'
printf '{"type":"tool_call","toolCallId":"call_1","title":"Read","kind":"read","status":"in_progress","toolName":"read_file","rawInput":{"path":"src/main.rs"},"content":[],"locations":[]}\n'
printf '{"type":"text","data":"%s"}\n' "$reply"
printf '{"type":"end","stopReason":"end_turn","sessionId":"%s","requestId":"r-1"}\n' "$session"
"#;

/// The makers' servers: each CLI's newest version, and Antigravity's installer, which puts `agy` beside the others.
const CURL: &str = r#"#!/bin/sh
for last; do :; done
case "$last" in
  */claude-code-releases/latest) echo "9.9.10" ;;
  */@openai/codex/latest) echo '{"name": "@openai/codex", "version": "9.9.9", "dist": {"tarball": "codex-9.9.9.tgz"}}' ;;
  */manifests/*) echo '{"version": "9.9.9", "url": "agy.tar.gz", "sha512": "00"}' ;;
  https://x.ai/cli/stable) echo "9.9.9" ;;
  https://antigravity.google/cli/install.sh) echo "cp '$UMBRATIC_STAND_IN/agy' '$(dirname "$0")/agy' && chmod +x '$(dirname "$0")/agy' && echo Installed." ;;
  *) echo "curl: (6) Could not resolve host" >&2; exit 6 ;;
esac
"#;

async fn ask(engine: &Arc<Engine>, method: &str, params: Value) -> Value {
    engine.call(method, &params).await.unwrap_or_else(|error| panic!("{method}: {error}"))
}

/// Manually refreshes a CLI's extensions and waits for the emitted `extensions` event.
async fn refresh_extensions(engine: &Arc<Engine>, provider: &str) -> (Value, Value) {
    let mut events = engine.events();
    let answered = ask(engine, "providers.extensions", json!({"provider": provider, "refresh": true})).await;
    let listed = tokio::time::timeout(Duration::from_secs(20), async {
        loop {
            let event: Value = serde_json::from_str(&events.recv().await.unwrap()).unwrap();
            if event["event"] == "extensions" && event["data"]["provider"] == provider {
                return event["data"].clone();
            }
        }
    });
    (answered, listed.await.unwrap_or_else(|_| panic!("{provider} did not emit an extensions event on refresh")))
}

/// Sends a message and waits for the team to be done with it. Returns the workstream's whole chat.
async fn request(engine: &Arc<Engine>, workstream: &str, body: &str) -> Vec<Value> {
    ask(engine, "send", json!({"workstreamId": workstream, "body": body})).await;
    for _ in 0..400 {
        tokio::time::sleep(Duration::from_millis(50)).await;
        if ask(engine, "snapshot", json!({})).await["workstreams"][0]["working"] == false {
            return chat(engine, workstream).await;
        }
    }
    panic!("the team never finished “{body}”");
}

/// Waits until a CLI has said how much of its limits is used. Returns what it said.
async fn limits(engine: &Arc<Engine>, index: usize) -> Value {
    for _ in 0..200 {
        let limits = ask(engine, "snapshot", json!({})).await["providers"][index]["limits"].clone();
        if limits != json!([]) {
            return limits;
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    panic!("CLI {index} never said its limits");
}

/// Waits until a CLI has said who is signed in. Returns what it said.
async fn account(engine: &Arc<Engine>, index: usize) -> Value {
    for _ in 0..200 {
        let account = ask(engine, "snapshot", json!({})).await["providers"][index]["account"].clone();
        if !account.is_null() {
            return account;
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    panic!("CLI {index} never said who is signed in");
}

/// Waits until the engine is done installing, updating, signing in to or signing out of a CLI. Returns the CLI as it
/// is then.
async fn settled(engine: &Arc<Engine>, index: usize) -> Value {
    for _ in 0..400 {
        tokio::time::sleep(Duration::from_millis(25)).await;
        let provider = ask(engine, "snapshot", json!({})).await["providers"][index].clone();
        if provider["busy"].is_null() {
            return provider;
        }
    }
    panic!("the engine never finished with CLI {index}");
}

async fn chat(engine: &Arc<Engine>, workstream: &str) -> Vec<Value> {
    ask(engine, "workstreams.open", json!({"id": workstream})).await["messages"].as_array().cloned().unwrap()
}

/// The verdicts the reviewer gave one worker in a run, in order.
fn verdicts<'a>(messages: &'a [Value], run: &Value, worker: &str) -> Vec<&'a str> {
    let reviews = messages.iter().filter(|message| message["runId"] == *run && message["kind"] == "review" && message["to"] == json!([worker]));
    reviews.map(|review| review["verdict"].as_str().unwrap()).collect()
}

#[tokio::test(flavor = "multi_thread")]
async fn a_team_on_every_cli_takes_a_request_through_workers_and_review() {
    let scratch = tempfile::tempdir().unwrap();
    let place = |name: &str| {
        let place = scratch.path().join(name);
        std::fs::create_dir_all(&place).unwrap();
        place
    };
    let (bin, state, home, data, project) = (place("bin"), place("state"), place("home"), scratch.path().join("data"), place("project"));
    for (name, program) in [("claude", CLAUDE), ("codex", CODEX), ("grok", GROK), ("curl", CURL)] {
        std::fs::write(bin.join(name), program).unwrap();
        std::fs::set_permissions(bin.join(name), std::fs::Permissions::from_mode(0o755)).unwrap();
    }
    std::fs::write(state.join("agy"), AGY).unwrap();
    std::fs::write(state.join("brain"), BRAIN).unwrap();
    std::fs::write(state.join("extensions"), EXTENSIONS).unwrap();
    // The one test of this file, so nothing else reads the environment while it changes.
    std::env::set_var("PATH", format!("{}:/usr/bin:/bin", bin.display()));
    std::env::set_var("HOME", &home);
    std::env::set_var("UMBRATIC_STAND_IN", &state);

    let engine = Engine::start(&data, false).unwrap();
    let mut events = engine.events();

    // All but one are on this computer. That one is installed from the app, with its maker's installer.
    let snapshot = ask(&engine, "snapshot", json!({})).await;
    assert_eq!(snapshot["providers"][2]["installed"], false);
    ask(&engine, "providers.install", json!({"provider": "antigravity"})).await;
    assert_eq!(ask(&engine, "snapshot", json!({})).await["providers"][2]["busy"], "installing");
    let installed = settled(&engine, 2).await;
    assert_eq!(
        (&installed["installed"], &installed["signedIn"], &installed["version"], &installed["error"]),
        (&json!(true), &json!(true), &json!("9.9.9"), &Value::Null)
    );

    // All are found, signed in, and say what they can run and with which efforts.
    let snapshot = ask(&engine, "snapshot", json!({})).await;
    let providers = snapshot["providers"].as_array().unwrap();
    assert!(providers.iter().all(|provider| provider["installed"] == true && provider["signedIn"] == true), "{providers:#?}");
    let models = |index: usize| providers[index]["models"].as_array().unwrap().iter().map(|model| model["id"].as_str().unwrap()).collect::<Vec<_>>();
    assert_eq!(models(1), ["gpt-stand-in", "gpt-small"]);
    assert_eq!(models(2), ["stand-in-pro", "stand-in-flash"]);
    assert_eq!(
        providers[1]["models"],
        json!([
            {"id": "gpt-stand-in", "label": "GPT Stand-in", "efforts": ["low", "high"]},
            {"id": "gpt-small", "label": "GPT Small", "efforts": ["low"]},
        ])
    );
    // Claude Code's are the ones it says it offers the account, by the names it gives them, its default first.
    assert_eq!(models(0), ["opus", "claude-fable-5-2[1m]", "sonnet", "haiku"]);
    assert_eq!(providers[0]["models"][1]["label"], "Fable 5.2");
    assert_eq!(providers[0]["models"][3], json!({"id": "haiku", "label": "Haiku 5.5", "efforts": ["low", "medium", "high", "xhigh", "max"]}));
    assert_eq!(providers[2]["models"][0]["efforts"], json!([]));
    assert_eq!((&providers[3]["name"], &providers[3]["version"]), (&json!("Grok Build"), &json!("9.9.9")));
    assert_eq!(models(3), ["grok-stand-in", "grok-small"]);
    // Grok Build's names and efforts are the ones it tells a program that embeds it, each model its own.
    assert_eq!(providers[3]["models"][0], json!({"id": "grok-stand-in", "label": "Grok Stand-in", "efforts": ["low", "medium", "high", "xhigh"]}));
    assert_eq!(providers[3]["models"][1]["efforts"], json!(["low", "medium", "high"]));
    assert_eq!(providers[3]["models"][1]["efforts"], json!(["low", "medium", "high"]));
    assert_eq!(std::fs::metadata(&data).unwrap().permissions().mode() & 0o777, 0o700);

    // A CLI is asked how much of its usage limits is used without taking a turn: the windows it has, shortest first.
    assert_eq!(providers[0]["limits"], json!([]));
    ask(&engine, "providers.limits", json!({"provider": "claude"})).await;
    assert_eq!(
        limits(&engine, 0).await,
        json!([
            {"minutes": 300, "used": 30.5, "resetsAt": 1900000000},
            {"minutes": 10080, "used": 6.0, "resetsAt": 1900400000},
            {"minutes": 10080, "used": 21.0, "resetsAt": 1900400000, "label": "Fable weekly limit"},
        ])
    );

    // Looking for updates finds the one CLI whose maker has a newer version, and updating it is the CLI's own.
    assert!(providers.iter().all(|provider| provider["newer"].is_null()));
    let looked = ask(&engine, "providers.refresh", json!({"updates": true})).await;
    assert_eq!((&looked["providers"][0]["version"], &looked["providers"][0]["newer"]), (&json!("9.9.9"), &json!("9.9.10")));
    assert!((1..4).all(|index| looked["providers"][index]["newer"].is_null()));
    ask(&engine, "providers.update", json!({"provider": "claude"})).await;
    let updated = settled(&engine, 0).await;
    assert_eq!((&updated["version"], &updated["newer"], &updated["error"]), (&json!("9.9.10"), &Value::Null, &Value::Null));
    // An update that fails says why, in the CLI's own words, and changes nothing.
    ask(&engine, "providers.update", json!({"provider": "codex"})).await;
    let failed = settled(&engine, 1).await;
    assert_eq!(failed["error"], "Codex could not be updated: codex update failed: the stand-in has no network");
    assert_eq!((&failed["installed"], &failed["signedIn"]), (&json!(true), &json!(true)));
    // It stays said when the window looks again and nothing about the CLI has changed.
    assert_eq!(ask(&engine, "providers.refresh", json!({})).await["providers"][1]["error"], failed["error"]);

    // A folder comes with a first workstream named "Default"; its team is put on three of the CLIs.
    ask(&engine, "folders.add", json!({"path": project})).await;
    let snapshot = ask(&engine, "snapshot", json!({})).await;
    assert_eq!(snapshot["workstreams"][0]["name"], "Default");
    let workstream = snapshot["workstreams"][0]["id"].as_str().unwrap().to_owned();
    std::fs::write(state.join("folder"), snapshot["folders"][0]["path"].as_str().unwrap()).unwrap();
    // That team is automatic: the lead on the best CLI that is signed in (on Opus at balanced speed), as many
    // workers as Settings allows, which is three, on the best CLI for them, and the reviewer on another CLI than
    // the lead's.
    let seats = |team: &Value| {
        let seat = |agent: &Value| ["handle", "provider", "model", "effort"].map(|field| agent[field].as_str().unwrap().to_owned()).join(" ");
        team["agents"].as_array().unwrap().iter().map(seat).collect::<Vec<_>>()
    };
    let automatic = &snapshot["workstreams"][0]["team"];
    assert_eq!(automatic["auto"], json!({"lead": null, "workers": null, "reviewer": null, "speed": "balanced"}));
    let seated = seats(automatic);
    assert_eq!((seated.len(), seated[0].as_str(), seated[4].as_str()), (5, "lead claude opus medium", "reviewer antigravity stand-in-pro default"));
    assert!(seated[1..4].iter().enumerate().all(|(index, seat)| *seat == format!("worker-{} antigravity stand-in-pro default", index + 1)), "{seated:?}");
    // Settings has the most workers of an automatic team.
    ask(&engine, "settings.set", json!({"maxWorkers": 1})).await;
    assert_eq!(seats(&ask(&engine, "snapshot", json!({})).await["workstreams"][0]["team"]).len(), 3);
    ask(&engine, "settings.set", json!({"maxWorkers": 3})).await;
    // The person chooses the CLI of the lead and of the workers, and how fast the team works: the models are not
    // theirs to choose, the reviewer stays off the lead's CLI, and the seats sent with that are not read.
    let unread = json!({"provider": "grok", "model": "grok-small", "effort": "low"});
    let choice = |auto: Value| json!({"id": workstream, "team": {"lead": unread, "workers": [unread], "reviewer": null, "access": "read", "auto": auto}});
    let chosen = json!({"lead": "codex", "workers": "grok", "reviewer": null, "speed": "thorough"});
    let set = ask(&engine, "workstreams.setTeam", choice(chosen.clone())).await;
    let seated = seats(&set["team"]);
    assert_eq!((&set["team"]["access"], &set["team"]["auto"]), (&json!("read"), &chosen));
    assert_eq!(
        (seated[0].as_str(), seated[3].as_str(), seated[4].as_str()),
        ("lead codex gpt-stand-in high", "worker-3 grok grok-stand-in high", "reviewer antigravity stand-in-pro default")
    );
    // Switched to Custom for the first time, the team seeds from the active automatic seats with a single worker.
    let own = ask(&engine, "workstreams.setTeam", choice(Value::Null)).await;
    assert_eq!(own["team"]["auto"], Value::Null);
    assert_eq!(
        seats(&own["team"]),
        [
            "lead codex gpt-stand-in high",
            "worker-1 grok grok-stand-in high",
            "reviewer antigravity stand-in-pro default"
        ]
    );
    // Each seat has an effort; worker-2's is one its model does not take, and a team kept before efforts has none.
    let team = json!({
        "lead": {"provider": "antigravity", "model": "default"},
        "workers": [{"provider": "codex", "model": "gpt-stand-in", "effort": "high"}, {"provider": "claude", "model": "default", "effort": "ultra"}],
        "reviewer": {"provider": "claude", "model": "haiku", "effort": "max"},
        "access": "auto",
    });
    let set = ask(&engine, "workstreams.setTeam", json!({"id": workstream, "team": team})).await;
    let efforts: Vec<&str> = set["team"]["agents"].as_array().unwrap().iter().map(|agent| agent["effort"].as_str().unwrap()).collect();
    assert_eq!(efforts, ["default", "high", "ultra", "max"]);
    // Returning to Auto and back to Custom restores the person's customized two-worker team intact.
    let back_auto = ask(&engine, "workstreams.setTeam", choice(chosen.clone())).await;
    assert_eq!(back_auto["team"]["saved"]["workers"].as_array().unwrap().len(), 2);
    let back_custom = ask(&engine, "workstreams.setTeam", choice(Value::Null)).await;
    assert_eq!(
        seats(&back_custom["team"]),
        [
            "lead antigravity default default",
            "worker-1 codex gpt-stand-in high",
            "worker-2 claude default ultra",
            "reviewer claude haiku max",
        ]
    );
    // Restore Auto access setting to `auto` for the run below, and test per-worker review gating explicitly.
    ask(&engine, "workstreams.setTeam", json!({"id": workstream, "team": team})).await;
    ask(&engine, "settings.set", json!({"reviewCadence": "perWorker"})).await;

    // One request: the lead says what it is starting and hands out two tasks, the reviewer sends the first back once,
    // and the answer comes last.
    let messages = request(&engine, &workstream, "Ship the feature").await;
    let run = &messages[0]["runId"];
    let said = |from: &str, kind: &str| messages.iter().filter(|message| message["from"] == from && message["kind"] == kind).collect::<Vec<_>>();
    assert_eq!((messages[0]["from"].as_str(), messages[0]["main"].as_bool()), (Some("user"), Some(true)));
    let tasks = said("lead", "task");
    assert_eq!(
        tasks.iter().map(|task| (&task["to"][0], &task["body"])).collect::<Vec<_>>(),
        [(&json!("worker-1"), &json!("Do part one.")), (&json!("worker-2"), &json!("Do part two."))]
    );
    assert_eq!(
        said("worker-1", "report").iter().map(|report| &report["body"]).collect::<Vec<_>>(),
        ["Did part one, first try.", "Did part one again, with tests. Fixed."]
    );
    assert_eq!(said("worker-2", "report").len(), 1);
    assert!(said("worker-1", "report").iter().all(|report| report["to"] == json!(["reviewer"]) && report["main"] == false));
    assert_eq!(verdicts(&messages, run, "worker-1"), ["fail", "pass"]);
    assert_eq!(verdicts(&messages, run, "worker-2"), ["pass"]);
    let answer = messages.last().unwrap();
    assert_eq!((answer["from"].as_str(), answer["to"][0].as_str(), answer["main"].as_bool()), (Some("lead"), Some("user"), Some(true)));
    assert_eq!(answer["body"], "All done: both parts are verified.");
    // What the lead wrote before its tasks reached the person before the team started.
    let shown: Vec<&Value> = messages.iter().filter(|message| message["main"] == true).collect();
    assert_eq!(shown.len(), 3);
    assert_eq!((shown[1]["from"].as_str(), shown[1]["to"][0].as_str(), shown[1]["body"].as_str()), (Some("lead"), Some("user"), Some("Two parts, one each.")));
    assert!(shown[1]["seq"].as_i64() < tasks[0]["seq"].as_i64());
    assert!(messages.iter().all(|message| message["runId"] == *run));
    assert_eq!(answer["author"], json!({"name": "Antigravity", "role": "lead", "provider": "antigravity", "model": "default"}));
    assert_eq!(said("worker-1", "report")[0]["author"]["provider"], "codex");
    assert_eq!(said("reviewer", "review")[0]["author"]["model"], "haiku");

    // Each CLI got its own headless command line, and continued its agent's session on the agent's next turn.
    let calls = std::fs::read_to_string(state.join("calls")).unwrap();
    for expected in [
        "--output-format stream-json --mode auto --sandbox",
        "--conversation agy-",
        "codex exec --json --skip-git-repo-check --color never -c approval_policy=\"never\" --sandbox workspace-write --model gpt-stand-in -c model_reasoning_effort=\"high\" -",
        "--model gpt-stand-in -c model_reasoning_effort=\"high\" resume codex-",
        "claude -p --output-format stream-json --verbose --permission-prompts none --permission-mode auto\n",
        "--permission-mode auto --model haiku --effort max --resume claude-",
    ] {
        assert!(calls.contains(expected), "no call with `{expected}` in:\n{calls}");
    }
    assert!(!calls.contains("ultra"), "an effort the model does not take reached a CLI:\n{calls}");

    // Each CLI's usage limits show as the CLI itself gives them: one says the window that moved as its turn goes,
    // which joins what it answered before, one is asked after its turn, and one tells no other program.
    assert_eq!(
        limits(&engine, 0).await,
        json!([
            {"minutes": 300, "used": 42.0, "resetsAt": 1900000000},
            {"minutes": 10080, "used": 6.0, "resetsAt": 1900400000},
            {"minutes": 10080, "used": 21.0, "resetsAt": 1900400000, "label": "Fable weekly limit"},
        ])
    );
    assert_eq!(
        limits(&engine, 1).await,
        json!([{"minutes": 300, "used": 63.0, "resetsAt": 1900000000}, {"minutes": 10080, "used": 12.0, "resetsAt": 1900400000}])
    );
    let providers = ask(&engine, "snapshot", json!({})).await["providers"].clone();
    assert_eq!((&providers[2]["tellsLimits"], &providers[0]["tellsLimits"]), (&json!(true), &json!(true)));
    assert_eq!(
        limits(&engine, 2).await,
        json!([{"minutes": 300, "used": 5.0, "resetsAt": 1900000000}, {"minutes": 10080, "used": 2.0, "resetsAt": 1900400000}])
    );

    // What the agents were told names no CLI, no model and no effort: they know each other by handle alone.
    let told = std::fs::read_to_string(state.join("prompts")).unwrap().replace(&scratch.path().display().to_string(), "").to_lowercase();
    assert!(told.contains("you are @lead") && told.contains("you are @worker-2") && told.contains("you are @reviewer"), "{told}");
    for name in ["claude", "codex", "antigravity", "agy", "grok", "gpt", "haiku", "stand-in", "anthropic", "openai", "google", "gemini", "xai"] {
        assert!(!told.contains(name), "`{name}` is in what the agents were told:\n{told}");
    }
    // What the agents were doing reached the windows as they did it.
    let (mut notes, mut shown) = (Vec::new(), 0);
    while let Ok(event) = events.try_recv() {
        let event: Value = serde_json::from_str(&event).unwrap();
        if event["event"] == "activity" {
            notes.push(format!("{} {}", event["data"]["handle"].as_str().unwrap(), event["data"]["note"].as_str().unwrap()));
        }
        shown += usize::from(event["event"] == "step");
    }
    for expected in ["worker-1 Running npm test", "reviewer Running cargo test", "lead Writing"] {
        assert!(notes.iter().any(|note| note == expected), "no `{expected}` in {notes:?}");
    }

    // Everything an agent did is kept as its log: each tool it used and what its commands printed, turn after turn,
    // each between the message that set the turn off and the one it ended in. Its answer is the message, not a step.
    // A file in the workstream's folder is told from the folder.
    let log = |handle: &'static str| {
        let engine = &engine;
        let asked = json!({"workstreamId": workstream, "runId": run, "handle": handle});
        async move { ask(engine, "steps", asked).await.as_array().cloned().unwrap() }
    };
    let did = |steps: &[Value]| steps.iter().map(|step| format!("{}: {}", step["kind"].as_str().unwrap(), step["body"].as_str().unwrap())).collect::<Vec<_>>();
    let worker = log("worker-1").await;
    assert_eq!(did(&worker), ["tool: Running npm test", "output: 3 passing", "tool: Running npm test", "output: 3 passing"]);
    let reports: Vec<i64> = said("worker-1", "report").iter().map(|report| report["seq"].as_i64().unwrap()).collect();
    let after: Vec<i64> = worker.iter().map(|step| step["after"].as_i64().unwrap()).collect();
    assert!(after[1] < reports[0] && reports[0] <= after[2] && after[3] < reports[1], "{after:?} around {reports:?}");
    let reviewer = log("reviewer").await;
    assert_eq!(did(&reviewer), ["tool: Reading app.ts", "tool: Running cargo test", "output: test result: ok. 3 passed"].repeat(3));
    assert_eq!((&reviewer[0]["detail"], &reviewer[1]["detail"], &worker[0]["detail"]), (&json!("src/app.ts"), &Value::Null, &Value::Null));
    // What one turn did stays together, whatever arrived while it went on: its steps share one place, before the
    // review the turn ended in.
    let places: Vec<i64> = reviewer.iter().map(|step| step["after"].as_i64().unwrap()).collect();
    let reviews: Vec<i64> = said("reviewer", "review").iter().map(|review| review["seq"].as_i64().unwrap()).collect();
    assert_eq!(reviews.len(), 3);
    assert!(
        places.chunks(3).zip(&reviews).all(|(turn, review)| turn.iter().all(|place| *place == turn[0]) && turn[0] < *review),
        "{places:?} before {reviews:?}"
    );
    assert!(log("lead").await.is_empty());
    assert_eq!(shown, worker.len() + reviewer.len() + log("worker-2").await.len());
    // A workstream opens with the last tool each of its agents used, for the list of who is in the chat.
    let opened = ask(&engine, "workstreams.open", json!({"id": workstream})).await;
    let last: Vec<String> =
        opened["last"].as_array().unwrap().iter().map(|step| format!("{} {}", step["handle"].as_str().unwrap(), step["body"].as_str().unwrap())).collect();
    assert!(!last.iter().any(|step| step.starts_with("lead ")), "{last:?}");
    for expected in ["worker-1 Running npm test", "reviewer Running cargo test"] {
        assert_eq!(last.iter().filter(|step| step.starts_with(&expected[..expected.find(' ').unwrap() + 1])).collect::<Vec<_>>(), [expected], "{last:?}");
    }

    // Whoever the person names, it is the lead they write to: it reads the message as it is and decides.
    let messages = request(&engine, &workstream, "@worker-2 Say hello.").await;
    let answer = messages.last().unwrap();
    assert_eq!((answer["from"].as_str(), answer["main"].as_bool(), answer["body"].as_str()), (Some("lead"), Some(true), Some("Hello.")));
    let asked: Vec<&Value> = messages.iter().filter(|message| message["runId"] == answer["runId"]).collect();
    assert_eq!(asked.len(), 2);
    assert_eq!((asked[0]["from"].as_str(), &asked[0]["to"]), (Some("user"), &json!(["lead"])));

    // A team of the person's own has the workers they chose, whatever Settings has as the most of an automatic one,
    // and at most eight. The lead, whose session goes on, is told its team changed at its next turn, once.
    let handles =
        |snapshot: &Value| snapshot["workstreams"][0]["team"]["agents"].as_array().unwrap().iter().map(|agent| agent["handle"].clone()).collect::<Vec<_>>();
    let retold =
        |roster: &str| std::fs::read_to_string(state.join("prompts")).unwrap().matches(&format!("The team changed. Your team is now: {roster}.")).count();
    assert_eq!(retold("@worker-1, @reviewer"), 0);
    ask(&engine, "settings.set", json!({"maxWorkers": 1})).await;
    assert_eq!(handles(&ask(&engine, "snapshot", json!({})).await), ["lead", "worker-1", "worker-2", "reviewer"]);
    assert!(engine.call("settings.set", &json!({"maxWorkers": 9})).await.is_err());
    let with = |workers: usize| {
        let mut team = team.clone();
        team["workers"] = json!(vec![team["workers"][0].clone(); workers]);
        json!({"id": workstream, "team": team})
    };
    assert_eq!(engine.call("workstreams.setTeam", &with(9)).await.unwrap_err(), "A team has between 1 and 8 workers.");
    ask(&engine, "workstreams.setTeam", with(1)).await;
    assert_eq!(handles(&ask(&engine, "snapshot", json!({})).await), ["lead", "worker-1", "reviewer"]);
    request(&engine, &workstream, "Hello there").await;
    request(&engine, &workstream, "Hello again").await;
    assert_eq!(retold("@worker-1, @reviewer"), 1);
    ask(&engine, "workstreams.setTeam", json!({"id": workstream, "team": team})).await;
    assert_eq!(handles(&ask(&engine, "snapshot", json!({})).await), ["lead", "worker-1", "worker-2", "reviewer"]);

    // With one round of the reviewer, a result the reviewer fails goes back to the lead as it is.
    ask(&engine, "settings.set", json!({"reviewRounds": 1})).await;
    let messages = request(&engine, &workstream, "Ship the feature").await;
    assert_eq!(verdicts(&messages, &messages.last().unwrap()["runId"], "worker-1"), ["fail"]);
    assert_eq!(messages.last().unwrap()["body"], "All done: both parts are verified.");

    // A worker who tells the reviewer that the task itself has to change goes straight back to the lead.
    ask(&engine, "settings.set", json!({"reviewRounds": 5})).await;
    let messages = request(&engine, &workstream, "Ship part three").await;
    let run = &messages.last().unwrap()["runId"];
    assert_eq!(verdicts(&messages, run, "worker-1"), ["fail"]);
    let reports: Vec<&Value> = messages.iter().filter(|message| message["runId"] == *run && message["kind"] == "report").collect();
    assert_eq!(
        reports.iter().map(|report| (report["to"][0].as_str().unwrap(), report["body"].as_str().unwrap())).collect::<Vec<_>>(),
        [("reviewer", "Did part three."), ("lead", "BLOCKED: the task has to change before this can pass."),]
    );

    // A worker whose CLI fails shows the person why; the lead hears only that the turn did not finish.
    let messages = request(&engine, &workstream, "Ship part four").await;
    let run = &messages.last().unwrap()["runId"];
    let failed: Vec<&Value> = messages.iter().filter(|message| message["runId"] == *run && message["kind"] == "error").collect();
    assert_eq!(failed[0]["from"], "worker-1");
    assert!(failed[0]["body"].as_str().unwrap().starts_with("Codex could not run: error: model gpt-stand-in is overloaded"), "{failed:?}");
    assert_eq!(retold("@worker-1, @worker-2, @reviewer"), 1);
    let told = std::fs::read_to_string(state.join("prompts")).unwrap();
    assert!(told.contains("### worker-1 could not do the task\n\nTheir turn could not finish."), "{told}");
    for name in ["codex", "gpt", "overloaded"] {
        assert!(!told.to_lowercase().contains(name), "`{name}` is in what the agents were told:\n{told}");
    }

    // A worker who is unsure asks the lead directly (skipping the reviewer). When the lead knows the answer,
    // it delegates the decision back to the worker and finishes without prompting the person.
    let messages = request(&engine, &workstream, "Ship part five").await;
    let run = &messages.last().unwrap()["runId"];
    let reports: Vec<&Value> = messages.iter().filter(|message| message["runId"] == *run && message["kind"] == "report").collect();
    assert_eq!(
        reports.iter().map(|report| (report["to"][0].as_str().unwrap(), report["body"].as_str().unwrap())).collect::<Vec<_>>(),
        [("lead", "QUESTION: Should part five use JSON or CSV?"), ("reviewer", "Built part five with JSON.")]
    );
    assert_eq!(verdicts(&messages, run, "worker-1"), ["pass"]);
    assert_eq!(messages.last().unwrap()["body"], "@You Part five is done with JSON.");

    // When the lead is also unsure after a worker's question, the lead stops and asks the person directly (still
    // without sending the worker's unanswered question to the reviewer).
    let messages = request(&engine, &workstream, "Ship part six").await;
    let run = &messages.last().unwrap()["runId"];
    let reports: Vec<&Value> = messages.iter().filter(|message| message["runId"] == *run && message["kind"] == "report").collect();
    assert_eq!(
        reports.iter().map(|report| (report["to"][0].as_str().unwrap(), report["body"].as_str().unwrap())).collect::<Vec<_>>(),
        [("lead", "QUESTION: Should part six target prod or staging?")]
    );
    assert!(verdicts(&messages, run, "worker-1").is_empty());
    assert!(messages.last().unwrap()["body"].as_str().unwrap().contains("QUESTION: Should part six target prod or staging?"));

    // A run that ends in a question waits on the person until they answer it; a failed turn of the lead waits too.
    let waiting = |snapshot: &Value| (snapshot["workstreams"][0]["waiting"].clone(), snapshot["workstreams"][0]["repliedAt"].clone());
    assert_eq!(waiting(&ask(&engine, "snapshot", json!({})).await), (json!("question"), messages.last().unwrap()["at"].clone()));
    ask(&engine, "send", json!({"workstreamId": workstream, "body": "Staging, please."})).await;
    assert_eq!(waiting(&ask(&engine, "snapshot", json!({})).await).0, Value::Null);
    let messages = request(&engine, &workstream, "Ship part seven").await;
    assert_eq!(messages.last().unwrap()["kind"], "error");
    assert_eq!(waiting(&ask(&engine, "snapshot", json!({})).await), (json!("stopped"), messages.last().unwrap()["at"].clone()));

    // The fourth CLI takes its prompt inside an option and writes its answer in pieces; what it wrote after its last
    // tool is the answer, and its next turn continues its session.
    let on_grok = json!({
        "lead": {"provider": "grok", "model": "grok-stand-in", "effort": "high"},
        "workers": [{"provider": "grok", "model": "default"}],
        "reviewer": null,
        "access": "read",
    });
    ask(&engine, "workstreams.setTeam", json!({"id": workstream, "team": on_grok})).await;
    let messages = request(&engine, &workstream, "Hello, team").await;
    let answer = messages.last().unwrap();
    assert_eq!(
        (answer["body"].as_str(), answer["author"]["name"].as_str(), answer["author"]["provider"].as_str()),
        (Some("Hello."), Some("Grok"), Some("grok"))
    );
    request(&engine, &workstream, "Hello once more").await;
    let calls = std::fs::read_to_string(state.join("calls")).unwrap();
    for expected in ["grok --output-format streaming-json --permission-mode plan --sandbox read-only --model grok-stand-in --effort high\n", "--effort high --resume grok-"] {
        assert!(calls.contains(expected), "no call with `{expected}` in:\n{calls}");
    }
    assert_eq!(limits(&engine, 3).await, json!([{"minutes": 10080, "used": 88.5, "resetsAt": 1900000000}]));
    // With its limits, each CLI says who is signed in and on which plan, where it has a way to say it: Claude Code
    // in two places, Codex over its protocol, Grok Build above its models and in its billing. Antigravity has none.
    assert_eq!(account(&engine, 0).await, json!({"name": "ada@example.com", "plan": "Max"}));
    assert_eq!(account(&engine, 1).await, json!({"name": "ada@example.com", "plan": "Plus"}));
    assert_eq!(account(&engine, 3).await, json!({"name": "grok.com", "plan": "SuperGrok"}));
    let providers = ask(&engine, "snapshot", json!({})).await["providers"].clone();
    assert_eq!((&providers[2]["account"], &providers[2]["planLink"]), (&Value::Null, &Value::Null));
    assert_eq!(providers.as_array().unwrap().iter().map(|provider| provider["canSignOut"] == true).collect::<Vec<_>>(), [true, true, false, true]);
    assert_eq!(providers[3]["planLink"], "https://grok.com/?_s=billing");
    ask(&engine, "workstreams.setTeam", json!({"id": workstream, "team": team})).await;

    // Stopping a team ends its CLI and says so in the chat.
    ask(&engine, "send", json!({"workstreamId": workstream, "body": "Take your time"})).await;
    let slow = state.join("slow.pid");
    for _ in 0..100 {
        if slow.exists() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    let process: i32 = std::fs::read_to_string(&slow).expect("the slow turn started").trim().parse().unwrap();
    assert!(alive(process));
    ask(&engine, "stop", json!({"workstreamId": workstream})).await;
    let messages = chat(&engine, &workstream).await;
    assert_eq!(
        (messages.last().unwrap()["kind"].as_str(), messages.last().unwrap()["body"].as_str()),
        (Some("error"), Some("Stopped before the team finished."))
    );
    // The person stopped it themselves, so it waits on nobody.
    let snapshot = ask(&engine, "snapshot", json!({})).await;
    assert_eq!((&snapshot["workstreams"][0]["working"], &snapshot["workstreams"][0]["waiting"]), (&json!(false), &Value::Null));
    for _ in 0..40 {
        if !alive(process) {
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert!(!alive(process), "the stopped turn's CLI is still running");

    // Writing while workers are running wakes the lead immediately without waiting for the workers to finish,
    // and the workers still complete and report back afterwards.
    let gated_started = state.join("gated.started");
    let gated_go = state.join("gated.go");
    ask(&engine, "send", json!({"workstreamId": workstream, "body": "Run gated task"})).await;
    for _ in 0..100 {
        if gated_started.exists() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert!(gated_started.exists(), "gated worker did not start");
    ask(&engine, "send", json!({"workstreamId": workstream, "body": "Steer check"})).await;
    let mut steered = false;
    for _ in 0..100 {
        let msgs = chat(&engine, &workstream).await;
        if msgs.iter().any(|m| m["body"].as_str() == Some("@You Heard you while worker-1 is still running.")) {
            steered = true;
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert!(steered, "lead did not answer steering message while worker was still running");
    assert_eq!(ask(&engine, "snapshot", json!({})).await["workstreams"][0]["working"], json!(true));
    std::fs::write(&gated_go, "go").unwrap();
    for _ in 0..100 {
        if ask(&engine, "snapshot", json!({})).await["workstreams"][0]["working"] == json!(false) {
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    let messages = chat(&engine, &workstream).await;
    assert_eq!(messages.last().unwrap()["body"].as_str(), Some("@You All finished after steering."));

    // A CLI's plugins, connectors and skills are its own: its own commands list and change them, for the person
    // and not for a folder. Which plugins there are is what its marketplaces say. An initial non-refresh ask lists
    // once and caches; an explicit refresh updates marketplaces (giving Claude Code its maker's own if none was
    // known yet), emits an `extensions` event, and subsequent asks or refreshes within the cooldown reuse the cache.
    let extend = |provider: &'static str, kind: &'static str, action: &'static str, name: &'static str, target: Option<&'static str>| {
        let engine = engine.clone();
        async move { engine.call("providers.extend", &json!({"provider": provider, "kind": kind, "action": action, "name": name, "target": target})).await }
    };
    let skill_path = home.join(".claude/skills/release-notes/SKILL.md");
    std::fs::create_dir_all(skill_path.parent().unwrap()).unwrap();
    std::fs::write(&skill_path, "---\nname: release-notes\ndescription: Writes the notes for a release.\n---\n").unwrap();
    let first = ask(&engine, "providers.extensions", json!({"provider": "claude"})).await;
    assert_eq!((&first["offered"], &first["skills"][0]["name"]), (&json!(0), &json!("release-notes")));
    let (claude, emitted) = refresh_extensions(&engine, "claude").await;
    assert_eq!(claude, emitted);
    assert_eq!(std::fs::read_to_string(state.join("kept-claude/market")).unwrap().trim(), "anthropics/claude-plugins-official");
    assert_eq!((&claude["offered"], &claude["connectors"]), (&json!(3), &json!([])));
    assert_eq!((&claude["pluginsError"], &claude["connectorsError"]), (&Value::Null, &Value::Null));
    assert_eq!(
        claude["skills"],
        json!([{
            "name": "release-notes",
            "description": "Writes the notes for a release.",
            "path": skill_path.display().to_string(),
            "kind": "skill",
        }])
    );
    assert_eq!((&claude["switchesPlugins"], &claude["switchesConnectors"]), (&json!(true), &json!(false)));
    // Subsequent non-refresh asks and rapid manual refreshes within the 8-second cooldown return cached data without
    // re-running marketplace updates.
    let mut no_events = engine.events();
    let again = ask(&engine, "providers.extensions", json!({"provider": "claude"})).await;
    let throttled = ask(&engine, "providers.extensions", json!({"provider": "claude", "refresh": true})).await;
    assert_eq!((again, throttled), (claude.clone(), claude.clone()));
    assert!(no_events.try_recv().is_err());
    assert_eq!(std::fs::read_to_string(state.join("kept-claude/refreshed")).unwrap(), "update\n");
    let offered = |listed: &Value| {
        listed["plugins"]
            .as_array()
            .unwrap()
            .iter()
            .map(|plugin| (plugin["name"].as_str().unwrap().to_owned(), plugin["installed"] == true, plugin["enabled"] == true))
            .collect::<Vec<_>>()
    };
    assert_eq!(
        offered(&claude),
        [("commit-commands".to_owned(), false, false), ("code-review".to_owned(), false, false), ("frontend-design".to_owned(), false, false)]
    );
    assert_eq!(claude["plugins"][1]["description"], "Reviews a change with several agents and reports what holds.");
    // The list says where a plugin comes from; the marketplace's own list, in the folder the CLI keeps it in, says
    // who made it.
    let about = |plugin: &Value| (plugin["author"].clone(), plugin["link"].clone());
    assert_eq!(about(&claude["plugins"][0]), (json!("Anthropic"), json!("https://github.com/anthropics/claude-plugins-official")));
    assert_eq!(about(&claude["plugins"][2]), (json!("Stand-in Studio"), json!("https://github.com/stand-in/frontend-design")));
    let found = ask(&engine, "providers.plugins", json!({"provider": "claude", "query": "studio", "most": 40})).await;
    assert_eq!(found.as_array().unwrap().iter().map(|plugin| plugin["name"].as_str().unwrap()).collect::<Vec<_>>(), ["frontend-design"]);
    // A search looks through all of them, whatever the page started with.
    let found = ask(&engine, "providers.plugins", json!({"provider": "claude", "query": "several agents", "most": 40})).await;
    assert_eq!(found.as_array().unwrap().iter().map(|plugin| plugin["id"].as_str().unwrap()).collect::<Vec<_>>(), ["code-review@stand-in-plugins"]);
    // A search is answered from what the CLI last listed, and asks a CLI that has listed nothing yet.
    assert_eq!(ask(&engine, "providers.plugins", json!({"provider": "grok", "query": "front", "most": 40})).await[0]["name"], "frontend-design");

    // Installed, a plugin leads the list; it is switched off and on, and to ask for what already is goes well.
    let claude = extend("claude", "plugin", "install", "code-review@stand-in-plugins", None).await.unwrap();
    assert_eq!(
        claude["plugins"][0],
        json!({
            "id": "code-review@stand-in-plugins", "name": "code-review", "from": "stand-in-plugins", "version": "1.0.0",
            "description": "Reviews a change with several agents and reports what holds.", "author": "Anthropic",
            "link": "https://github.com/anthropics/claude-plugins-official",
            "installed": true, "enabled": true, "removable": true
        })
    );
    assert_eq!(
        offered(&extend("claude", "plugin", "disable", "code-review@stand-in-plugins", None).await.unwrap())[0],
        ("code-review".to_owned(), true, false)
    );
    extend("claude", "plugin", "enable", "code-review@stand-in-plugins", None).await.unwrap();
    assert_eq!(offered(&extend("claude", "plugin", "enable", "code-review@stand-in-plugins", None).await.unwrap())[0], ("code-review".to_owned(), true, true));
    assert_eq!(
        extend("claude", "plugin", "install", "nowhere@stand-in-plugins", None).await.unwrap_err(),
        "Claude Code could not do that: Plugin nowhere not found in any marketplace"
    );
    assert!(extend("claude", "plugin", "install", "--scope", None).await.is_err());
    assert_eq!(
        offered(&extend("claude", "plugin", "remove", "code-review@stand-in-plugins", None).await.unwrap())[1],
        ("code-review".to_owned(), false, false)
    );
    // Codex installs with `add`, and has no command that switches a plugin off.
    assert_eq!(
        offered(&extend("codex", "plugin", "install", "commit-commands@stand-in-plugins", None).await.unwrap())[0],
        ("commit-commands".to_owned(), true, true)
    );
    assert_eq!(extend("codex", "plugin", "disable", "commit-commands@stand-in-plugins", None).await.unwrap_err(), "Codex has no command for that.");

    // A connector is an address or a command under a name. What it signs in with is never read out.
    let claude = extend("claude", "connector", "install", "linear", Some("https://mcp.linear.app/mcp?key=kept-to-itself")).await.unwrap();
    assert_eq!(
        claude["connectors"],
        json!([{"name": "linear", "target": "https://mcp.linear.app/mcp", "status": "Needs authentication", "enabled": true, "removable": true}])
    );
    assert_eq!(
        extend("claude", "connector", "install", "linear", Some("https://mcp.linear.app/mcp")).await.unwrap_err(),
        "Claude Code could not do that: MCP server linear already exists"
    );
    assert_eq!(extend("claude", "connector", "remove", "linear", None).await.unwrap()["connectors"], json!([]));
    let codex = extend("codex", "connector", "install", "context7", Some("npx -y @upstash/context7-mcp")).await.unwrap();
    assert_eq!(
        codex["connectors"],
        json!([{"name": "context7", "target": "npx -y @upstash/context7-mcp", "status": null, "enabled": true, "removable": true}])
    );
    assert!(!codex.to_string().contains("kept-to-itself"));
    // Antigravity keeps its connectors in its own file, and switches one off without forgetting it.
    extend("antigravity", "connector", "install", "files", Some("node files.js")).await.unwrap();
    let antigravity = extend("antigravity", "connector", "disable", "files", None).await.unwrap();
    assert_eq!(
        (&antigravity["connectors"][0]["name"], &antigravity["connectors"][0]["enabled"], &antigravity["switchesConnectors"]),
        (&json!("files"), &json!(false), &json!(true))
    );
    // Signing out is the CLI's own command. What it said of the account goes with the sign-in, and the next one
    // to sign in is asked about at once.
    ask(&engine, "providers.signOut", json!({"provider": "grok"})).await;
    let out = settled(&engine, 3).await;
    assert_eq!((&out["signedIn"], &out["account"], &out["limits"], &out["error"]), (&json!(false), &Value::Null, &json!([]), &Value::Null));
    ask(&engine, "providers.signIn", json!({"provider": "grok"})).await;
    assert_eq!(settled(&engine, 3).await["signedIn"], true);
    assert_eq!(account(&engine, 3).await["plan"], "SuperGrok");
    assert!(ask(&engine, "providers.signOut", json!({"provider": "antigravity"})).await.is_null());
    let refused = settled(&engine, 2).await;
    assert_eq!((&refused["signedIn"], refused["error"].as_str().unwrap().contains("only in its own interface")), (&json!(true), true));

    // These are the CLIs' own folders in the person's home, written here by the stand-ins and by this test.
    std::fs::remove_dir_all(home.join(".claude")).unwrap();
    std::fs::remove_dir_all(home.join(".gemini")).unwrap();

    // Everything Umbratic keeps is in its data folder.
    let kept: Vec<String> = std::fs::read_dir(&data).unwrap().map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned()).collect();
    assert!(kept.iter().all(|name| name.starts_with("umbratic.sqlite")), "{kept:?}");
    assert_eq!(std::fs::read_dir(&home).unwrap().count(), 0, "something was written to the home folder");
    assert!(only_holds(&project, &[]), "the stand-ins write nothing, so the project stays empty");
}

fn alive(process: i32) -> bool {
    // A stopped process that nobody has waited for yet still answers a signal; its state says it is gone.
    std::fs::read_to_string(format!("/proc/{process}/stat")).map(|stat| !stat.contains(") Z ")).unwrap_or_else(|_| unsafe { libc::kill(process, 0) == 0 })
}

fn only_holds(folder: &Path, names: &[&str]) -> bool {
    std::fs::read_dir(folder).unwrap().all(|entry| names.contains(&entry.unwrap().file_name().to_string_lossy().as_ref()))
}
