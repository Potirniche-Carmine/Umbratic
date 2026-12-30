//! End-to-end integration tests for tasks in a git folder: a writing task's own worktree, a reading task in the
//! channel's, completion review on unified diffs (passed, sent back and passed, or checked twice and done), the
//! reviewer switched off, parallel tasks' merge conflicts, a worker's question with work left in its worktree,
//! `files.read` scoping, and cleanup.
#![cfg(unix)]

use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Arc;
use std::time::Duration;

use serde_json::{json, Value};
use umbratic_engine::engine::Engine;

/// The lead calls its tools through the engine's own `--mcp-bridge` and keeps each answer in `tools`.
const BRAIN: &str = r#"
tool() {
  said=$(printf '%s\n%s\n%s\n' \
    '{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2024-11-05","capabilities":{},"clientInfo":{"name":"stand-in","version":"1"}}}' \
    '{"jsonrpc":"2.0","method":"notifications/initialized"}' \
    "{\"jsonrpc\":\"2.0\",\"id\":2,\"method\":\"tools/call\",\"params\":{\"name\":\"$1\",\"arguments\":$2}}" \
    | "$UMBRATIC_BRIDGE_BIN" --mcp-bridge | tail -n 1)
  printf '%s %s\n' "$1" "$said" >> "$UMBRATIC_STAND_IN/tools"
}
start() { tool start_task "{\"title\":\"$1\",\"prompt\":\"$2\",\"writes\":$3}"; }
case "$prompt" in
  *'Verify a finished task against its request.'*)
    case "$prompt" in
      *'DRAFT_WITH_BUG'*|*'ALWAYS_BAD'*) reply='Missing the verification note.\nVERDICT: FAIL' ;;
      *'SLOW_TO_CHECK'*) echo $$ >> "$UMBRATIC_STAND_IN/slow-reviews"; sleep 8; reply='Checked at last.\nVERDICT: PASS' ;;
      *) reply='Looks good across all modified files.\nVERDICT: PASS' ;;
    esac ;;
  *'): Direct edit on stream one'*) start 'Stream one' 'Write stream one.' true; start 'Look around' 'Look around.' false; reply='@You Started.' ;;
  *'): Direct edit on stream two'*) start 'Stream two' 'Write stream two.' true; reply='@You Started.' ;;
  *'): Parallel build'*) start Alpha 'Write part alpha.' true; start Beta 'Write part beta.' true; reply='@You Starting both workers.' ;;
  *'): Fail then pass'*) start Draft 'Write the app draft.' true; reply='@You Started.' ;;
  *'): Never good'*) start Stubborn 'Write the stubborn part.' true; reply='@You Started.' ;;
  *'): Review off edit'*) start Off 'Write the review-off part.' true; reply='@You Started.' ;;
  *'): Switch off mid-check'*) start Slow 'Write the slow part.' true; reply='@You Started.' ;;
  *'): Conflict test'*) start 'Conflict one' 'Write conflict one.' true; start 'Conflict two' 'Write conflict two.' true; reply='@You Starting conflicting workers.' ;;
  *'): Build on mine'*)
    printf '%s\n' 'the standard' > reference.txt; git add reference.txt; git commit -q --no-verify -m 'The reference part' -- reference.txt
    start Follow 'Follow the reference.' true; reply='@You Started.' ;;
  *'): Question test'*) start Question 'Ask about the port.' true; reply='@You Asking worker-1.' ;;
  *'reply with only NOTHING.'*)
    reply=NOTHING
    printf '%s\n' "$prompt" | grep -E "^worker-[0-9]+ (finished|asks about) task [0-9]+ '" > "$UMBRATIC_STAND_IN/heard.$$"
    while IFS= read -r line; do
      id=$(printf '%s\n' "$line" | sed "s/.* task \([0-9][0-9]*\) '.*/\1/")
      title=$(printf '%s\n' "$line" | sed "s/.* task [0-9][0-9]* '\(.*\)':$/\1/")
      case "$line" in
        *'asks about'*) tool message_task "{\"task\":\"$id\",\"body\":\"Use port 8080.\"}" ;;
        *)
          tool finish_task "{\"task\":\"$id\"}"
          case "$said" in
            *'hit merge conflicts'*) tool message_task "{\"task\":\"$id\",\"body\":\"Resolve the merge conflicts: keep both lines.\"}" ;;
            *'sent its diff to reviewer in the background'*) ;;
            *) reply="@You $title is in." ;;
          esac ;;
      esac
    done < "$UMBRATIC_STAND_IN/heard.$$"
    printf '%s\n' "$prompt" | grep -E "^(FAIL: reviewer sent|PASS:|task [0-9]+ ')" > "$UMBRATIC_STAND_IN/reviewed.$$"
    while IFS= read -r line; do
      id=$(printf '%s\n' "$line" | sed "s/.*task \([0-9][0-9]*\) '.*/\1/")
      title=$(printf '%s\n' "$line" | sed "s/.*task [0-9][0-9]* '\([^']*\)'.*/\1/")
      case "$line" in
        *'FAIL: reviewer sent'*) tool message_task "{\"task\":\"$id\",\"body\":\"Fix what the reviewer found in $title.\"}" ;;
        *) reply="@You $title is in." ;;
      esac
    done < "$UMBRATIC_STAND_IN/reviewed.$$" ;;
  *'wrote to you about your task'*'Resolve the merge conflicts'*) printf '%s\n' 'merged from worker 1 and 2' > conflict.txt; reply='Resolved conflict in conflict.txt.' ;;
  *'wrote to you about your task'*'found in Draft.'*) printf '%s\n' 'Fixed after completion review' > app.txt; reply='Fixed the draft.' ;;
  *'wrote to you about your task'*'found in Stubborn.'*) printf '%s\n' 'ALWAYS_BAD again' > stubborn.txt; reply='Tried again.' ;;
  *'wrote to you about your task'*'Use port 8080.'*) printf '%s\n' 'port=8080' > port.txt; reply='Finished with port 8080 and kept wip.txt.' ;;
  *'Task:'*'Write stream one.'*)
    printf '%s\n' 'stream one value' > stream.txt
    printf '%s\n' 'modified readme in stream one' > README.md
    reply="Wrote stream one in $(pwd)." ;;
  *'Task:'*'Write stream two.'*) printf '%s\n' 'stream two value' > stream.txt; reply='Wrote stream two.' ;;
  *'Task:'*'Look around.'*) reply="Looked in $(pwd)." ;;
  *'Task:'*'Write part alpha.'*) printf '%s\n' 'alpha from a worker' > alpha.txt; reply='Completed alpha.txt.' ;;
  *'Task:'*'Write part beta.'*) printf '%s\n' 'beta from a worker' > beta.txt; reply='Completed beta.txt.' ;;
  *'Task:'*'Write the app draft.'*) printf '%s\n' 'initial DRAFT_WITH_BUG' > app.txt; reply='Drafted app.txt.' ;;
  *'Task:'*'Write the stubborn part.'*) printf '%s\n' 'ALWAYS_BAD' > stubborn.txt; reply='Wrote stubborn.txt.' ;;
  *'Task:'*'Write the review-off part.'*) printf '%s\n' 'review off edit' > off.txt; reply='Wrote off.txt.' ;;
  *'Task:'*'Write the slow part.'*) printf '%s\n' 'SLOW_TO_CHECK' > slow.txt; reply='Wrote slow.txt.' ;;
  *'Task:'*'Write conflict one.'*) printf '%s\n' 'from worker one' > conflict.txt; reply='Wrote conflict.txt.' ;;
  *'Task:'*'Write conflict two.'*) printf '%s\n' 'from worker two' > conflict.txt; reply='Wrote conflict.txt.' ;;
  *'Task:'*'Follow the reference.'*) sed 's/^/follows /' reference.txt > follow.txt; reply='Followed it.' ;;
  *'Task:'*'Ask about the port.'*) printf '%s\n' 'in-progress question edit' > wip.txt; reply='QUESTION: Which port should we use?' ;;
  *) reply='@You Handled.' ;;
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
session=claude-$$-$RANDOM
while [ $# -gt 0 ]; do [ "$1" = --resume ] && session=$2; shift; done
if [ -n "$streamed" ]; then
  # Written to as it runs, it is given its prompt as one line of JSON, and more lines after it.
  IFS= read -r line
  prompt=$(printf '%s\n' "$line" | perl -ne 'if (/"text":"((?:[^"\\]|\\.)*)"/) { $s = $1; $s =~ s/\\(.)/$1 eq "n" ? "\n" : $1 eq "t" ? "\t" : $1/ge; print $s }')
else
  prompt=$(cat)
fi
printf '%s\n---\n' "$prompt" >> "$UMBRATIC_STAND_IN/prompts"
. "$UMBRATIC_STAND_IN/brain"
printf '{"type":"system","subtype":"init","session_id":"%s"}\n' "$session"
printf '{"type":"assistant","message":{"content":[{"type":"text","text":"%s"}]}}\n' "$reply"
printf '{"type":"result","subtype":"success","is_error":false,"result":"%s","session_id":"%s"}\n' "$reply" "$session"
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

fn git_ok(dir: &Path, args: &[&str]) -> bool {
    Command::new("git").args(args).current_dir(dir).output().is_ok_and(|o| o.status.success())
}

async fn ask(engine: &Arc<Engine>, method: &str, params: Value) -> Value {
    engine.call(method, &params).await.unwrap_or_else(|error| panic!("{method}: {error}"))
}

async fn wait_idle(engine: &Arc<Engine>, ws_id: &str) {
    for _ in 0..400 {
        tokio::time::sleep(Duration::from_millis(40)).await;
        let snap = ask(engine, "snapshot", json!({})).await;
        if let Some(ws) = snap["channels"].as_array().and_then(|list| list.iter().find(|w| w["id"] == ws_id)) {
            if ws["working"] == false {
                return;
            }
        }
    }
    panic!("channel {ws_id} never became idle");
}

async fn request(engine: &Arc<Engine>, ws_id: &str, body: &str) -> Vec<Value> {
    ask(engine, "send", json!({"channelId": ws_id, "body": body})).await;
    wait_idle(engine, ws_id).await;
    ask(engine, "channels.open", json!({"id": ws_id})).await["messages"].as_array().cloned().unwrap()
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

/// The verdicts the reviewer gave a task, in order.
fn verdicts<'a>(messages: &'a [Value], thread: &str) -> Vec<&'a str> {
    let reviews = messages.iter().filter(|m| m["thread"] == thread && m["kind"] == "review" && m["from"] == "reviewer" && m["to"] == json!(["lead"]));
    reviews.map(|m| m["verdict"].as_str().unwrap()).collect()
}

/// The id of the task with this title in a channel's chat.
fn task_id(engine_tasks: &Value, title: &str) -> String {
    let found = engine_tasks.as_array().unwrap().iter().find(|task| task["title"] == title);
    found.unwrap_or_else(|| panic!("no task {title} in {engine_tasks}"))["id"].as_str().unwrap().to_owned()
}

#[tokio::test(flavor = "multi_thread")]
async fn worktree_isolation_end_to_end() {
    let scratch = tempfile::tempdir().unwrap();
    // The folder as its workers see it from inside: on macOS the temporary folder is a link into /private.
    let root = scratch.path().canonicalize().unwrap();
    let bin = root.join("bin");
    let state = root.join("state");
    let home = root.join("home");
    let data = root.join("data");
    let repo = root.join("repo");
    for dir in [&bin, &state, &home, &repo] {
        std::fs::create_dir_all(dir).unwrap();
    }

    std::fs::write(bin.join("claude"), CLAUDE_STAND_IN).unwrap();
    std::fs::set_permissions(bin.join("claude"), std::fs::Permissions::from_mode(0o755)).unwrap();
    std::fs::write(state.join("brain"), BRAIN).unwrap();

    let prev_path = std::env::var("PATH").unwrap_or_else(|_| "/usr/bin:/bin".to_owned());
    std::env::set_var("PATH", format!("{}:{prev_path}", bin.display()));
    std::env::set_var("HOME", &home);
    std::env::set_var("UMBRATIC_STAND_IN", &state);
    std::env::set_var("UMBRATIC_BRIDGE_BIN", env!("CARGO_BIN_EXE_umbratic-engine"));

    // Initialize git repo on branch `release/1.2` with a `.gitignore` + `.env` file.
    git(&repo, &["init", "-b", "release/1.2"]);
    git(&repo, &["config", "user.name", "Test User"]);
    git(&repo, &["config", "user.email", "test@example.com"]);
    std::fs::write(repo.join("README.md"), "original readme\n").unwrap();
    std::fs::write(repo.join(".gitignore"), ".env\n").unwrap();
    std::fs::write(repo.join(".env"), "SECRET=local\n").unwrap();
    git(&repo, &["add", "README.md", ".gitignore"]);
    git(&repo, &["commit", "--no-verify", "-m", "initial commit"]);

    let engine = Engine::start(&data, false).unwrap();
    engine.ready().await;

    let create = |name: &'static str| {
        let engine = engine.clone();
        let repo = repo.clone();
        async move {
            let proj = ask(&engine, "projects.create", json!({"folder": repo, "name": name})).await;
            let ch = ask(&engine, "channels.create", json!({"projectId": proj["id"]})).await;
            let id = ch["id"].as_str().unwrap().to_owned();
            ask(&engine, "channels.rename", json!({"id": id, "name": name})).await;
            id
        }
    };
    let ws1 = create("Stream One").await;
    let ws2 = create("Stream Two").await;

    let seat = json!({"provider": "claude", "model": "default", "effort": "medium"});
    let team = |review: bool| json!({"lead": seat, "workers": [seat, seat], "reviewer": seat, "review": review, "access": "auto"});
    ask(&engine, "team.set", team(true)).await;
    let tasks = |ws: String| {
        let engine = engine.clone();
        async move { ask(&engine, "channels.open", json!({"id": ws})).await["tasks"].clone() }
    };

    // 1. Two channels edit the same file, each in its own worktree. A writing task works in its seat's own worktree
    // and lands in the channel's `team/`, then on the folder's branch as one commit; one that reads, in `team/`. The
    // second channel starts from what the first landed, and its change lands on top.
    ask(&engine, "send", json!({"channelId": ws1, "body": "Direct edit on stream one"})).await;
    wait_idle(&engine, &ws1).await;
    assert_eq!(std::fs::read_to_string(repo.join("stream.txt")).unwrap(), "stream one value\n");
    ask(&engine, "send", json!({"channelId": ws2, "body": "Direct edit on stream two"})).await;
    wait_idle(&engine, &ws2).await;

    let ws1_team = PathBuf::from(&data).join("worktrees").join(&ws1).join("team");
    let ws2_team = PathBuf::from(&data).join("worktrees").join(&ws2).join("team");
    assert_eq!(std::fs::read_to_string(ws1_team.join("stream.txt")).unwrap(), "stream one value\n");
    assert_eq!(std::fs::read_to_string(ws2_team.join("stream.txt")).unwrap(), "stream two value\n");
    assert_eq!(std::fs::read_to_string(ws1_team.join(".env")).unwrap(), "SECRET=local\n");
    assert_eq!(std::fs::read_to_string(repo.join("stream.txt")).unwrap(), "stream two value\n");
    assert_eq!(std::fs::read_to_string(repo.join("README.md")).unwrap(), "modified readme in stream one\n");
    assert_eq!(git(&repo, &["log", "--format=%s"]), "Stream two\nStream one\ninitial commit");
    assert_eq!(git(&repo, &["symbolic-ref", "--short", "HEAD"]), "release/1.2");
    let msgs = ask(&engine, "channels.open", json!({"id": ws1})).await["messages"].as_array().cloned().unwrap();
    let reports: Vec<&str> = msgs.iter().filter(|m| m["kind"] == "report").map(|m| m["body"].as_str().unwrap()).collect();
    let worker_dir = data.join("worktrees").join(&ws1).join("worker-1");
    assert!(reports.contains(&format!("Wrote stream one in {}.", worker_dir.display()).as_str()), "{reports:?}");
    assert!(reports.contains(&format!("Looked in {}.", ws1_team.display()).as_str()), "{reports:?}");
    assert!(!data.join("worktrees").join(&ws1).join("worker-2").exists(), "a task that reads gets no worktree");
    assert_eq!(verdicts(&msgs, &task_id(&tasks(ws1.clone()).await, "Stream one")), ["pass"]);
    assert_eq!(verdicts(&msgs, &task_id(&tasks(ws1.clone()).await, "Look around")), Vec::<&str>::new());
    // Where its changes went is kept with the task; a task that reads changed nothing.
    let listed = tasks(ws1.clone()).await;
    let stream_one = listed.as_array().unwrap().iter().find(|task| task["title"] == "Stream one").unwrap();
    let landing = &stream_one["landing"];
    assert_eq!(stream_one["status"], "done");
    assert_eq!((&landing["status"], &landing["branch"], &landing["filesChanged"]), (&json!("applied"), &json!("release/1.2"), &json!(2)), "{landing}");
    assert_eq!(landing["files"], json!(["README.md", "stream.txt"]));
    assert_eq!(landing["commit"], git(&repo, &["rev-parse", "HEAD~1"]));
    assert_eq!(landing["remoteLabel"], Value::Null);
    assert!(listed.as_array().unwrap().iter().find(|task| task["title"] == "Look around").unwrap()["landing"].is_null());
    let stream_two = tasks(ws2.clone()).await.as_array().unwrap().iter().find(|task| task["title"] == "Stream two").cloned().unwrap();
    assert_eq!((&stream_two["landing"]["files"], &stream_two["landing"]["insertions"]), (&json!(["stream.txt"]), &json!(1)));

    // 7 (checked here too). `files.read` reads from the channel's `team/`.
    let read_ws2 = ask(&engine, "files.read", json!({"path": "stream.txt", "channelId": ws2})).await;
    assert_eq!(read_ws2["content"], "stream two value\n");

    // A task started later in a chat builds on what its lead committed in the folder since.
    request(&engine, &ws1, "Build on mine").await;
    assert_eq!(std::fs::read_to_string(repo.join("follow.txt")).unwrap(), "follows the standard\n");

    // 2. Parallel writing tasks, each reviewed once in `team/` without creating `reviewer/`.
    let msgs = request(&engine, &ws1, "Parallel build").await;
    assert_eq!(std::fs::read_to_string(ws1_team.join("alpha.txt")).unwrap(), "alpha from a worker\n");
    assert_eq!(std::fs::read_to_string(ws1_team.join("beta.txt")).unwrap(), "beta from a worker\n");
    assert!(!data.join("worktrees").join(&ws1).join("reviewer").exists(), "the reviewer works in team/");
    let listed = tasks(ws1.clone()).await;
    for title in ["Alpha", "Beta"] {
        assert_eq!(verdicts(&msgs, &task_id(&listed, title)), ["pass"]);
    }
    assert!(msgs.last().unwrap()["body"].as_str().unwrap().ends_with(" is in."));

    // A review that fails sends the task back to its worker, and the next check passes it.
    let msgs = request(&engine, &ws1, "Fail then pass").await;
    let draft = task_id(&tasks(ws1.clone()).await, "Draft");
    assert_eq!(verdicts(&msgs, &draft), ["fail", "pass"]);
    assert_eq!(msgs.last().unwrap()["body"], "@You Draft is in.");
    assert_eq!(std::fs::read_to_string(ws1_team.join("app.txt")).unwrap(), "Fixed after completion review\n");
    let prompts = std::fs::read_to_string(state.join("prompts")).unwrap();
    assert!(prompts.contains("This is check 2 of this task"), "{prompts}");

    // After two checks the task is done all the same, with what the reviewer still found.
    let msgs = request(&engine, &ws1, "Never good").await;
    let stubborn = task_id(&tasks(ws1.clone()).await, "Stubborn");
    assert_eq!(verdicts(&msgs, &stubborn), ["fail", "fail"]);
    let prompts = std::fs::read_to_string(state.join("prompts")).unwrap();
    assert!(
        prompts.contains(&format!("task {stubborn} 'Stubborn' is done after 2 checks, with what reviewer still found open:")),
        "{prompts}"
    );
    assert_eq!(msgs.last().unwrap()["body"], "@You Stubborn is in.");

    // 3. With the reviewer off, nothing is reviewed even when files change.
    ask(&engine, "team.set", team(false)).await;
    let msgs = request(&engine, &ws1, "Review off edit").await;
    let off = task_id(&tasks(ws1.clone()).await, "Off");
    assert!(!msgs.iter().any(|m| m["thread"] == off.as_str() && m["kind"] == "review"));
    assert_eq!(std::fs::read_to_string(ws1_team.join("off.txt")).unwrap(), "review off edit\n");
    let applied = format!("Applied to release/1.2 as {}.", &git(&repo, &["rev-parse", "HEAD"])[..7]);
    assert!(finished_with(&state, &format!("task {off} 'Off' is done.\n\n{applied}")));
    assert_eq!(std::fs::read_to_string(repo.join("off.txt")).unwrap(), "review off edit\n");
    ask(&engine, "team.set", team(true)).await;

    // A reviewer changed during a check stops at once and the new one checks instead; turned off, it stops too and
    // the task lands unchecked.
    ask(&engine, "send", json!({"channelId": ws1, "body": "Switch off mid-check"})).await;
    let first = slow_review(&state, 1).await;
    let mut other = team(true);
    other["reviewer"]["model"] = json!("sonnet");
    ask(&engine, "team.set", other).await;
    let second = slow_review(&state, 2).await;
    stopped(&first).await;
    let mut own = team(false);
    own["channelId"] = json!(ws1);
    ask(&engine, "team.set", own.clone()).await;
    stopped(&second).await;
    wait_idle(&engine, &ws1).await;
    let msgs = ask(&engine, "channels.open", json!({"id": ws1})).await["messages"].as_array().cloned().unwrap();
    let listed = tasks(ws1.clone()).await;
    let slow = task_id(&listed, "Slow");
    assert!(!msgs.iter().any(|m| m["thread"] == slow.as_str() && m["from"] == "reviewer"), "{msgs:?}");
    assert!(listed.as_array().unwrap().iter().all(|task| task["status"] == "done"), "{listed}");
    assert_eq!(std::fs::read_to_string(repo.join("slow.txt")).unwrap(), "SLOW_TO_CHECK\n");
    assert_eq!(msgs.last().unwrap()["body"], "@You Slow is in.");
    assert_eq!(std::fs::read_to_string(state.join("slow-reviews")).unwrap().lines().count(), 2);
    own["review"] = json!(true);
    ask(&engine, "team.set", own).await;
    ask(&engine, "team.set", team(true)).await;

    // 4. Two tasks that change the same file: the second to finish hits a merge conflict and waits, its worker
    // resolves it in its worktree, and it merges cleanly.
    let msgs = request(&engine, &ws1, "Conflict test").await;
    assert!(msgs.last().unwrap()["body"].as_str().unwrap().starts_with("@You Conflict "));
    assert_eq!(std::fs::read_to_string(ws1_team.join("conflict.txt")).unwrap(), "merged from worker 1 and 2\n");
    let conflicts: Vec<String> = tools(&state).into_iter().filter(|(name, failed, _)| name == "finish_task" && *failed).map(|(_, _, text)| text).collect();
    assert_eq!(conflicts.len(), 1, "{conflicts:?}");
    assert!(conflicts[0].contains("hit merge conflicts in conflict.txt") && conflicts[0].contains("The task is waiting"), "{conflicts:?}");
    let listed = tasks(ws1.clone()).await;
    assert!(listed.as_array().unwrap().iter().all(|task| task["status"] == "done"), "{listed}");

    // 5. A worker's `QUESTION:` keeps what it wrote in its worktree until it is answered and the task is merged.
    let msgs = request(&engine, &ws1, "Question test").await;
    assert_eq!(msgs.last().unwrap()["body"], "@You Question is in.");
    assert_eq!(std::fs::read_to_string(ws1_team.join("wip.txt")).unwrap(), "in-progress question edit\n");
    assert_eq!(std::fs::read_to_string(ws1_team.join("port.txt")).unwrap(), "port=8080\n");

    // 6. Renaming a channel preserves its disk path `<ws_id>` and branch `umbratic/<slug>`.
    let branch_before = git(&ws1_team, &["symbolic-ref", "--short", "HEAD"]);
    ask(&engine, "channels.rename", json!({"id": ws1, "name": "Renamed Stream"})).await;
    let branch_after = git(&ws1_team, &["symbolic-ref", "--short", "HEAD"]);
    assert_eq!(branch_before, branch_after);
    assert!(ws1_team.is_dir());

    // 8. `channels.remove` removes worktrees and hidden `refs/umbratic/<ws_id>/*`, preserves unmerged branch,
    //    and deletes the branch once merged into `base_branch` (`release/1.2`).
    let ws2_branch = git(&ws2_team, &["symbolic-ref", "--short", "HEAD"]);
    assert!(!git(&repo, &["for-each-ref", &format!("refs/umbratic/{ws1}/")]).is_empty());

    // Remove `ws1` while unmerged: worktree dir & hidden refs vanish, unmerged branch stays.
    ask(&engine, "channels.remove", json!({"id": ws1})).await;
    assert!(!data.join("worktrees").join(&ws1).exists());
    assert!(git(&repo, &["for-each-ref", &format!("refs/umbratic/{ws1}/")]).is_empty());
    assert!(git_ok(&repo, &["show-ref", "--verify", "--quiet", &format!("refs/heads/{branch_before}")]));

    // Merge `ws2_branch` into `release/1.2`, then remove `ws2`: branch MUST be deleted automatically.
    git(&repo, &["merge", "--no-verify", "--no-edit", &ws2_branch]);
    ask(&engine, "channels.remove", json!({"id": ws2})).await;
    assert!(!data.join("worktrees").join(&ws2).exists());
    assert!(!git_ok(&repo, &["show-ref", "--verify", "--quiet", &format!("refs/heads/{ws2_branch}")]));
}

/// The process of the `nth` slow review, once it runs.
async fn slow_review(state: &Path, nth: usize) -> String {
    for _ in 0..200 {
        let kept = std::fs::read_to_string(state.join("slow-reviews")).unwrap_or_default();
        if let Some(pid) = kept.lines().nth(nth - 1) {
            return pid.to_owned();
        }
        tokio::time::sleep(Duration::from_millis(40)).await;
    }
    panic!("slow review {nth} never started");
}

/// Waits until a process is gone, for less time than a slow review takes.
async fn stopped(pid: &str) {
    for _ in 0..75 {
        if !Command::new("kill").args(["-0", pid]).output().unwrap().status.success() {
            return;
        }
        tokio::time::sleep(Duration::from_millis(40)).await;
    }
    panic!("review {pid} still runs");
}

fn finished_with(state: &Path, text: &str) -> bool {
    tools(state).iter().any(|(name, failed, said)| name == "finish_task" && !failed && said == text)
}
