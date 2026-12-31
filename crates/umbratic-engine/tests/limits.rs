//! Usage limits reached mid-work, with stand-ins for Claude Code and Codex that answer a turn with their CLI's limit
//! error while a file in the stand-ins' folder says so: a worker pauses on its own CLI and goes on at the reset; a
//! lead stays on its own CLI, pauses until its reset, and goes on by itself; changing the lead to another CLI while
//! paused and writing answers at once with what was waiting; a chat that does not go on by itself waits for the person; and what was paused goes on after a restart.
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
  *'): Pinned part'*)
    if [ -f "$UMBRATIC_STAND_IN/change-worker" ]; then
      touch "$UMBRATIC_STAND_IN/lead-ready"
      while [ -f "$UMBRATIC_STAND_IN/change-worker" ]; do sleep 0.05; done
    fi
    tool start_task '{"title":"Pinned part","prompt":"Read the notes.","writes":false}'; reply='Starting.' ;;
  *'): Lead limit check'*) reply='Answered after the pause.' ;;
  *'): Waiting message'*) reply='Answered on the new lead.' ;;
  *'): Follow up on new lead'*) reply='Answered on the new lead.' ;;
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
  prompt=$(printf '%s\n' "$line" | perl -ne 'if (/"text":"((?:[^"\\]|\\.)*)"/) { $s = $1; $s =~ s/\\(.)/$1 eq "n" ? "\n" : $1 eq "t" ? "\t" : $1/ge; print $s }')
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
fn work_pauses_at_a_usage_limit_and_goes_on() {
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
    let proj_general = ask(&engine, "projects.create", json!({"name": "general", "folder": repo})).await;
    let general = ask(&engine, "channels.create", json!({"projectId": proj_general["id"]})).await["id"].as_str().unwrap().to_owned();
    let unchosen = json!({"lead": null, "workers": [null], "reviewer": null, "review": false, "access": "auto"});
    let team = ask(&engine, "team.set", unchosen.clone()).await;
    let seats: Vec<String> =
        team["agents"].as_array().unwrap().iter().map(|agent| format!("{} {} {}", agent["handle"], agent["provider"], agent["model"])).collect();
    // Null lead sits on the first signed-in CLI in order (Claude Code, on its marked default), regardless of limits;
    // null worker sits where the lead does.
    assert_eq!(seats, [r#""lead" "claude" "opus""#, r#""worker-1" "claude" "opus""#]);

    // 1. A worker at its CLI's limit pauses on its own CLI, says until when, and goes on in a fresh session at the reset.
    let pinned = json!({"lead": null, "workers": [{"provider": "codex", "model": "gpt-stand-in", "effort": "default"}], "reviewer": null, "review": false, "access": "auto"});
    // Change worker-1 while the lead is already running with the original team.
    std::fs::write(state.join("change-worker"), "").unwrap();
    std::fs::write(state.join("codex-limited"), "3").unwrap();
    let sent = seconds();
    ask(&engine, "send", json!({"channelId": general, "body": "Pinned part"})).await;
    until(&engine, &general, "the lead starts", |_| state.join("lead-ready").exists()).await;
    ask(&engine, "team.set", pinned.clone()).await;
    std::fs::remove_file(state.join("change-worker")).unwrap();
    let opened = until(&engine, &general, "the task pauses", |opened| status(opened, "Pinned part") == "paused").await;
    let resumes = task(&opened, "Pinned part").unwrap()["resumesAt"].as_i64().unwrap();
    assert!((sent + 2) * 1000 <= resumes && resumes <= (seconds() + 4) * 1000, "{resumes}");
    assert_eq!(opened["channel"]["working"], false);
    assert_eq!(opened["channel"]["tasksPaused"], true);
    std::fs::remove_file(state.join("codex-limited")).unwrap();
    let opened = until(&engine, &general, "the paused task goes on and is done", |opened| status(opened, "Pinned part") == "done").await;
    assert!(seconds() * 1000 >= resumes - 1000);
    assert_eq!(task(&opened, "Pinned part").unwrap()["resumesAt"], Value::Null);
    assert_eq!(opened["channel"]["tasksPaused"], false);
    let codex = read(&state, "prompts-codex");
    let resumed = codex.split("\n---\n").filter(|prompt| prompt.contains("Read the notes.")).collect::<Vec<_>>();
    assert_eq!(resumed.len(), 2, "{codex}");
    assert!(resumed[1].contains("Carry on from here."), "{}", resumed[1]);
    assert!(read(&state, "prompts-claude").contains("task 1 'Pinned part' is paused: worker-1 reached a usage limit"));

    // 2. A lead at its CLI's limit stays on its CLI and pauses (even when another CLI has room), naming only its own
    // CLI, and goes on by itself at the reset.
    ask(&engine, "team.set", unchosen.clone()).await;
    std::fs::write(state.join("claude-limited"), (seconds() + 3).to_string()).unwrap();
    ask(&engine, "send", json!({"channelId": general, "body": "Lead limit check"})).await;
    let opened = until(&engine, &general, "the channel pauses on claude", |opened| !opened["channel"]["pausedUntil"].is_null()).await;
    assert_eq!(opened["channel"]["pausedBy"], json!(["claude"]));
    let paused_until = opened["channel"]["pausedUntil"].as_i64().unwrap();
    assert!(paused_until <= (seconds() + 4) * 1000, "{paused_until}");
    std::fs::remove_file(state.join("claude-limited")).unwrap();
    let opened = until(&engine, &general, "the paused lead answers", |opened| answer(opened)["body"] == "Answered after the pause.").await;
    assert_eq!(opened["channel"]["pausedUntil"], Value::Null);
    assert_eq!(answer(&opened)["author"]["provider"], "claude");

    // 2b. In a chat that does not go on by itself, the reset only has it wait for the person, until they say so. The
    // project's notes, changed before it, reach the lead's session once.
    let answers = |opened: &Value| opened["messages"].as_array().unwrap().iter().filter(|message| message["body"] == "Answered after the pause.").count();
    let before = answers(&opened);
    let notes = json!({"id": proj_general["id"], "notes": "Ships Fridays."});
    assert_eq!(ask(&engine, "projects.update", notes).await["notes"], "Ships Fridays.");
    ask(&engine, "channels.autoContinue", json!({"id": general, "on": false})).await;
    std::fs::write(state.join("claude-limited"), (seconds() + 2).to_string()).unwrap();
    std::fs::write(state.join("prompts-claude"), "").unwrap();
    ask(&engine, "send", json!({"channelId": general, "body": "Lead limit check, again"})).await;
    let opened = until(&engine, &general, "the channel pauses and does not go on by itself", |opened| !opened["channel"]["pausedUntil"].is_null()).await;
    assert_eq!(opened["channel"]["autoContinue"], false);
    std::fs::remove_file(state.join("claude-limited")).unwrap();
    let opened = until(&engine, &general, "the reset has it wait for the person", |opened| opened["channel"]["waiting"] == "limit").await;
    assert!(!opened["channel"]["pausedUntil"].is_null() && opened["channel"]["working"] == false);
    tokio::time::sleep(Duration::from_millis(1500)).await;
    assert_eq!(channel(&engine, &general).await["waiting"], "limit");
    assert_eq!(answers(&ask(&engine, "channels.open", json!({"id": general})).await), before);
    ask(&engine, "channels.continue", json!({"id": general})).await;
    let opened = until(&engine, &general, "the lead answers once the person continues it", |opened| answers(opened) > before).await;
    assert_eq!((&opened["channel"]["pausedUntil"], &opened["channel"]["waiting"]), (&Value::Null, &Value::Null));
    let told = read(&state, "prompts-claude");
    assert!(told.contains("The project's notes changed. Follow them as they are now:\nShips Fridays."), "{told}");
    std::fs::write(state.join("prompts-claude"), "").unwrap();
    let before = answers(&opened);
    ask(&engine, "send", json!({"channelId": general, "body": "Lead limit check, a third time"})).await;
    until(&engine, &general, "the lead answers again", |opened| answers(opened) > before).await;
    let told = read(&state, "prompts-claude");
    assert!(!told.contains("Ships Fridays."), "{told}");
    // A new chat of the project keeps the choice; ticked again, it goes on by itself.
    let next = ask(&engine, "channels.create", json!({"projectId": proj_general["id"]})).await;
    assert_eq!(next["autoContinue"], false);
    ask(&engine, "channels.autoContinue", json!({"id": general, "on": true})).await;

    // 3. Changing the lead to another CLI while paused and writing answers at once with what was waiting.
    std::fs::write(state.join("claude-limited"), (seconds() + 60).to_string()).unwrap();
    ask(&engine, "send", json!({"channelId": general, "body": "Waiting message"})).await;
    let opened = until(&engine, &general, "the channel pauses again on claude", |opened| !opened["channel"]["pausedUntil"].is_null()).await;
    assert_eq!(opened["channel"]["pausedBy"], json!(["claude"]));
    let codex_lead = json!({"lead": {"provider": "codex", "model": "gpt-stand-in", "effort": "default"}, "workers": [null], "reviewer": null, "review": false, "access": "auto"});
    ask(&engine, "team.set", codex_lead).await;
    ask(&engine, "send", json!({"channelId": general, "body": "Follow up on new lead"})).await;
    let opened = until(&engine, &general, "the new lead answers at once", |opened| answer(opened)["body"] == "Answered on the new lead.").await;
    assert_eq!(opened["channel"]["pausedUntil"], Value::Null);
    assert_eq!(answer(&opened)["author"]["provider"], "codex");
    let codex = read(&state, "prompts-codex");
    let handed = codex.split("\n---\n").find(|prompt| prompt.contains("Follow up on new lead")).unwrap_or_else(|| panic!("{codex}"));
    assert!(handed.contains("Waiting message"), "new lead did not receive what was waiting: {handed}");
    std::fs::remove_file(state.join("claude-limited")).unwrap();

    // 4. What is paused when Umbratic closes goes on after it opens again.
    engine.shutdown();
    let fresh_data = scratch.path().join("data-restart");
    let engine = Engine::start(&fresh_data, false).unwrap();
    engine.ready().await;
    let notes_project = ask(&engine, "projects.create", json!({"name": "notes", "folder": plain})).await;
    let notes = ask(&engine, "channels.create", json!({"projectId": notes_project["id"]})).await["id"].as_str().unwrap().to_owned();
    ask(&engine, "team.set", pinned).await;
    std::fs::write(state.join("codex-limited"), "4").unwrap();
    ask(&engine, "send", json!({"channelId": notes, "body": "Pinned part"})).await;
    until(&engine, &notes, "the task pauses before the restart", |opened| status(opened, "Pinned part") == "paused").await;
    std::fs::remove_file(state.join("codex-limited")).unwrap();
    engine.shutdown();
    let again = scratch.path().join("again");
    std::fs::create_dir_all(&again).unwrap();
    std::fs::copy(fresh_data.join("umbratic.sqlite"), again.join("umbratic.sqlite")).unwrap();
    let restarted = Engine::start(&again, false).unwrap();
    restarted.ready().await;
    let opened = until(&restarted, &notes, "the paused task goes on after the restart", |opened| status(opened, "Pinned part") == "done").await;
    let reports: Vec<&Value> = opened["messages"].as_array().unwrap().iter().filter(|message| message["kind"] == "report").collect();
    assert_eq!(reports.iter().map(|report| &report["body"]).collect::<Vec<_>>(), [&json!("Read them.")]);
}
