//! Usage limits reached mid-work, with stand-ins for Claude Code and Codex that answer a turn with their CLI's limit
//! error while a file in the stand-ins' folder says so: an Auto worker moves to the other CLI in the same worktree; a
//! pinned one pauses and goes on at the reset; a lead on Auto is seated again and takes its turn afresh; with no CLI
//! left the channel pauses and goes on; and what was paused goes on after a restart.
#![cfg(unix)]

use std::os::unix::fs::PermissionsExt;
use std::path::Path;
use std::process::Command;
use std::sync::Arc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use serde_json::{json, Value};
use umbratic_engine::engine::Engine;

/// What a stand-in answers. `limited` is the CLI's own limit error, which it gives while its file says so.
const BRAIN: &str = r#"
tool() {
  said=$(printf '%s\n%s\n%s\n' \
    '{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2024-11-05","capabilities":{},"clientInfo":{"name":"stand-in","version":"1"}}}' \
    '{"jsonrpc":"2.0","method":"notifications/initialized"}' \
    "{\"jsonrpc\":\"2.0\",\"id\":2,\"method\":\"tools/call\",\"params\":{\"name\":\"$1\",\"arguments\":$2}}" \
    | "$UMBRATIC_BRIDGE_BIN" --mcp-bridge | tail -n 1)
  printf '%s %s\n' "$1" "$said" >> "$UMBRATIC_STAND_IN/tools"
}
printf '%s\n---\n' "$prompt" >> "$UMBRATIC_STAND_IN/prompts-$cli"
reply='Hello.'
case "$prompt" in
  *'Task:'*'Edit the readme.'*)
    printf '%s %s\n' "$cli" "$(pwd)" >> "$UMBRATIC_STAND_IN/cwds"
    printf '%s\n' "edited on $cli" >> README.md ;;
esac
if [ -f "$UMBRATIC_STAND_IN/$cli-limited" ]; then limited; exit 0; fi
case "$prompt" in
  *'): Do the limited part'*) tool start_task '{"title":"Limited part","prompt":"Edit the readme.","writes":true}'; reply='Starting.' ;;
  *'): Pinned part'*) tool start_task '{"title":"Pinned part","prompt":"Read the notes.","writes":false}'; reply='Starting.' ;;
  *'): Lead limit check'*) reply='Answered after the move.' ;;
  *'): Everyone is limited'*) reply='Answered after the pause.' ;;
  *'reply with only NOTHING.'*)
    reply=NOTHING
    id=$(printf '%s\n' "$prompt" | sed -n "s/^worker-[0-9]* finished task \([0-9][0-9]*\) '.*/\1/p" | head -n 1)
    if [ -n "$id" ]; then tool finish_task "{\"task\":\"$id\"}"; reply='@You Done.'; fi ;;
  *'Task:'*'Edit the readme.'*) reply='Finished the readme.' ;;
  *'Task:'*'Read the notes.'*) reply='Read them.' ;;
esac
"#;

const CLAUDE: &str = r#"#!/bin/sh
cli=claude
case "$1" in
  --version) echo "9.9.9 (stand-in)"; exit 0 ;;
  auth) echo '{"loggedIn": true, "authMethod": "claude.ai", "apiProvider": "firstParty", "email": "ada@example.com", "subscriptionType": "max"}'; exit 0 ;;
  plugin) echo '{"installed":[],"available":[]}'; exit 0 ;;
  mcp) echo '[]'; exit 0 ;;
esac
case "$*" in *--no-session-persistence*)
  echo '{"type":"system","subtype":"init","session_id":"asked"}'
  while read -r line; do
    case "$line" in
      *get_usage*) echo "{\"type\":\"control_response\",\"response\":{\"subtype\":\"success\",\"request_id\":\"limits\",\"response\":{\"subscription_type\":\"max\",\"rate_limits_available\":true,\"rate_limits\":{\"five_hour\":{\"utilization\":$(cat "$UMBRATIC_STAND_IN/claude-used"),\"resets_at\":\"2030-03-17T17:46:40+00:00\"}}}}}" ;;
      *initialize*) echo '{"type":"control_response","response":{"subtype":"success","request_id":"models","response":{"models":[{"value":"default","resolvedModel":"claude-opus-5-5","displayName":"Default (recommended)","description":"Use the default model (currently Opus 5.5)","supportedEffortLevels":["low","high"]},{"value":"opus","resolvedModel":"claude-opus-5-5","displayName":"Opus","description":"Opus 5.5 · Best for everyday, complex tasks","supportedEffortLevels":["low","high"]},{"value":"haiku","resolvedModel":"claude-haiku-5-5","displayName":"Haiku","description":"Haiku 5.5 · Fastest","supportedEffortLevels":["low","high"]}]}}}' ;;
    esac
  done
  exit 0 ;;
esac
streamed=; case "$*" in *--input-format*) streamed=1 ;; esac
session=claude-$$
while [ $# -gt 0 ]; do [ "$1" = --resume ] && session=$2; shift; done
if [ -n "$streamed" ]; then
  IFS= read -r line
  prompt=$(printf '%s\n' "$line" | awk '{ bs = "\\"; s = substr($0, index($0, "\"text\":\"") + 8); gsub(/\\\\/, "\001", s); gsub(/\\"/, "\002", s); sub(/".*/, "", s); gsub(/\\n/, "\n", s); gsub(/\\t/, "\t", s); gsub(/\002/, "\"", s); n = split(s, part, "\001"); s = part[1]; for (i = 2; i <= n; i++) s = s bs part[i]; printf "%s", s }')
else
  prompt=$(cat)
fi
limited() {
  printf '{"type":"system","subtype":"init","session_id":"%s"}\n' "$session"
  printf '{"type":"result","subtype":"success","is_error":true,"result":"Claude AI usage limit reached|%s","session_id":"%s"}\n' "$(cat "$UMBRATIC_STAND_IN/claude-limited")" "$session"
}
. "$UMBRATIC_STAND_IN/brain"
printf '{"type":"system","subtype":"init","session_id":"%s"}\n' "$session"
printf '{"type":"assistant","message":{"content":[{"type":"text","text":"%s"}]}}\n' "$reply"
printf '{"type":"result","subtype":"success","is_error":false,"result":"%s","session_id":"%s"}\n' "$reply" "$session"
"#;

const CODEX: &str = r#"#!/bin/sh
cli=codex
case "$1" in
  --version) echo "codex-cli 9.9.9"; exit 0 ;;
  login) echo "Logged in using ChatGPT" >&2; exit 0 ;;
  plugin|mcp) echo '[]'; exit 0 ;;
  debug) echo '{"models":[{"slug":"gpt-stand-in","display_name":"GPT Stand-in","visibility":"list","supported_reasoning_levels":[{"effort":"low"},{"effort":"high"}]}]}'; exit 0 ;;
  app-server)
    while read -r line; do
      case "$line" in
        *'"initialize"'*) echo '{"id":0,"result":{"userAgent":"stand-in"}}' ;;
        *account/rateLimits/read*) echo "{\"id\":1,\"result\":{\"rateLimits\":{\"primary\":{\"usedPercent\":$(cat "$UMBRATIC_STAND_IN/codex-used"),\"windowDurationMins\":300,\"resetsAt\":1900000000}}}}" ;;
        *account/read*) echo '{"id":2,"result":{"account":{"type":"chatgpt","email":"ada@example.com","planType":"plus"},"requiresOpenaiAuth":true}}' ;;
        *) echo '{"id":3,"error":{"code":-32601,"message":"Method not found"}}' ;;
      esac
    done
    exit 0 ;;
esac
session=codex-$$
while [ $# -gt 0 ]; do [ "$1" = resume ] && session=$2; shift; done
prompt=$(cat)
limited() {
  printf '{"type":"thread.started","thread_id":"%s"}\n' "$session"
  printf '{"type":"turn.failed","error":{"message":"You have hit your usage limit. Try again in %s seconds."}}\n' "$(cat "$UMBRATIC_STAND_IN/codex-limited")"
}
. "$UMBRATIC_STAND_IN/brain"
printf '{"type":"thread.started","thread_id":"%s"}\n' "$session"
printf '{"type":"item.completed","item":{"id":"item_1","type":"agent_message","text":"%s"}}\n' "$reply"
printf '{"type":"turn.completed","usage":{"input_tokens":1,"output_tokens":1}}\n'
"#;

fn git(dir: &Path, args: &[&str]) -> String {
    let out = Command::new("git").args(args).current_dir(dir).output().expect("git should run");
    assert!(out.status.success(), "git {args:?} failed: {}", String::from_utf8_lossy(&out.stderr));
    String::from_utf8_lossy(&out.stdout).trim().to_owned()
}

async fn ask(engine: &Arc<Engine>, method: &str, params: Value) -> Value {
    engine.call(method, &params).await.unwrap_or_else(|error| panic!("{method}: {error}"))
}

fn seconds() -> i64 {
    SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_secs() as i64
}

fn read(state: &Path, name: &str) -> String {
    std::fs::read_to_string(state.join(name)).unwrap_or_default()
}

/// A channel as the snapshot has it.
async fn channel(engine: &Arc<Engine>, id: &str) -> Value {
    let snapshot = ask(engine, "snapshot", json!({})).await;
    snapshot["channels"].as_array().unwrap().iter().find(|channel| channel["id"] == id).cloned().unwrap()
}

/// Waits until `check` holds of the channel as it is opened, for up to 20 seconds. Returns what was opened.
async fn until(engine: &Arc<Engine>, id: &str, what: &str, check: impl Fn(&Value) -> bool) -> Value {
    for _ in 0..400 {
        let opened = ask(engine, "channels.open", json!({"id": id})).await;
        let mut opened = opened.clone();
        opened["channel"] = channel(engine, id).await;
        if check(&opened) {
            return opened;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    panic!("never: {what}");
}

fn task<'a>(opened: &'a Value, title: &str) -> Option<&'a Value> {
    opened["tasks"].as_array()?.iter().find(|task| task["title"] == title)
}

fn status(opened: &Value, title: &str) -> String {
    task(opened, title).map(|task| task["status"].as_str().unwrap().to_owned()).unwrap_or_default()
}

/// The newest message the lead wrote to the person.
fn answer(opened: &Value) -> Value {
    opened["messages"].as_array().unwrap().iter().rev().find(|message| message["from"] == "lead" && message["main"] == true).cloned().unwrap_or(Value::Null)
}

#[test]
fn work_moves_or_pauses_at_a_usage_limit_and_goes_on() {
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
    let (bin, state, home, repo, plain) = (place("bin"), place("state"), place("home"), place("repo"), place("plain"));
    for (name, program) in [("claude", CLAUDE), ("codex", CODEX)] {
        std::fs::write(bin.join(name), program).unwrap();
        std::fs::set_permissions(bin.join(name), std::fs::Permissions::from_mode(0o755)).unwrap();
    }
    std::fs::write(state.join("brain"), BRAIN).unwrap();
    std::fs::write(state.join("claude-used"), "80").unwrap();
    std::fs::write(state.join("codex-used"), "10").unwrap();
    // The one test of this file, so nothing else reads the environment while it changes.
    std::env::set_var("PATH", format!("{}:/usr/bin:/bin", bin.display()));
    std::env::set_var("HOME", &home);
    std::env::set_var("UMBRATIC_STAND_IN", &state);
    std::env::set_var("UMBRATIC_BRIDGE_BIN", env!("CARGO_BIN_EXE_umbratic-engine"));
    git(&repo, &["init", "-b", "main"]);
    git(&repo, &["config", "user.name", "Test User"]);
    git(&repo, &["config", "user.email", "test@example.com"]);
    std::fs::write(repo.join("README.md"), "readme\n").unwrap();
    git(&repo, &["add", "README.md"]);
    git(&repo, &["commit", "--no-verify", "-m", "initial commit"]);

    let data = scratch.path().join("data");
    let engine = Engine::start(&data, false).unwrap();
    engine.ready().await;
    // Claude Code has used 80% of its limit and Codex 10%.
    ask(&engine, "providers.limits", json!({"provider": "claude"})).await;
    ask(&engine, "providers.limits", json!({"provider": "codex"})).await;
    for _ in 0..200 {
        let providers = ask(&engine, "snapshot", json!({})).await["providers"].clone();
        if providers[0]["limits"] != json!([]) && providers[1]["limits"] != json!([]) {
            break;
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    let general = ask(&engine, "channels.create", json!({"name": "general", "folder": repo})).await["id"].as_str().unwrap().to_owned();
    let auto = json!({"lead": null, "workers": [null], "reviewer": null, "review": false, "access": "auto"});
    let team = ask(&engine, "team.set", auto.clone()).await;
    let seats: Vec<String> = team["agents"].as_array().unwrap().iter().map(|agent| format!("{} {} {}", agent["handle"], agent["provider"], agent["model"])).collect();
    // The lead on the first CLI of its order, on the model Claude Code says is its default; the worker on the CLI with
    // the most room, which leaves the model to Codex.
    assert_eq!(seats, [r#""lead" "claude" "opus""#, r#""worker-1" "codex" "default""#]);

    // 1. An Auto worker whose CLI stops at its limit mid-task moves to the other CLI, in the same worktree, told where
    // the task stands; its thread says so in one line, and the lead hears of it.
    std::fs::write(state.join("codex-limited"), "2").unwrap();
    ask(&engine, "send", json!({"channelId": general, "body": "Do the limited part"})).await;
    let opened = until(&engine, &general, "the moved task is done", |opened| status(opened, "Limited part") == "done").await;
    std::fs::remove_file(state.join("codex-limited")).unwrap();
    let thread: Vec<&Value> = opened["messages"].as_array().unwrap().iter().filter(|message| message["thread"] == "1").collect();
    let moved: Vec<&&Value> = thread.iter().filter(|message| message["kind"] == "moved").collect();
    assert_eq!(moved.len(), 1, "{thread:#?}");
    let line: Value = serde_json::from_str(moved[0]["body"].as_str().unwrap()).unwrap();
    assert_eq!((&line["from"], &line["to"]), (&json!("codex"), &json!("claude")));
    let until_ms = line["until"].as_i64().unwrap();
    assert!((seconds() - 10) * 1000 < until_ms && until_ms < (seconds() + 10) * 1000, "{line}");
    assert_eq!(task(&opened, "Limited part").unwrap()["author"]["provider"], "claude");
    let cwds: Vec<String> = read(&state, "cwds").lines().map(str::to_owned).collect();
    assert_eq!(cwds.len(), 2, "{cwds:?}");
    assert!(cwds[0].starts_with("codex ") && cwds[1].starts_with("claude ") && cwds[0][6..] == cwds[1][7..], "{cwds:?}");
    let told = read(&state, "prompts-claude");
    let carried = told.split("\n---\n").find(|prompt| prompt.contains("Carry on from here")).unwrap_or_else(|| panic!("{told}"));
    assert!(carried.contains("You are worker-1,") && carried.contains("Task:\nEdit the readme."), "{carried}");
    assert!(carried.contains("Another agent started this task and stopped at a usage limit. Carry on from here."), "{carried}");
    assert!(carried.contains("README.md | 1 +"), "the worker is not shown what is done already: {carried}");
    assert!(told.contains("worker-1 reached a usage limit on task 1 'Limited part' and carries on with it in a fresh session."), "{told}");
    assert_eq!(std::fs::read_to_string(repo.join("README.md")).unwrap(), "readme\nedited on codex\nedited on claude\n");
    // Codex is at its limit until it resets, and has room again after.
    let limited = ask(&engine, "snapshot", json!({})).await["providers"][1]["limitedUntil"].clone();
    assert!(limited.is_null() || limited.as_i64().unwrap() <= (seconds() + 3) * 1000, "{limited}");
    tokio::time::sleep(Duration::from_millis(2500)).await;
    assert_eq!(ask(&engine, "snapshot", json!({})).await["providers"][1]["limitedUntil"], Value::Null);

    // 2. A worker pinned to a CLI at its limit pauses, says until when, and goes on in a fresh session at the reset.
    let pinned = json!({"lead": null, "workers": [{"provider": "codex", "model": "gpt-stand-in", "effort": "default"}], "reviewer": null, "review": false, "access": "auto"});
    ask(&engine, "team.set", pinned.clone()).await;
    std::fs::write(state.join("codex-limited"), "3").unwrap();
    let sent = seconds();
    ask(&engine, "send", json!({"channelId": general, "body": "Pinned part"})).await;
    let opened = until(&engine, &general, "the pinned task pauses", |opened| status(opened, "Pinned part") == "paused").await;
    let resumes = task(&opened, "Pinned part").unwrap()["resumesAt"].as_i64().unwrap();
    assert!((sent + 2) * 1000 <= resumes && resumes <= (seconds() + 4) * 1000, "{resumes}");
    assert_eq!(opened["channel"]["working"], false);
    std::fs::remove_file(state.join("codex-limited")).unwrap();
    let opened = until(&engine, &general, "the pinned task goes on and is done", |opened| status(opened, "Pinned part") == "done").await;
    assert!(seconds() * 1000 >= resumes - 1000);
    assert_eq!(task(&opened, "Pinned part").unwrap()["resumesAt"], Value::Null);
    let codex = read(&state, "prompts-codex");
    let resumed = codex.split("\n---\n").filter(|prompt| prompt.contains("Read the notes.")).collect::<Vec<_>>();
    assert_eq!(resumed.len(), 2, "{codex}");
    assert!(resumed[1].contains("Carry on from here."), "{}", resumed[1]);
    assert!(read(&state, "prompts-claude").contains("task 2 'Pinned part' is paused: worker-1 reached a usage limit"));

    // 3. A lead on Auto at its limit is seated again and takes the same turn afresh, from its brief.
    ask(&engine, "team.set", auto.clone()).await;
    std::fs::write(state.join("claude-limited"), (seconds() + 3).to_string()).unwrap();
    ask(&engine, "send", json!({"channelId": general, "body": "Lead limit check"})).await;
    let opened = until(&engine, &general, "the lead answers from Codex", |opened| answer(opened)["body"] == "Answered after the move.").await;
    assert_eq!(answer(&opened)["author"]["provider"], "codex");
    let codex = read(&state, "prompts-codex");
    let retaken = codex.split("\n---\n").find(|prompt| prompt.contains("Lead limit check")).unwrap();
    assert!(retaken.contains("You are lead,"), "{retaken}");
    std::fs::remove_file(state.join("claude-limited")).unwrap();
    tokio::time::sleep(Duration::from_millis(3500)).await;

    // 4. With no CLI left with room, the channel pauses until the earliest reset, and goes on by itself then.
    std::fs::write(state.join("claude-limited"), (seconds() + 3).to_string()).unwrap();
    std::fs::write(state.join("codex-limited"), "5").unwrap();
    ask(&engine, "send", json!({"channelId": general, "body": "Everyone is limited"})).await;
    let opened = until(&engine, &general, "the channel pauses", |opened| !opened["channel"]["pausedUntil"].is_null()).await;
    assert_eq!(opened["channel"]["pausedBy"], json!(["claude", "codex"]));
    let paused_until = opened["channel"]["pausedUntil"].as_i64().unwrap();
    assert!(paused_until <= (seconds() + 4) * 1000, "{paused_until}");
    std::fs::remove_file(state.join("claude-limited")).unwrap();
    std::fs::remove_file(state.join("codex-limited")).unwrap();
    let opened = until(&engine, &general, "the paused lead answers", |opened| answer(opened)["body"] == "Answered after the pause.").await;
    assert_eq!(opened["channel"]["pausedUntil"], Value::Null);
    assert_eq!(answer(&opened)["author"]["provider"], "claude");

    // 5. What is paused when Umbratic closes goes on after it opens again.
    let notes = ask(&engine, "channels.create", json!({"name": "notes", "folder": plain})).await["id"].as_str().unwrap().to_owned();
    ask(&engine, "team.set", pinned).await;
    tokio::time::sleep(Duration::from_millis(5500)).await;
    std::fs::write(state.join("codex-limited"), "4").unwrap();
    ask(&engine, "send", json!({"channelId": notes, "body": "Pinned part"})).await;
    until(&engine, &notes, "the task pauses before the restart", |opened| status(opened, "Pinned part") == "paused").await;
    std::fs::remove_file(state.join("codex-limited")).unwrap();
    engine.shutdown();
    let again = scratch.path().join("again");
    std::fs::create_dir_all(&again).unwrap();
    std::fs::copy(data.join("umbratic.sqlite"), again.join("umbratic.sqlite")).unwrap();
    let restarted = Engine::start(&again, false).unwrap();
    restarted.ready().await;
    let opened = until(&restarted, &notes, "the paused task goes on after the restart", |opened| status(opened, "Pinned part") == "done").await;
    let reports: Vec<&Value> = opened["messages"].as_array().unwrap().iter().filter(|message| message["kind"] == "report").collect();
    assert_eq!(reports.iter().map(|report| &report["body"]).collect::<Vec<_>>(), [&json!("Read them.")]);
}
