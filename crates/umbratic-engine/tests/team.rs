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

/// What a stand-in answers, written as the inside of a JSON string. A lead calls its tools through the engine's
/// own `--mcp-bridge`, as a real CLI would through its MCP client, and keeps each answer in `tools`.
const BRAIN: &str = r#"
tool() {
  said=$(printf '%s\n%s\n%s\n' \
    '{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2024-11-05","capabilities":{},"clientInfo":{"name":"stand-in","version":"1"}}}' \
    '{"jsonrpc":"2.0","method":"notifications/initialized"}' \
    "{\"jsonrpc\":\"2.0\",\"id\":2,\"method\":\"tools/call\",\"params\":{\"name\":\"$1\",\"arguments\":$2}}" \
    | "$UMBRATIC_BRIDGE_BIN" --mcp-bridge | tail -n 1)
  printf '%s %s\n' "$1" "$said" >> "$UMBRATIC_STAND_IN/tools"
}
status=
keep_open=
case "$prompt" in
  *'Verify a finished task against its request.'*)
    case "$(cat part_one.txt 2>/dev/null)" in
      'first try') reply='The tests are missing.\nVERDICT: FAIL' ;;
      *) reply='Ran the tests; they pass.\nVERDICT: PASS' ;;
    esac ;;
  *'(in #general): Ship the feature'*)
    tool start_task '{"title":"Part one","prompt":"Do part one.","writes":true}'
    tool start_task '{"title":"Part one again","prompt":"Do part one again.","writes":true,"worker":"worker-2"}'
    tool start_task '{"title":"Part two","prompt":"Do part two.","writes":false}'
    tool start_task '{"title":"Part three","prompt":"Do part three.","writes":false}'
    tool start_task '{"title":"Part three","prompt":"Do part three.","writes":false,"worker":"worker-1"}'
    tool start_task '{"title":"Part three","prompt":"Do part three.","writes":false,"worker":"worker-9"}'
    tool start_task "{\"title\":\"Part three\",\"prompt\":\"$(printf '%40001s' '' | tr ' ' x)\",\"writes\":false}"
    reply='Two parts, one each.' ;;
  *'(in #general): Ship part four'*) tool start_task '{"title":"Part four","prompt":"Do part four.","writes":true}'; reply='Starting part four.' ;;
  *'(in #general): Ship part five'*) tool start_task '{"title":"Part five","prompt":"Do part five.","writes":true}'; reply='Starting part five.' ;;
  *'(in #general): Ship part six'*) tool start_task '{"title":"Part six","prompt":"Do part six.","writes":true}'; reply='Starting part six.' ;;
  *'(in #general): Ship part seven'*) echo "error: the stand-in lead is overloaded" >&2; exit 1 ;;
  *'(in #general): Take your time'*)
    tool start_task '{"title":"Slow","prompt":"Take it slow.","writes":false}'
    echo $$ > "$UMBRATIC_STAND_IN/slow.pid"; sleep 30; reply='Done at last.' ;;
  *'(in #general): Run gated task'*) tool start_task '{"title":"Gated","prompt":"Do the gated slow task.","writes":false}'; reply='Starting worker-1.' ;;
  *'(in #general): Every Friday at 9, draft the weekly update'*)
    tool schedule '{"title":"Weekly update","prompt":"Draft the weekly update from what shipped.","schedule":{"kind":"weekly","days":["fri"],"time":"09:00"}}'
    tool schedule '{"title":"Too often","prompt":"Check.","schedule":{"kind":"every","minutes":5}}'
    tool list_schedules '{}'
    reply='Scheduled the weekly update for Fridays at 9:00 AM.' ;;
  *"Automation 'Weekly update' (in #general), on its schedule: Draft the weekly update from what shipped."*) reply='@You Here is the weekly update.' ;;
  *'(in #general): Steer check'*) reply='@You Heard you while worker-1 is still running.' ;;
  *'(in #general): Ship part eight'*) tool start_task '{"title":"Part eight","prompt":"Do part eight.","writes":false}'; reply='Starting part eight.' ;;
  *'(in #general): Start the long task'*) tool start_task '{"title":"Long","prompt":"Take it slow.","writes":false}'; reply='Starting the long task.' ;;
  *'(in #general): Map the code in parts'*)
    tool start_task '{"title":"Map part A","prompt":"Map part A.","writes":false}'
    tool start_task '{"title":"Map part B","prompt":"Map part B.","writes":false}'
    status='Splitting this in two: part A and part B.'; reply=NOTHING ;;
  *'(in #general): Quiet then real'*) keep_open=1; reply=NOTHING ;;
  *'(in #general): Finish quiet then real'*) reply='@You All done.' ;;
  *'(in #general): Quiet twice'*) keep_open=1; reply=NOTHING ;;
  *'(in #general): Finish quiet twice'*) reply=NOTHING ;;
  *'reply with only NOTHING.'*)
    reply=NOTHING
    printf '%s\n' "$prompt" | grep -E "^worker-[0-9]+ (finished|asks about|could not go on with) task [0-9]+ '" > "$UMBRATIC_STAND_IN/heard"
    while IFS= read -r line; do
      id=$(printf '%s\n' "$line" | sed "s/.* task \([0-9][0-9]*\) '.*/\1/")
      case "$line" in
        *'could not go on with'*) reply='@You worker-1 could not do part four.' ;;
        *"asks about"*"'Part five'"*) tool message_task "{\"task\":$id,\"body\":\"Use JSON for part five.\"}" ;;
        *"asks about"*"'Part six'"*) reply='@You We need your call before continuing.\n\nQUESTION: Should part six target prod or staging?\n- Staging (recommended): safe to test first\n- Production: deploy live immediately' ;;
        *'finished'*)
          tool finish_task "{\"task\":\"$id\"}"
          case "$line $said" in
            *'sent its diff to reviewer in the background'*) ;;
            *"'Part one'"*) reply='@You Part one is done, with tests.' ;;
            *"'Part three'"*)
              case "$prompt" in
                *'No task is still running.'*)
                  [ "$(cat part_one.txt 2>/dev/null)" = 'with tests' ] && reply='@You Part one is done, with tests.' ;;
              esac ;;
            *"'Part five'"*) reply='@You Part five is done with JSON.' ;;
            *"'Part six'"*) reply='@You Part six is on staging.' ;;
            *"'Gated'"*) reply='@You All finished after steering.' ;;
            *"'Part eight'"*) reply='@You Part eight is done.' ;;
            *"'Map part B'"*)
              case "$prompt" in
                *'No task is still running. You asked:'*'> Map the code in parts'*)
                  status='Both parts are back.'; reply='@You Part A holds the parser; part B holds the tests.' ;;
              esac ;;
          esac ;;
      esac
    done < "$UMBRATIC_STAND_IN/heard"
    printf '%s\n' "$prompt" | grep -E "^(FAIL: reviewer sent|PASS: task )" > "$UMBRATIC_STAND_IN/reviewed"
    while IFS= read -r line; do
      id=$(printf '%s\n' "$line" | sed "s/.* task \([0-9][0-9]*\) '.*/\1/")
      case "$line" in
        *'FAIL: reviewer sent'*"'Part one'"*) tool message_task "{\"task\":\"$id\",\"body\":\"Add the tests the reviewer asked for.\"}" ;;
        *'PASS:'*"'Part one'"*)
          case "$prompt" in
            *'No task is still running.'*) reply='@You Part one is done, with tests.' ;;
          esac ;;
      esac
    done < "$UMBRATIC_STAND_IN/reviewed" ;;
  *'Task:'*'Do part four.'*'An earlier turn on this task did not finish.'*'wrote to you about your task'*'Try it again.'*) reply='Did part four after all.' ;;
  *'wrote to you about your task'*'Try it again.'*) reply='What task?' ;;
  *'wrote to you about your task'*'Add the tests'*) printf '%s\n' 'with tests' > part_one.txt; reply='Part one now has tests.' ;;
  *'wrote to you about your task'*'Use JSON'*) reply='Built part five with JSON.' ;;
  *'wrote to you about your task'*'Staging, please.'*) reply='Deployed part six to staging.' ;;
  *'Task:'*'Take it slow.'*) echo $$ > "$UMBRATIC_STAND_IN/long.pid"; sleep 30; reply='Done at last.' ;;
  *'Task:'*'gated slow task'*) : > "$UMBRATIC_STAND_IN/gated.started"; while [ ! -f "$UMBRATIC_STAND_IN/gated.go" ]; do sleep 0.05; done; reply='Steered worker finished.' ;;
  *'Task:'*'Do part one.'*) printf '%s\n' 'first try' > part_one.txt; reply='Did part one, first try.' ;;
  *'Task:'*'Do part two.'*) reply='Did part two.' ;;
  *'Task:'*'Do part three.'*) reply='Did part three.' ;;
  *'Task:'*'Do part eight.'*) reply='Did part eight.' ;;
  *'Task:'*'Map part A.'*) reply='Part A holds the parser.' ;;
  *'Task:'*'Map part B.'*) while [ ! -f "$UMBRATIC_STAND_IN/map.go" ]; do sleep 0.05; done; reply='Part B holds the tests.' ;;
  *'Task:'*'Do part four.'*) echo "error: model gpt-stand-in is overloaded" >&2; exit 1 ;;
  *'Task:'*'Do part five.'*) reply='QUESTION: Should part five use JSON or CSV?' ;;
  *'Task:'*'Do part six.'*) reply='QUESTION: Should part six target prod or staging?' ;;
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
  turn=0
  while IFS= read -r line; do
    prompt=$(printf '%s\n' "$line" | perl -ne 'if (/"text":"((?:[^"\\]|\\.)*)"/) { $s = $1; $s =~ s/\\(.)/$1 eq "n" ? "\n" : $1 eq "t" ? "\t" : $1/ge; print $s }')
    turn=$((turn + 1))
    printf '%s\n' "$prompt" >> "$UMBRATIC_STAND_IN/prompts"
    . "$UMBRATIC_STAND_IN/brain"
    if [ "$turn" -eq 1 ]; then
      printf '{"type":"system","subtype":"init","session_id":"%s"}\n' "$session"
      printf '{"type":"user","isReplay":true,"message":{"role":"user","content":[]}}\n'
      printf '{"type":"rate_limit_event","rate_limit_info":{"status":"allowed","unifiedWindows":{"five_hour":{"utilization":0.42,"resetsAt":1900000000}}}}\n'
      printf '{"type":"assistant","parent_tool_use_id":null,"message":{"content":[{"type":"tool_use","id":"toolu_0","name":"Read","input":{"file_path":"%s/src/app.ts"}}]}}\n' "$(cat "$UMBRATIC_STAND_IN/folder")"
      printf '{"type":"user","parent_tool_use_id":null,"message":{"content":[{"tool_use_id":"toolu_0","type":"tool_result","content":"1\\texport {}"}]}}\n'
      printf '{"type":"assistant","parent_tool_use_id":null,"message":{"content":[{"type":"tool_use","id":"toolu_1","name":"Bash","input":{"command":"cargo test"}}]}}\n'
      printf '{"type":"user","parent_tool_use_id":null,"message":{"content":[{"tool_use_id":"toolu_1","type":"tool_result","content":"test result: ok. 3 passed","is_error":false}]}}\n'
    else
      printf '{"type":"user","isReplay":true,"message":{"role":"user","content":[]}}\n'
      if [ -z "$keep_open" ]; then
        printf '{"type":"system","subtype":"background_tasks_changed","tasks":[]}\n'
      fi
    fi
    if [ -n "$keep_open" ]; then
      printf '{"type":"system","subtype":"background_tasks_changed","tasks":[{"id":"stand-in"}]}\n'
    fi
    printf '{"type":"assistant","message":{"content":[{"type":"text","text":"%s"}]}}\n' "$reply"
    printf '{"type":"result","subtype":"success","is_error":false,"result":"%s","session_id":"%s"}\n' "$reply" "$session"
    if [ -n "$keep_open" ]; then
      printf '%s\n' "$turn" > "$UMBRATIC_STAND_IN/live.ready"
    fi
  done
else
  prompt=$(cat)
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
fi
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
while IFS= read -r line; do
  req_id=$(printf '%s\n' "$line" | python3 -c 'import json,sys; print(json.load(sys.stdin).get("id",""))')
  case "$line" in
    *'"method":"initialize"'*)
      printf '{"jsonrpc":"2.0","id":%s,"result":{"protocolVersion":1,"agentCapabilities":{"loadSession":true,"promptCapabilities":{"image":true},"sessionCapabilities":{"resume":{},"additionalDirectories":{}}}}}\n' "$req_id" ;;
    *'"method":"session/new"'*)
      # Extract per-session umbratic bridge env vars from mcpServers so `tool()` in BRAIN uses them.
      eval "$(printf '%s\n' "$line" | python3 -c 'import json,sys,shlex
msg=json.load(sys.stdin)
for s in msg.get("params",{}).get("mcpServers",[]):
  if s.get("name")=="umbratic":
    for e in s.get("env",[]):
      print("export " + e["name"] + "=" + shlex.quote(str(e["value"])))')"
      printf '{"jsonrpc":"2.0","id":%s,"result":{"sessionId":"%s","modes":{"currentModeId":"default","availableModes":[{"id":"default"},{"id":"auto"},{"id":"plan"}]}}}\n' "$req_id" "$session" ;;
    *'"method":"session/resume"'*|*'"method":"session/load"'*)
      session=$(printf '%s\n' "$line" | python3 -c 'import json,sys; print(json.load(sys.stdin)["params"]["sessionId"])')
      echo "agy $* resume $session" >> "$UMBRATIC_STAND_IN/calls"
      eval "$(printf '%s\n' "$line" | python3 -c 'import json,sys,shlex
msg=json.load(sys.stdin)
for s in msg.get("params",{}).get("mcpServers",[]):
  if s.get("name")=="umbratic":
    for e in s.get("env",[]):
      print("export " + e["name"] + "=" + shlex.quote(str(e["value"])))')"
      printf '{"jsonrpc":"2.0","id":%s,"result":{"sessionId":"%s"}}\n' "$req_id" "$session" ;;
    *'"method":"session/set_mode"'*|*'"method":"session/set_config_option"'*)
      printf '{"jsonrpc":"2.0","id":%s,"result":{}}\n' "$req_id" ;;
    *'"method":"session/prompt"'*)
      prompt=$(printf '%s\n' "$line" | python3 -c 'import json,sys; blocks=json.load(sys.stdin)["params"]["prompt"]; print("\n".join(b.get("text","") for b in blocks if b.get("type")=="text"))')
      printf '%s\n' "$prompt" >> "$UMBRATIC_STAND_IN/prompts"
      . "$UMBRATIC_STAND_IN/brain"
      # What it says as it hands out work, before the tool it does that with.
      if [ -n "$status" ]; then
        printf '{"jsonrpc":"2.0","method":"session/update","params":{"sessionId":"%s","update":{"sessionUpdate":"agent_message_chunk","content":{"type":"text","text":"%s"}}}}\n' "$session" "$status"
        printf '{"jsonrpc":"2.0","method":"session/update","params":{"sessionId":"%s","update":{"sessionUpdate":"tool_call","toolCallId":"handing","title":"MCP Tool umbratic_start_task","kind":"other","status":"completed"}}}\n' "$session"
      fi
      printf '{"jsonrpc":"2.0","method":"session/update","params":{"sessionId":"%s","update":{"sessionUpdate":"agent_message_chunk","content":{"type":"text","text":"%s"}}}}\n' "$session" "$reply"
      printf '{"jsonrpc":"2.0","id":%s,"result":{"stopReason":"end_turn"}}\n' "$req_id"
      exit 0 ;;
  esac
done
"#;

/// Grok Build runs over ACP (`grok agent --no-leader ... stdio`) and answers billing/model probes over the same pipe.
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
    session=grok-$$
    while IFS= read -r line; do
      req_id=$(printf '%s\n' "$line" | python3 -c 'import json,sys; print(json.load(sys.stdin).get("id",""))')
      case "$line" in
        *'"method":"initialize"'*)
          printf '{"jsonrpc":"2.0","id":%s,"result":{"protocolVersion":1,"agentCapabilities":{"loadSession":true,"promptCapabilities":{"image":true},"sessionCapabilities":{"resume":{},"additionalDirectories":{}}},"_meta":{"agentVersion":"9.9.9","modelState":{"currentModelId":"grok-stand-in","availableModels":[{"modelId":"grok-stand-in","name":"Grok Stand-in","_meta":{"totalContextTokens":256000,"supportsReasoningEffort":true,"reasoningEffort":"high","reasoningEfforts":[{"id":"xhigh","value":"xhigh","label":"Extra High","default":false},{"id":"high","value":"high","label":"High","default":true},{"id":"medium","value":"medium","label":"Medium","default":false},{"id":"low","value":"low","label":"Low","default":false}]}},{"modelId":"grok-small","name":"Grok Small","_meta":{"supportsReasoningEffort":true,"reasoningEffort":"high","reasoningEfforts":[{"id":"high","value":"high","label":"High","default":true},{"id":"medium","value":"medium","label":"Medium","default":false},{"id":"low","value":"low","label":"Low","default":false}]}}]}}}}\n' "$req_id" ;;
        *'"_x.ai/billing"'*)
          printf '{"jsonrpc":"2.0","id":%s,"result":{"config":{"creditUsagePercent":88.5,"currentPeriod":{"type":"USAGE_PERIOD_TYPE_WEEKLY","end":"2030-03-17T17:46:40Z"}},"subscription_tier":"SuperGrok"}}\n' "$req_id" ;;
        *'"method":"session/new"'*)
          echo "grok $*" >> "$UMBRATIC_STAND_IN/calls"
          eval "$(printf '%s\n' "$line" | python3 -c 'import json,sys,shlex
msg=json.load(sys.stdin)
for s in msg.get("params",{}).get("mcpServers",[]):
  if s.get("name")=="umbratic":
    for e in s.get("env",[]):
      print("export " + e["name"] + "=" + shlex.quote(str(e["value"])))')"
          printf '{"jsonrpc":"2.0","id":%s,"result":{"sessionId":"%s","modes":{"currentModeId":"default","availableModes":[{"id":"default"},{"id":"auto"},{"id":"plan"},{"id":"bypassPermissions"}]},"configOptions":[{"id":"thought_level","category":"thought_level","currentValue":"medium","options":[{"value":"low"},{"value":"medium"},{"value":"high"},{"value":"xhigh"}]}]}}\n' "$req_id" "$session" ;;
        *'"method":"session/resume"'*|*'"method":"session/load"'*)
          session=$(printf '%s\n' "$line" | python3 -c 'import json,sys; print(json.load(sys.stdin)["params"]["sessionId"])')
          echo "grok $* resume $session" >> "$UMBRATIC_STAND_IN/calls"
          eval "$(printf '%s\n' "$line" | python3 -c 'import json,sys,shlex
msg=json.load(sys.stdin)
for s in msg.get("params",{}).get("mcpServers",[]):
  if s.get("name")=="umbratic":
    for e in s.get("env",[]):
      print("export " + e["name"] + "=" + shlex.quote(str(e["value"])))')"
          printf '{"jsonrpc":"2.0","id":%s,"result":{"sessionId":"%s"}}\n' "$req_id" "$session" ;;
        *'"method":"session/set_mode"'*|*'"method":"session/set_config_option"'*)
          printf '{"jsonrpc":"2.0","id":%s,"result":{}}\n' "$req_id" ;;
        *'"method":"session/prompt"'*)
          prompt=$(printf '%s\n' "$line" | python3 -c 'import json,sys; blocks=json.load(sys.stdin)["params"]["prompt"]; print("\n".join(b.get("text","") for b in blocks if b.get("type")=="text"))')
          printf '%s\n' "$prompt" >> "$UMBRATIC_STAND_IN/prompts"
          . "$UMBRATIC_STAND_IN/brain"
          printf '{"jsonrpc":"2.0","method":"session/update","params":{"sessionId":"%s","update":{"sessionUpdate":"agent_thought_chunk","content":{"type":"text","text":"Looking."}}}}\n' "$session"
          printf '{"jsonrpc":"2.0","method":"session/update","params":{"sessionId":"%s","update":{"sessionUpdate":"agent_message_chunk","content":{"type":"text","text":"Let me look."}}}}\n' "$session"
          printf '{"jsonrpc":"2.0","method":"session/update","params":{"sessionId":"%s","update":{"sessionUpdate":"tool_call","toolCallId":"call_1","title":"Read","kind":"read","status":"in_progress","rawInput":{"path":"src/main.rs"}}}}\n' "$session"
          printf '{"jsonrpc":"2.0","method":"session/update","params":{"sessionId":"%s","update":{"sessionUpdate":"agent_message_chunk","content":{"type":"text","text":"%s"}}}}\n' "$session" "$reply"
          printf '{"jsonrpc":"2.0","id":%s,"result":{"stopReason":"end_turn"}}\n' "$req_id"
          exit 0 ;;
      esac
    done
    exit 0 ;;
esac
exit 1
"#;

/// OpenCode runs over ACP (`opencode acp`) for turns, and answers model/version probes as before.
const OPENCODE: &str = r#"#!/bin/sh
case "$1" in
  --version) echo "opencode v9.9.9"; exit 0 ;;
  models) printf 'ollama/qwen3-coder\nopencode/big-pickle\n'; exit 0 ;;
  auth) echo '[]'; exit 0 ;;
  api) echo '[{"id":"qwen3-coder","providerID":"ollama","variants":[{"id":"high"}],"limit":{"context":262144}}]'; exit 0 ;;
esac
echo "opencode $* autoupdate=$OPENCODE_DISABLE_AUTOUPDATE" >> "$UMBRATIC_STAND_IN/calls"
session=ses_$$
while IFS= read -r line; do
  req_id=$(printf '%s\n' "$line" | python3 -c 'import json,sys; print(json.load(sys.stdin).get("id",""))')
  case "$line" in
    *'"method":"initialize"'*)
      printf '{"jsonrpc":"2.0","id":%s,"result":{"protocolVersion":1,"agentCapabilities":{"loadSession":true,"promptCapabilities":{"image":true},"sessionCapabilities":{"resume":{},"additionalDirectories":{}}}}}\n' "$req_id" ;;
    *'"method":"session/new"'*)
      eval "$(printf '%s\n' "$line" | python3 -c 'import json,sys,shlex
msg=json.load(sys.stdin)
for s in msg.get("params",{}).get("mcpServers",[]):
  if s.get("name")=="umbratic":
    for e in s.get("env",[]):
      print("export " + e["name"] + "=" + shlex.quote(str(e["value"])))')"
      printf '{"jsonrpc":"2.0","id":%s,"result":{"sessionId":"%s","configOptions":[{"id":"model","category":"model","currentValue":"opencode/big-pickle","options":[{"value":"ollama/qwen3-coder"},{"value":"opencode/big-pickle"}]},{"id":"effort","category":"thought_level","currentValue":"default","options":[{"value":"default"},{"value":"high"}]}]}}\n' "$req_id" "$session" ;;
    *'"method":"session/resume"'*|*'"method":"session/load"'*)
      session=$(printf '%s\n' "$line" | python3 -c 'import json,sys; print(json.load(sys.stdin)["params"]["sessionId"])')
      printf '{"jsonrpc":"2.0","id":%s,"result":{"sessionId":"%s"}}\n' "$req_id" "$session" ;;
    *'"method":"session/set_mode"'*|*'"method":"session/set_config_option"'*)
      printf '{"jsonrpc":"2.0","id":%s,"result":{}}\n' "$req_id" ;;
    *'"method":"session/prompt"'*)
      prompt=$(printf '%s\n' "$line" | python3 -c 'import json,sys; blocks=json.load(sys.stdin)["params"]["prompt"]; print("\n".join(b.get("text","") for b in blocks if b.get("type")=="text"))')
      printf '%s\n' "$prompt" >> "$UMBRATIC_STAND_IN/prompts"
      . "$UMBRATIC_STAND_IN/brain"
      printf '{"jsonrpc":"2.0","method":"session/update","params":{"sessionId":"%s","update":{"sessionUpdate":"tool_call","toolCallId":"call_1","title":"Read src/main.rs","kind":"read","status":"in_progress","rawInput":{"path":"src/main.rs"}}}}\n' "$session"
      printf '{"jsonrpc":"2.0","method":"session/update","params":{"sessionId":"%s","update":{"sessionUpdate":"agent_message_chunk","content":{"type":"text","text":"%s"}}}}\n' "$session" "$reply"
      printf '{"jsonrpc":"2.0","method":"session/update","params":{"sessionId":"%s","update":{"sessionUpdate":"usage_update","used":900,"size":262144}}}\n' "$session"
      printf '{"jsonrpc":"2.0","id":%s,"result":{"stopReason":"end_turn"}}\n' "$req_id"
      exit 0 ;;
  esac
done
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

/// Sends a message and waits for the team to be done with it. Returns the channel's whole chat.
async fn request(engine: &Arc<Engine>, channel: &str, body: &str) -> Vec<Value> {
    ask(engine, "send", json!({"channelId": channel, "body": body})).await;
    settle(engine, channel).await
}

/// Waits for the lead and every worker to be done. Returns the channel's whole chat.
async fn settle(engine: &Arc<Engine>, channel: &str) -> Vec<Value> {
    for _ in 0..400 {
        tokio::time::sleep(Duration::from_millis(50)).await;
        if ask(engine, "snapshot", json!({})).await["channels"][0]["working"] == false {
            return chat(engine, channel).await;
        }
    }
    panic!("the team never finished");
}

/// A task of a channel, as it is now.
async fn task(engine: &Arc<Engine>, channel: &str, id: &str) -> Value {
    let opened = ask(engine, "channels.open", json!({"id": channel})).await;
    opened["tasks"].as_array().unwrap().iter().find(|task| task["id"] == id).cloned().unwrap_or_else(|| panic!("no task {id}"))
}

/// What the lead's tools answered, in order: each tool's name, whether it refused, and what it said.
fn tools(state: &Path) -> Vec<(String, bool, String)> {
    let kept = std::fs::read_to_string(state.join("tools")).unwrap_or_default();
    kept.lines()
        .map(|line| {
            let (name, said) = line.split_once(' ').unwrap();
            let said: Value = serde_json::from_str(said).unwrap_or_else(|_| panic!("not an answer: {line}"));
            (name.to_owned(), said["result"]["isError"] == true, said["result"]["content"][0]["text"].as_str().unwrap().to_owned())
        })
        .collect()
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

async fn chat(engine: &Arc<Engine>, channel: &str) -> Vec<Value> {
    ask(engine, "channels.open", json!({"id": channel})).await["messages"].as_array().cloned().unwrap()
}

/// The verdicts the reviewer gave one task, in order.
fn verdicts<'a>(messages: &'a [Value], thread: &str) -> Vec<&'a str> {
    let reviews = messages.iter().filter(|message| message["thread"] == thread && message["kind"] == "review" && message["to"] == json!(["lead"]));
    reviews.map(|review| review["verdict"].as_str().unwrap()).collect()
}

/// The whole run is one long function, whose frame in a debug build is larger than a test thread's stack.
#[test]
fn a_team_on_every_cli_takes_a_request_through_workers_and_review() {
    let runtime = tokio::runtime::Builder::new_multi_thread().enable_all().build().unwrap();
    let run = std::thread::Builder::new().stack_size(16 << 20).spawn(move || runtime.block_on(whole_run())).unwrap();
    if let Err(panic) = run.join() {
        std::panic::resume_unwind(panic);
    }
}

async fn whole_run() {
    let scratch = tempfile::tempdir().unwrap();
    let place = |name: &str| {
        let place = scratch.path().join(name);
        std::fs::create_dir_all(&place).unwrap();
        place
    };
    // The stand-ins keep what they saw where OpenCode keeps its state: on a Mac its turns run in a sandbox that lets
    // them write there, and in the folders they work in, and nowhere else (`sandbox.rs`).
    let (bin, state, home, data, project) = (place("bin"), place("xdg-state/opencode"), place("home"), scratch.path().join("data"), place("project"));
    for (name, program) in [("claude", CLAUDE), ("codex", CODEX), ("grok", GROK), ("opencode", OPENCODE), ("curl", CURL)] {
        std::fs::write(bin.join(name), program).unwrap();
        std::fs::set_permissions(bin.join(name), std::fs::Permissions::from_mode(0o755)).unwrap();
    }
    std::fs::write(state.join("agy"), AGY).unwrap();
    std::fs::write(state.join("brain"), BRAIN).unwrap();
    std::fs::write(state.join("extensions"), EXTENSIONS).unwrap();
    // The one test of this file, so nothing else reads the environment while it changes.
    std::env::set_var("PATH", format!("{}:/usr/bin:/bin", bin.display()));
    std::env::set_var("HOME", &home);
    std::env::set_var("XDG_STATE_HOME", scratch.path().join("xdg-state"));
    std::env::set_var("PYTHONDONTWRITEBYTECODE", "1");
    std::env::set_var("UMBRATIC_STAND_IN", &state);
    std::env::set_var("UMBRATIC_BRIDGE_BIN", env!("CARGO_BIN_EXE_umbratic-engine"));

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
            {"id": "gpt-stand-in", "label": "GPT Stand-in", "efforts": ["low", "high"], "fast": false, "default": false},
            {"id": "gpt-small", "label": "GPT Small", "efforts": ["low"], "fast": false, "default": false},
        ])
    );
    // Claude Code's are the ones it says it offers the account, by the names it gives them, its default first.
    assert_eq!(models(0), ["opus", "claude-fable-5-2[1m]", "sonnet", "haiku"]);
    assert_eq!(providers[0]["models"][1]["label"], "Fable 5.2");
    assert_eq!(providers[0]["models"][3], json!({"id": "haiku", "label": "Haiku 5.5", "efforts": ["low", "medium", "high", "xhigh", "max"], "fast": false, "default": false}));
    assert_eq!(providers[0]["models"][0]["default"], true);
    assert_eq!(providers[2]["models"][0]["efforts"], json!([]));
    assert_eq!((&providers[3]["name"], &providers[3]["version"]), (&json!("Grok Build"), &json!("9.9.9")));
    assert_eq!(models(3), ["grok-stand-in", "grok-small"]);
    // Grok Build's names and efforts are the ones it tells a program that embeds it, each model its own.
    assert_eq!(providers[3]["models"][0], json!({"id": "grok-stand-in", "label": "Grok Stand-in", "efforts": ["low", "medium", "high", "xhigh"], "fast": false, "default": true}));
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

    // A channel works in a folder, with the one team every channel has.
    let created = ask(&engine, "channels.create", json!({"name": "general", "folder": project})).await;
    assert_eq!((&created["name"], &created["kind"]), (&json!("general"), &json!("channel")));
    let channel = created["id"].as_str().unwrap().to_owned();
    std::fs::write(state.join("folder"), project.display().to_string()).unwrap();
    // That team starts on Auto, each seat on its CLI's own default at its default effort: the lead on the first CLI of
    // its order with room, the one worker on the CLI with the most room, and the reviewer on a CLI that neither is on.
    // Claude Code says which model is its default; Antigravity and Codex do not, and pick theirs themselves.
    let seats = |team: &Value| {
        let seat = |agent: &Value| ["handle", "provider", "model", "effort"].map(|field| agent[field].as_str().unwrap().to_owned()).join(" ");
        team["agents"].as_array().unwrap().iter().map(seat).collect::<Vec<_>>()
    };
    let automatic = ask(&engine, "snapshot", json!({})).await["team"].clone();
    assert_eq!(
        seats(&automatic),
        ["lead claude opus default", "worker-1 antigravity default default", "reviewer codex default default"]
    );
    assert!(automatic["agents"].as_array().unwrap().iter().all(|agent| agent["auto"] == true));
    assert_eq!(automatic["access"], "auto");
    // A seat the person pins stays as they pinned it, and the others stay the engine's choice.
    let pinned = json!({"provider": "grok", "model": "grok-small", "effort": "low"});
    let mixed = ask(&engine, "team.set", json!({"lead": null, "workers": [null, pinned], "reviewer": null, "review": true, "access": "read"})).await;
    assert_eq!(
        seats(&mixed),
        [
            "lead claude opus default",
            "worker-1 antigravity default default",
            "worker-2 grok grok-small low",
            "reviewer codex default default"
        ]
    );
    assert_eq!(mixed["agents"].as_array().unwrap().iter().map(|agent| agent["auto"] == true).collect::<Vec<_>>(), [true, true, false, true]);
    assert_eq!(mixed["access"], "read");
    // Each seat has an effort; worker-2's is one its model does not take, and a seat kept without one has its model's.
    let team = json!({
        "lead": {"provider": "antigravity", "model": "default"},
        "workers": [{"provider": "codex", "model": "gpt-stand-in", "effort": "high"}, {"provider": "claude", "model": "default", "effort": "ultra"}],
        "reviewer": {"provider": "claude", "model": "haiku", "effort": "max"},
        "review": true,
        "access": "auto",
    });
    let set = ask(&engine, "team.set", team.clone()).await;
    let efforts: Vec<&str> = set["agents"].as_array().unwrap().iter().map(|agent| agent["effort"].as_str().unwrap()).collect();
    assert_eq!(efforts, ["default", "high", "ultra", "max"]);
    assert_eq!(ask(&engine, "snapshot", json!({})).await["team"], set);

    // One request: the lead answers the person and starts a task for each part in the background, each on a worker
    // that is free. A writing task in a folder without git works there alone. The reviewer checks the finished
    // change once, sends it back once, and passes it; the answer comes last.
    let messages = request(&engine, &channel, "Ship the feature").await;
    let said = |from: &str, kind: &str| messages.iter().filter(|message| message["from"] == from && message["kind"] == kind).collect::<Vec<_>>();
    assert_eq!((messages[0]["from"].as_str(), messages[0]["main"].as_bool()), (Some("user"), Some(true)));
    let answered = tools(&state);
    let answered: Vec<(&str, bool, String)> = answered.iter().map(|(name, failed, text)| (name.as_str(), *failed, text.clone())).collect();
    assert_eq!(
        answered[..7],
        [
            ("start_task", false, "Started task 1 'Part one' on worker-1.".to_owned()),
            (
                "start_task",
                true,
                format!(
                    "{} is not a git repository, so one writing task works in it at a time, and task 1 'Part one' is writing there now.",
                    project.display()
                )
            ),
            ("start_task", false, "Started task 2 'Part two' on worker-2.".to_owned()),
            (
                "start_task",
                false,
                "Queued task 3 'Part three' (all workers busy; it will start automatically as soon as a worker is free).".to_owned()
            ),
            ("start_task", true, "worker-1 is busy with task 1 'Part one'.".to_owned()),
            ("start_task", true, "There is no worker-9 on this team. Its workers are worker-1, worker-2.".to_owned()),
            (
                "start_task",
                true,
                "That prompt is 40001 characters, and a task's prompt can be at most 40000: keep the context pack focused on the files and lines needed."
                    .to_owned()
            ),
        ]
    );
    let tasks = said("lead", "task");
    assert_eq!(
        tasks.iter().map(|task| (&task["body"], &task["thread"])).collect::<Vec<_>>(),
        [(&json!("Do part one."), &json!("1")), (&json!("Do part two."), &json!("2")), (&json!("Do part three."), &json!("3"))]
    );
    assert!(said("worker-1", "report").iter().any(|report| report["body"] == "Did part one, first try."));
    assert!(said("worker-1", "report").iter().any(|report| report["body"] == "Part one now has tests."));
    assert_eq!(said("worker-1", "report").len() + said("worker-2", "report").len(), 4);
    assert!(messages.iter().filter(|message| message["from"] != "user" && message["from"] != "lead").all(|message| message["main"] == false));
    assert!(said("worker-1", "report").iter().all(|report| report["to"] == json!(["lead"]) && matches!(report["thread"].as_str(), Some("1" | "3"))));
    // The reviewer's first verdict sent the task back: the lead told its worker what to fix, in the task's session.
    assert_eq!(verdicts(&messages, "1"), ["fail", "pass"]);
    assert_eq!(verdicts(&messages, "2"), Vec::<&str>::new());
    let fixes: Vec<&Value> = said("lead", "message").into_iter().filter(|message| message["thread"] == "1").collect();
    assert_eq!(fixes.iter().map(|message| &message["body"]).collect::<Vec<_>>(), ["Add the tests the reviewer asked for."]);
    let answered = tools(&state);
    let finished: Vec<&(String, bool, String)> = answered.iter().filter(|(name, ..)| name == "finish_task").collect();
    assert!(finished.iter().any(|(_, failed, text)| !failed && text.starts_with("Merged task 1 'Part one' and sent its diff to reviewer in the background.")), "{finished:?}");
    assert!(finished.iter().any(|(_, failed, text)| !failed && text == "task 2 'Part two' is done."), "{finished:?}");
    assert!(finished.iter().any(|(_, failed, text)| !failed && text == "task 3 'Part three' is done."), "{finished:?}");
    let answer = messages.last().unwrap();
    assert_eq!((answer["from"].as_str(), answer["to"][0].as_str(), answer["main"].as_bool()), (Some("lead"), Some("user"), Some(true)));
    assert_eq!(answer["body"], "@You Part one is done, with tests.");
    assert_eq!(std::fs::read_to_string(project.join("part_one.txt")).unwrap(), "with tests\n");
    // The person sees what the lead wrote to them, and nothing of the turns it woke for with nothing to say.
    let shown: Vec<&Value> = messages.iter().filter(|message| message["main"] == true).collect();
    assert_eq!(shown.iter().map(|message| message["body"].as_str().unwrap()).collect::<Vec<_>>(), ["Ship the feature", "Two parts, one each.", answer["body"].as_str().unwrap()]);
    assert!(shown[1]["seq"].as_i64() > tasks[1]["seq"].as_i64());
    // Each task shows under the lead's reply that started it, with its worker, what it was asked and how it ended.
    let opened = ask(&engine, "channels.open", json!({"id": channel})).await;
    let kept = |task: &Value| {
        (task["id"].clone(), task["handle"].clone(), task["title"].clone(), task["status"].clone(), task["writes"].clone(), task["rootSeq"].clone())
    };
    let opened_tasks: Vec<_> = opened["tasks"].as_array().unwrap().iter().map(kept).collect();
    assert_eq!(opened_tasks.len(), 3);
    assert_eq!(opened_tasks[0], (json!("1"), json!("worker-1"), json!("Part one"), json!("done"), json!(true), shown[1]["seq"].clone()));
    assert_eq!(opened_tasks[1], (json!("2"), json!("worker-2"), json!("Part two"), json!("done"), json!(false), shown[1]["seq"].clone()));
    assert!(
        opened_tasks[2] == (json!("3"), json!("worker-1"), json!("Part three"), json!("done"), json!(false), shown[1]["seq"].clone())
            || opened_tasks[2] == (json!("3"), json!("worker-2"), json!("Part three"), json!("done"), json!(false), shown[1]["seq"].clone()),
        "{opened_tasks:?}"
    );
    assert_eq!(
        opened["tasks"][0]["replies"],
        messages
            .iter()
            .filter(|message| {
                message["thread"] == "1"
                    && !matches!(message["kind"].as_str(), Some("task" | "moved"))
                    && !matches!(message["from"].as_str(), Some("lead" | "user"))
            })
            .count()
    );
    assert_eq!((&opened["tasks"][0]["request"], &opened["tasks"][0]["author"]["provider"]), (&json!("Do part one."), &json!("codex")));
    // Notes are user-owned via channels.setNotes (not writable by agents).
    ask(&engine, "channels.setNotes", json!({"id": channel, "notes": "Ships the feature in two parts."})).await;
    assert_eq!(ask(&engine, "snapshot", json!({})).await["channels"][0]["notes"], "Ships the feature in two parts.");
    assert_eq!(answer["author"], json!({"name": "Antigravity", "role": "lead", "provider": "antigravity", "model": "default"}));
    assert_eq!(said("worker-1", "report")[0]["author"]["provider"], "codex");
    assert_eq!(said("reviewer", "review")[0]["author"]["model"], "haiku");

    // Each CLI got its own headless command line. The lead and the reviewer only read; a worker goes on in its task's
    // session when its task is written to, and the reviewer starts afresh on each check. A Codex worker is told the
    // hook it asks the person through; Claude Code asks Umbratic on its own stream, whose questions reach the person.
    let calls = std::fs::read_to_string(state.join("calls")).unwrap();
    for expected in [
        "agy acp --sandbox resume agy-",
        "codex exec --json --skip-git-repo-check --color never -c approval_policy=\"on-request\" --sandbox workspace-write --model gpt-stand-in -c model_reasoning_effort=\"high\" -c hooks.PermissionRequest=[{matcher=\".*\",hooks=[{type=\"command\",command=\"'",
        " --ask\",timeout=86400}]}] -c hooks.state={\"/<session-flags>/config.toml:permission_request:0:0\"={trusted_hash=\"sha256:",
        "\"}} resume codex-",
        "claude -p --output-format stream-json --verbose --permission-prompts host --permission-prompt-tool stdio --permission-mode plan --input-format stream-json --model haiku --effort max\n",
    ] {
        assert!(calls.contains(expected), "no call with `{expected}` in:\n{calls}");
    }
    assert!(!calls.contains("--model haiku --effort max --resume"), "the reviewer went on in a session:\n{calls}");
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
    assert!(told.contains("you are lead,") && told.contains("your handle is worker-2.") && told.contains("you are reviewer,"), "{told}");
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
    for expected in ["worker-1 Working", "reviewer Working", "lead Writing"] {
        assert!(notes.iter().any(|note| note == expected), "no `{expected}` in {notes:?}");
    }

    // Everything an agent did is kept as its log: each tool it used and what its commands printed, turn after turn,
    // each between the message that set the turn off and the one it ended in. Its answer is the message, not a step.
    // A file in the channel's folder is told from the folder. A task's turns are kept with the task.
    let log = |run: &'static str, handle: &'static str| {
        let engine = &engine;
        let asked = json!({"channelId": channel, "runId": run, "handle": handle});
        async move { ask(engine, "steps", asked).await.as_array().cloned().unwrap() }
    };
    let did = |steps: &[Value]| steps.iter().map(|step| format!("{}: {}", step["kind"].as_str().unwrap(), step["body"].as_str().unwrap())).collect::<Vec<_>>();
    let worker = log("task-1", "worker-1").await;
    assert_eq!(did(&worker), ["tool: Running npm test", "output: 3 passing"].repeat(2));
    let reports: Vec<i64> = said("worker-1", "report")
        .into_iter()
        .filter(|report| report["thread"] == "1")
        .map(|report| report["seq"].as_i64().unwrap())
        .collect();
    let after: Vec<i64> = worker.iter().map(|step| step["after"].as_i64().unwrap()).collect();
    assert!(after[1] < reports[0] && after[3] < reports[1] && after[2] > reports[0], "{after:?} around {reports:?}");
    let reviewer = log("task-1", "reviewer").await;
    assert_eq!(did(&reviewer), ["tool: Reading app.ts", "tool: Running cargo test", "output: test result: ok. 3 passed"].repeat(2));
    assert_eq!((&reviewer[0]["detail"], &reviewer[1]["detail"], &worker[0]["detail"]), (&json!("src/app.ts"), &Value::Null, &Value::Null));
    // What one turn did stays together, whatever arrived while it went on: its steps share one place, before the
    // review the turn ended in.
    let places: Vec<i64> = reviewer.iter().map(|step| step["after"].as_i64().unwrap()).collect();
    let reviews: Vec<i64> = said("reviewer", "review").iter().map(|review| review["seq"].as_i64().unwrap()).collect();
    assert_eq!(reviews.len(), 2);
    assert!(
        places.chunks(3).zip(&reviews).all(|(turn, review)| turn.iter().all(|place| *place == turn[0]) && turn[0] < *review),
        "{places:?} before {reviews:?}"
    );
    assert!(log("task-1", "lead").await.is_empty());
    let lead_run = messages[0]["runId"].as_str().unwrap().to_owned();
    assert!(ask(&engine, "steps", json!({"channelId": channel, "runId": lead_run, "handle": "lead"})).await.as_array().unwrap().is_empty());
    let task3_handle = opened["tasks"][2]["handle"].as_str().unwrap().to_owned();
    let task3_steps = ask(&engine, "steps", json!({"channelId": channel, "runId": "task-3", "handle": task3_handle})).await.as_array().cloned().unwrap();
    assert_eq!(shown, worker.len() + reviewer.len() + log("task-2", "worker-2").await.len() + task3_steps.len());
    // A channel opens with the last tool each of its agents used, for the list of who is in the chat.
    let last: Vec<String> =
        opened["last"].as_array().unwrap().iter().map(|step| format!("{} {}", step["handle"].as_str().unwrap(), step["body"].as_str().unwrap())).collect();
    assert!(!last.iter().any(|step| step.starts_with("lead ")), "{last:?}");
    for expected in ["worker-1 Running npm test", "reviewer Running cargo test"] {
        assert_eq!(last.iter().filter(|step| step.starts_with(&expected[..expected.find(' ').unwrap() + 1])).collect::<Vec<_>>(), [expected], "{last:?}");
    }

    // Whoever the person names, it is the lead they write to: it reads the message as it is and decides.
    let messages = request(&engine, &channel, "@worker-2 Say hello.").await;
    let answer = messages.last().unwrap();
    assert_eq!((answer["from"].as_str(), answer["main"].as_bool(), answer["body"].as_str()), (Some("lead"), Some(true), Some("Hello.")));
    let asked: Vec<&Value> = messages.iter().filter(|message| message["runId"] == answer["runId"]).collect();
    assert_eq!(asked.len(), 2);
    assert_eq!((asked[0]["from"].as_str(), &asked[0]["to"]), (Some("user"), &json!(["lead"])));

    // A team has the workers the person chose, at most eight. The lead, whose session goes on, is told its team
    // changed at its next turn, once.
    let handles = |team: &Value| team["agents"].as_array().unwrap().iter().map(|agent| agent["handle"].clone()).collect::<Vec<_>>();
    let retold = |roster: &str| std::fs::read_to_string(state.join("prompts")).unwrap().matches(&format!("The team changed. {roster}")).count();
    let one = "Your one worker is worker-1. When you finish a task that changed files, reviewer checks";
    let two = "Your 2 workers are worker-1, worker-2. When you finish a task that changed files, reviewer checks";
    assert_eq!(retold(one), 0);
    let with = |workers: usize| {
        let mut team = team.clone();
        team["workers"] = json!(vec![team["workers"][0].clone(); workers]);
        team
    };
    assert_eq!(engine.call("team.set", &with(9)).await.unwrap_err(), "A team has between 1 and 8 workers.");
    assert_eq!(engine.call("team.set", &with(0)).await.unwrap_err(), "A team has between 1 and 8 workers.");
    assert_eq!(handles(&ask(&engine, "team.set", with(1)).await), ["lead", "worker-1", "reviewer"]);
    request(&engine, &channel, "Hello there").await;
    request(&engine, &channel, "Hello again").await;
    assert_eq!(retold(one), 1);
    assert_eq!(handles(&ask(&engine, "team.set", team.clone()).await), ["lead", "worker-1", "worker-2", "reviewer"]);

    // A worker whose CLI fails shows the person why in its task's thread; the lead hears only that the turn failed.
    let messages = request(&engine, &channel, "Ship part four").await;
    let failed: Vec<&Value> = messages.iter().filter(|message| message["thread"] == "4" && message["kind"] == "error").collect();
    assert_eq!(failed[0]["from"], "worker-1");
    assert!(failed[0]["body"].as_str().unwrap().starts_with("Codex could not run: error: model gpt-stand-in is overloaded"), "{failed:?}");
    assert_eq!(messages.last().unwrap()["body"], "@You worker-1 could not do part four.");
    assert_eq!(task(&engine, &channel, "4").await["status"], "failed");
    assert_eq!(retold(two), 1);
    let told = std::fs::read_to_string(state.join("prompts")).unwrap();
    assert!(told.contains("worker-1 could not go on with task 4 'Part four': its turn failed. You can see why in its thread."), "{told}");
    for name in ["codex", "gpt", "overloaded"] {
        assert!(!told.to_lowercase().contains(name), "`{name}` is in what the agents were told:\n{told}");
    }

    // Written to again, a worker whose first turn failed has no session of the task: it is given the whole of it.
    ask(&engine, "send", json!({"channelId": channel, "threadId": "4", "body": "Try it again."})).await;
    let messages = settle(&engine, &channel).await;
    let thread: Vec<&str> = messages.iter().filter(|message| message["thread"] == "4").map(|message| message["body"].as_str().unwrap()).collect();
    assert!(thread.contains(&"Did part four after all."), "{thread:?}");

    // A worker who is unsure asks the lead, and its task waits. When the lead knows the answer, it gives it to the
    // worker and finishes without asking the person.
    let mut seen = engine.events();
    let messages = request(&engine, &channel, "Ship part five").await;
    let thread: Vec<(&str, &str)> = messages
        .iter()
        .filter(|message| message["thread"] == "5")
        .map(|message| (message["from"].as_str().unwrap(), message["body"].as_str().unwrap()))
        .collect();
    assert_eq!(
        thread,
        [
            ("lead", "Do part five."),
            ("worker-1", "QUESTION: Should part five use JSON or CSV?"),
            ("lead", "Use JSON for part five."),
            ("worker-1", "Built part five with JSON."),
        ]
    );
    assert_eq!(messages.last().unwrap()["body"], "@You Part five is done with JSON.");
    let mut statuses = Vec::new();
    while let Ok(event) = seen.try_recv() {
        let event: Value = serde_json::from_str(&event).unwrap();
        if event["event"] == "task" && event["data"]["id"] == "5" && statuses.last() != Some(&event["data"]["status"]) {
            statuses.push(event["data"]["status"].clone());
        }
    }
    assert_eq!(statuses, ["working", "waiting", "working", "waiting", "done"]);
    let told = std::fs::read_to_string(state.join("prompts")).unwrap();
    assert!(told.contains("lead wrote to you about your task:\n\nUse JSON for part five."), "{told}");

    // When the lead is also unsure after a worker's question, it asks the person, and the channel waits on them.
    // The person answers in the task's thread: the worker reads it in its task's session, and the lead hears of it.
    let messages = request(&engine, &channel, "Ship part six").await;
    assert!(messages.last().unwrap()["body"].as_str().unwrap().contains("QUESTION: Should part six target prod or staging?"));
    assert_eq!(task(&engine, &channel, "6").await["status"], "waiting");
    let waiting = |snapshot: &Value| (snapshot["channels"][0]["waiting"].clone(), snapshot["channels"][0]["repliedAt"].clone());
    assert_eq!(waiting(&ask(&engine, "snapshot", json!({})).await), (json!("question"), messages.last().unwrap()["at"].clone()));
    assert_eq!(
        engine.call("send", &json!({"channelId": channel, "body": "Hm", "threadId": "9"})).await.unwrap_err(),
        "There is no task 9 in this channel."
    );
    assert_eq!(
        engine.call("send", &json!({"channelId": channel, "body": "Hm", "threadId": "2"})).await.unwrap_err(),
        "task 2 'Part two' is over: start a new task for more."
    );
    let reply = ask(&engine, "send", json!({"channelId": channel, "body": "Staging, please.", "threadId": "6"})).await;
    assert_eq!((&reply["thread"], &reply["to"], &reply["main"]), (&json!("6"), &json!(["worker-1"]), &json!(false)));
    assert_eq!(waiting(&ask(&engine, "snapshot", json!({})).await).0, Value::Null);
    let messages = settle(&engine, &channel).await;
    assert_eq!(messages.last().unwrap()["body"], "@You Part six is on staging.");
    assert_eq!(task(&engine, &channel, "6").await["status"], "done");
    let told = std::fs::read_to_string(state.join("prompts")).unwrap();
    assert!(told.contains("You wrote to you about your task:\n\nStaging, please."), "{told}");
    assert!(told.contains("You (in the thread of task 6 'Part six'): Staging, please."), "{told}");
    let calls = std::fs::read_to_string(state.join("calls")).unwrap();
    assert!(calls.lines().rfind(|line| line.starts_with("codex ")).unwrap().contains(" resume codex-"), "{calls}");

    // A failed turn of the lead waits on the person too.
    let messages = request(&engine, &channel, "Ship part seven").await;
    assert_eq!(messages.last().unwrap()["kind"], "error");
    assert_eq!(waiting(&ask(&engine, "snapshot", json!({})).await), (json!("stopped"), messages.last().unwrap()["at"].clone()));

    // The fourth CLI takes its prompt inside an option and writes its answer in pieces; what it wrote after its last
    // tool is the answer, and its next turn continues its session. A lead on another CLI starts a fresh session,
    // told the channel's Notes and the conversation so far.
    let on_grok = json!({
        "lead": {"provider": "grok", "model": "grok-stand-in", "effort": "high"},
        "workers": [{"provider": "grok", "model": "default"}],
        "reviewer": null,
        "review": false,
        "access": "read",
    });
    assert_eq!(handles(&ask(&engine, "team.set", on_grok).await), ["lead", "worker-1"]);
    let messages = request(&engine, &channel, "Hello, team").await;
    let answer = messages.last().unwrap();
    assert_eq!(
        (answer["body"].as_str(), answer["author"]["name"].as_str(), answer["author"]["provider"].as_str()),
        (Some("Hello."), Some("Grok"), Some("grok"))
    );
    let told = std::fs::read_to_string(state.join("prompts")).unwrap();
    let brief = &told[told.rfind("You are lead,").unwrap()..];
    assert!(brief.contains("Notes:\nShips the feature in two parts.") && brief.contains("The conversation so far:"), "{brief}");
    assert!(brief.contains("Part six is on staging.") && brief.contains("You (in #general): Hello, team"), "{brief}");
    request(&engine, &channel, "Hello once more").await;
    let calls = std::fs::read_to_string(state.join("calls")).unwrap();
    for expected in ["grok agent --no-leader --model grok-stand-in stdio\n", "grok agent --no-leader --model grok-stand-in stdio resume grok-"] {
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
    assert_eq!(providers.as_array().unwrap().iter().map(|provider| provider["canSignOut"] == true).collect::<Vec<_>>(), [true, true, false, true, false]);
    assert_eq!(providers[3]["planLink"], "https://grok.com/?_s=billing");
    ask(&engine, "team.set", team.clone()).await;

    // Stopping a team ends its lead's CLI and its workers', stops its open tasks and says so in the chat.
    ask(&engine, "send", json!({"channelId": channel, "body": "Take your time"})).await;
    let (slow, long) = (state.join("slow.pid"), state.join("long.pid"));
    for _ in 0..100 {
        if slow.exists() && long.exists() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    let process: i32 = std::fs::read_to_string(&slow).expect("the slow turn started").trim().parse().unwrap();
    let worker: i32 = std::fs::read_to_string(&long).expect("the slow task started").trim().parse().unwrap();
    assert!(alive(process) && alive(worker));
    ask(&engine, "stop", json!({"channelId": channel})).await;
    let messages = chat(&engine, &channel).await;
    assert_eq!(
        (messages.last().unwrap()["kind"].as_str(), messages.last().unwrap()["body"].as_str()),
        (Some("error"), Some("Stopped before the team finished."))
    );
    assert_eq!(task(&engine, &channel, "7").await["status"], "stopped");
    // The person stopped it themselves, so it waits on nobody.
    let snapshot = ask(&engine, "snapshot", json!({})).await;
    assert_eq!((&snapshot["channels"][0]["working"], &snapshot["channels"][0]["waiting"]), (&json!(false), &Value::Null));
    gone(process).await;
    gone(worker).await;

    // Writing while workers are running wakes the lead immediately without waiting for the workers to finish,
    // and the workers still complete and report back afterwards.
    let gated_started = state.join("gated.started");
    let gated_go = state.join("gated.go");
    ask(&engine, "send", json!({"channelId": channel, "body": "Run gated task"})).await;
    for _ in 0..100 {
        if gated_started.exists() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert!(gated_started.exists(), "gated worker did not start");
    for _ in 0..100 {
        if chat(&engine, &channel).await.iter().any(|m| m["body"].as_str() == Some("Starting worker-1.")) {
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    let mut steered = false;
    ask(&engine, "send", json!({"channelId": channel, "body": "Steer check"})).await;
    for _ in 0..100 {
        let msgs = chat(&engine, &channel).await;
        if msgs.iter().any(|m| m["body"].as_str() == Some("@You Heard you while worker-1 is still running.")) {
            steered = true;
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert!(steered, "lead did not answer steering message while worker was still running");
    assert_eq!(ask(&engine, "snapshot", json!({})).await["channels"][0]["working"], json!(true));
    std::fs::write(&gated_go, "go").unwrap();
    let messages = settle(&engine, &channel).await;
    assert_eq!(messages.last().unwrap()["body"].as_str(), Some("@You All finished after steering."));

    // The person stops one task: its worker's CLI ends, and the lead hears it.
    std::fs::remove_file(&long).unwrap();
    ask(&engine, "send", json!({"channelId": channel, "body": "Start the long task"})).await;
    for _ in 0..100 {
        if long.exists() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    let worker: i32 = std::fs::read_to_string(&long).expect("the long task started").trim().parse().unwrap();
    assert_eq!(engine.call("stop", &json!({"channelId": channel, "taskId": "99"})).await.unwrap_err(), "There is no task 99 in this channel.");
    ask(&engine, "stop", json!({"channelId": channel, "taskId": "9"})).await;
    gone(worker).await;
    let messages = settle(&engine, &channel).await;
    assert_eq!(task(&engine, &channel, "9").await["status"], "stopped");
    assert_ne!(messages.last().unwrap()["body"], "Stopped before the team finished.");
    let told = std::fs::read_to_string(state.join("prompts")).unwrap();
    assert!(told.contains("You stopped task 9 'Long'."), "{told}");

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

    // Asked for work on a schedule, the lead schedules it with its tools, and each run of it reaches the lead as the
    // person's message would, from the automation.
    let told = tools(&state).len();
    request(&engine, &channel, "Every Friday at 9, draft the weekly update").await;
    let said = tools(&state)[told..].to_vec();
    assert_eq!(said.iter().map(|(name, refused, _)| (name.as_str(), *refused)).collect::<Vec<_>>(), [("schedule", false), ("schedule", true), ("list_schedules", false)]);
    assert!(said[0].2.contains("'Weekly update': Fridays at 9:00 AM, next Fri, "), "{}", said[0].2);
    assert!(said[2].2.starts_with("- ") && said[2].2.contains("'Weekly update'"), "{}", said[2].2);
    let listed = ask(&engine, "automations.list", json!({})).await;
    assert_eq!(listed.as_array().unwrap().len(), 1);
    let automation = listed[0].clone();
    assert_eq!((&automation["channelId"], &automation["schedule"]), (&json!(channel), &json!({"kind": "weekly", "days": ["fri"], "time": "09:00"})));
    ask(&engine, "automations.run", json!({"id": automation["id"]})).await;
    let messages = settle(&engine, &channel).await;
    let ran = messages.iter().position(|message| message["kind"] == "automation").expect("the automation's run is in the chat");
    assert_eq!((&messages[ran]["from"], &messages[ran]["main"]), (&json!("automation"), &json!(true)));
    let body: Value = serde_json::from_str(messages[ran]["body"].as_str().unwrap()).unwrap();
    assert_eq!(body["title"], "Weekly update");
    assert_eq!(messages[ran + 1]["body"], "@You Here is the weekly update.");
    assert!(ask(&engine, "automations.list", json!({})).await[0]["lastRun"].is_i64());
    ask(&engine, "automations.remove", json!({"id": automation["id"]})).await;
    assert_eq!(ask(&engine, "automations.list", json!({})).await, json!([]));

    // A seat pinned to OpenCode runs on it, on the model the person set up there with its variant; a task that
    // writes nothing approves nothing it would ask about. OpenCode reports no limits, and Auto never seats it.
    let pinned = json!({
        "lead": {"provider": "antigravity", "model": "default"},
        "workers": [{"provider": "opencode", "model": "ollama/qwen3-coder", "effort": "high"}],
        "reviewer": null,
        "review": false,
        "access": "auto",
    });
    assert_eq!(seats(&ask(&engine, "team.set", pinned).await), ["lead antigravity default default", "worker-1 opencode ollama/qwen3-coder high"]);
    let messages = request(&engine, &channel, "Ship part eight").await;
    let report = messages.iter().rev().find(|message| message["from"] == "worker-1" && message["kind"] == "report").unwrap();
    assert_eq!((&report["body"], &report["author"]["name"], &report["author"]["provider"]), (&json!("Did part eight."), &json!("OpenCode"), &json!("opencode")));
    assert_eq!(messages.last().unwrap()["body"], "@You Part eight is done.");
    let calls = std::fs::read_to_string(state.join("calls")).unwrap();
    let call = calls.lines().rfind(|line| line.starts_with("opencode ")).unwrap();
    assert_eq!(call, "opencode acp autoupdate=1");
    let task = task(&engine, &channel, "10").await;
    assert_eq!((&task["title"], &task["status"]), (&json!("Part eight"), &json!("done")));
    let providers = ask(&engine, "snapshot", json!({})).await["providers"].clone();
    assert_eq!((&providers[4]["tellsLimits"], &providers[4]["limits"]), (&json!(false), &json!([])));
    ask(&engine, "team.set", team.clone()).await;

    // A request split across tasks: what the lead tells the person as it hands them out is kept, once, though its
    // turn ends on NOTHING; a wake with nothing to tell says nothing; once the last task is back the lead is told
    // the request again, and its status and its answer are each said once.
    ask(&engine, "send", json!({"channelId": channel, "body": "Map the code in parts"})).await;
    for _ in 0..200 {
        let told = std::fs::read_to_string(state.join("prompts")).unwrap();
        if told.contains("Still running:\n- task 12 'Map part B': worker-2") {
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    std::fs::write(state.join("map.go"), "go").unwrap();
    let messages = settle(&engine, &channel).await;
    let asked = messages.iter().rposition(|message| message["body"] == "Map the code in parts").unwrap();
    let lead_said: Vec<&str> =
        messages[asked..].iter().filter(|message| message["from"] == "lead" && message["main"] == true).map(|message| message["body"].as_str().unwrap()).collect();
    assert_eq!(lead_said, ["Splitting this in two: part A and part B.", "Both parts are back.", "@You Part A holds the parser; part B holds the tests."]);
    assert!(messages.iter().all(|message| !message["body"].as_str().unwrap_or_default().contains("NOTHING")));
    let told = std::fs::read_to_string(state.join("prompts")).unwrap();
    assert!(told.contains("Still running:\n- task 12 'Map part B': worker-2"), "{told}");
    assert!(told.contains("No task is still running. You asked:\n> Map the code in parts\n\n"), "{told}");
    let status = messages[asked..].iter().find(|message| message["from"] == "lead" && message["main"] == true).unwrap();
    for id in ["11", "12"] {
        let mapped = self::task(&engine, &channel, id).await;
        assert_eq!((&mapped["status"], &mapped["rootSeq"]), (&json!("done"), &status["seq"]), "{mapped}");
    }

    // A live Claude lead turn that emits `result` "NOTHING" and reads a later wake via stdin in the same turn
    // hides the `NOTHING` and shows only the real reply once; two `NOTHING` results in one turn post nothing at all.
    let claude_lead = json!({
        "lead": {"provider": "claude", "model": "default"},
        "workers": [{"provider": "codex", "model": "gpt-stand-in", "effort": "high"}],
        "reviewer": null,
        "review": false,
        "access": "auto",
    });
    assert_eq!(seats(&ask(&engine, "team.set", claude_lead).await), ["lead claude default default", "worker-1 codex gpt-stand-in high"]);
    let claude_calls = |state: &Path| {
        std::fs::read_to_string(state.join("calls")).unwrap().lines().filter(|line| line.starts_with("claude ")).count()
    };
    let live_ready = state.join("live.ready");

    let before = claude_calls(&state);
    let _ = std::fs::remove_file(&live_ready);
    ask(&engine, "send", json!({"channelId": channel, "body": "Quiet then real"})).await;
    for _ in 0..200 {
        if live_ready.exists() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert!(live_ready.exists(), "live Claude lead did not emit its first result");
    ask(&engine, "send", json!({"channelId": channel, "body": "Finish quiet then real"})).await;
    let messages = settle(&engine, &channel).await;
    let asked = messages.iter().rposition(|message| message["body"] == "Quiet then real").unwrap();
    let lead_said: Vec<&str> =
        messages[asked..].iter().filter(|message| message["from"] == "lead" && message["main"] == true).map(|message| message["body"].as_str().unwrap()).collect();
    assert_eq!(lead_said, ["@You All done."]);
    assert!(messages.iter().all(|message| !message["body"].as_str().unwrap_or_default().contains("NOTHING")));
    assert_eq!(claude_calls(&state), before + 1, "expected both results in one live Claude turn");

    let before = claude_calls(&state);
    let _ = std::fs::remove_file(&live_ready);
    ask(&engine, "send", json!({"channelId": channel, "body": "Quiet twice"})).await;
    for _ in 0..200 {
        if live_ready.exists() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert!(live_ready.exists(), "live Claude lead did not emit its first result");
    ask(&engine, "send", json!({"channelId": channel, "body": "Finish quiet twice"})).await;
    let messages = settle(&engine, &channel).await;
    let asked = messages.iter().rposition(|message| message["body"] == "Quiet twice").unwrap();
    let lead_said: Vec<&str> =
        messages[asked..].iter().filter(|message| message["from"] == "lead" && message["main"] == true).map(|message| message["body"].as_str().unwrap()).collect();
    assert!(lead_said.is_empty(), "{lead_said:?}");
    assert!(messages.iter().all(|message| !message["body"].as_str().unwrap_or_default().contains("NOTHING")));
    assert_eq!(claude_calls(&state), before + 1, "expected both results in one live Claude turn");

    // These are the CLIs' own folders in the person's home, written here by the stand-ins and by this test, and
    // OpenCode's, which Umbratic makes before a sandboxed turn on a Mac: OpenCode would make them, and may not in its
    // sandbox.
    std::fs::remove_dir_all(home.join(".claude")).unwrap();
    std::fs::remove_dir_all(home.join(".gemini")).unwrap();
    if cfg!(target_os = "macos") {
        for opencode in [".config", ".local", ".cache"] {
            std::fs::remove_dir_all(home.join(opencode)).unwrap();
        }
    }

    // Everything Umbratic keeps is in its data folder; the sandboxed turns' temporary folders are gone with them.
    let kept: Vec<String> = std::fs::read_dir(&data).unwrap().map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned()).collect();
    assert!(kept.iter().all(|name| name.starts_with("umbratic.sqlite") || name == "tmp" || name == "umbratic-mcp.json" || name == "engine.version" || name == "automations"), "{kept:?}");
    assert!(!data.join("automations").exists() || std::fs::read_dir(data.join("automations")).unwrap().next().is_none());
    assert!(!data.join("tmp").exists() || std::fs::read_dir(data.join("tmp")).unwrap().next().is_none());
    let mut leftover = Vec::new();
    let mut stack = vec![home.clone()];
    while let Some(dir) = stack.pop() {
        for entry in std::fs::read_dir(&dir).unwrap() {
            let p = entry.unwrap().path();
            leftover.push(p.strip_prefix(&home).unwrap().display().to_string());
            if p.is_dir() {
                stack.push(p);
            }
        }
    }
    assert!(leftover.is_empty(), "something was written to the home folder: {leftover:?}");
    assert!(only_holds(&project, &["part_one.txt"]), "the project holds only what the team wrote");
}

fn alive(process: i32) -> bool {
    // A stopped process that nobody has waited for yet still answers a signal; its state says it is gone.
    std::fs::read_to_string(format!("/proc/{process}/stat")).map(|stat| !stat.contains(") Z ")).unwrap_or_else(|_| unsafe { libc::kill(process, 0) == 0 })
}

/// Waits for a process to end.
async fn gone(process: i32) {
    for _ in 0..40 {
        if !alive(process) {
            return;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    panic!("the stopped CLI {process} is still running");
}

fn only_holds(folder: &Path, names: &[&str]) -> bool {
    std::fs::read_dir(folder).unwrap().all(|entry| names.contains(&entry.unwrap().file_name().to_string_lossy().as_ref()))
}
