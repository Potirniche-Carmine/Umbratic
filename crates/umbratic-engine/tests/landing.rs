//! End-to-end integration tests for how a channel's finished tasks land: each writing task's changes go onto the
//! branch the person's folder is on as one commit, past their other unsaved edits; what git refuses waits with the
//! task until Try again; Undo by reset and by revert; Push, with a protected branch's refusal in plain words; Open PR
//! with `gh` signed in or not; a folder that is not a git repository; and no landing card left for a channel.
#![cfg(unix)]

use std::os::unix::fs::PermissionsExt;
use std::path::Path;
use std::process::Command;
use std::sync::Arc;
use std::time::Duration;

use serde_json::{json, Value};
use umbratic_engine::engine::Engine;

/// The lead calls its tools through the engine's own `--mcp-bridge`; its workers make the edits.
const BRAIN: &str = r#"
tool() {
  said=$(printf '%s\n%s\n%s\n' \
    '{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2024-11-05","capabilities":{},"clientInfo":{"name":"stand-in","version":"1"}}}' \
    '{"jsonrpc":"2.0","method":"notifications/initialized"}' \
    "{\"jsonrpc\":\"2.0\",\"id\":2,\"method\":\"tools/call\",\"params\":{\"name\":\"$1\",\"arguments\":$2}}" \
    | "$UMBRATIC_BRIDGE_BIN" --mcp-bridge | tail -n 1)
  printf '%s %s\n' "$1" "$said" >> "$UMBRATIC_STAND_IN/tools"
}
start() { tool start_task "{\"title\":\"$1\",\"prompt\":\"$2\",\"writes\":true}"; }
case "$prompt" in
  *'Verify a finished task against its request.'*)
    reply='Looks good across all modified files.\nVERDICT: PASS' ;;
  *'): Edit feature one'*) start 'Feature one' 'Write feature one.'; reply='@You Started.' ;;
  *'): Edit second'*) start 'Second' 'Write the second change.'; reply='@You Started.' ;;
  *'): Edit protected'*) start 'Protected' 'Write the protected change.'; reply='@You Started.' ;;
  *'): Edit shared'*) start 'Shared' 'Write the shared change.'; reply='@You Started.' ;;
  *'): Edit plain'*) start 'Plain' 'Write the plain change.'; reply='@You Started.' ;;
  *'): Edit failing'*) start 'Failing' 'Write the failing change.'; reply='@You Started.' ;;
  *'): Follow up task '*)
    id=$(printf '%s\n' "$prompt" | sed -n 's/.*Follow up task \([0-9][0-9]*\).*/\1/p' | head -n 1)
    tool message_task "{\"task\":\"$id\",\"body\":\"Ask a question.\"}"
    reply='@You Asked.' ;;
  *'reply with only NOTHING.'*)
    id=$(printf '%s\n' "$prompt" | sed -n "s/^worker-[0-9]* finished task \([0-9][0-9]*\) '.*/\1/p" | head -n 1)
    reply=NOTHING
    if [ -n "$id" ]; then
      tool finish_task "{\"task\":\"$id\"}"
      case "$said" in
        *'sent its diff to reviewer in the background'*) reply=NOTHING ;;
        *) reply='@You Done.' ;;
      esac
    else
      case "$prompt" in
        *'PASS: task '*|*'is done.'*)
          printf '%s\n' "$prompt" >> "$UMBRATIC_STAND_IN/reviews"
          reply='@You Done.' ;;
      esac
    fi ;;
  *'Task:'*'Write feature one.'*) printf '%s\n' 'feature one v1' > feature1.txt; reply='Added feature1.txt.' ;;
  *'Task:'*'Write the second change.'*) printf '%s\n' 'second' > second.txt; reply='Added second.txt.' ;;
  *'Task:'*'Write the protected change.'*) printf '%s\n' 'protected push test' > protected.txt; reply='Added protected.txt.' ;;
  *'Task:'*'Write the shared change.'*) printf '%s\n' 'from channel' > shared.txt; reply='Updated shared.txt.' ;;
  *'Task:'*'Write the plain change.'*) printf '%s\n' 'plain' > plain.txt; reply='Added plain.txt.' ;;
  *'Task:'*'Write the failing change.'*) printf '%s\n' 'failing' > failing.txt; reply='Added failing.txt.' ;;
  *'Ask a question.'*) reply='QUESTION: Should I keep going?' ;;
  *)
    reply='@You Answering without modifying any files.' ;;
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

/// GitHub's CLI, signed in while `gh_signed_in` is in the stand-in's folder. What it was asked goes to `gh.log`.
const GH_STAND_IN: &str = r#"#!/bin/sh
printf '%s\n' "$*" >> "$UMBRATIC_STAND_IN/gh.log"
case "$1" in
  auth) [ -f "$UMBRATIC_STAND_IN/gh_signed_in" ] && exit 0; echo 'You are not logged into any GitHub hosts.' >&2; exit 1 ;;
  pr) echo 'https://github.com/acme/demo/pull/9' ;;
esac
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

async fn run_prompt(engine: &Arc<Engine>, ws_id: &str, body: &str) -> Value {
    ask(engine, "send", json!({"channelId": ws_id, "body": body})).await;
    wait_idle(engine, ws_id).await
}

/// The task with this title in a channel.
async fn task(engine: &Arc<Engine>, ws_id: &str, title: &str) -> Value {
    let tasks = ask(engine, "channels.open", json!({"id": ws_id})).await["tasks"].clone();
    tasks.as_array().unwrap().iter().find(|task| task["title"] == title).cloned().unwrap_or_else(|| panic!("no task {title} in {tasks}"))
}

async fn on_task(engine: &Arc<Engine>, method: &str, ws_id: &str, task: &Value) -> Value {
    ask(engine, method, json!({"channelId": ws_id, "taskId": task["id"]})).await
}

async fn create_ws(engine: &Arc<Engine>, folder: &Path, name: &str) -> String {
    let proj = ask(engine, "projects.create", json!({"folder": folder, "name": name})).await;
    let ch = ask(engine, "channels.create", json!({"projectId": proj["id"]})).await;
    let id = ch["id"].as_str().unwrap().to_owned();
    ask(engine, "channels.rename", json!({"id": id, "name": name})).await;
    id
}

/// What the lead's finish_task calls answered, in order.
fn finished(state: &Path) -> Vec<String> {
    let kept = std::fs::read_to_string(state.join("tools")).unwrap_or_default();
    kept.lines()
        .filter_map(|line| line.strip_prefix("finish_task "))
        .map(|said| serde_json::from_str::<Value>(said).unwrap()["result"]["content"][0]["text"].as_str().unwrap().to_owned())
        .collect()
}

#[tokio::test(flavor = "multi_thread")]
async fn landing_flow_end_to_end() {
    let scratch = tempfile::tempdir().unwrap();
    let bin = scratch.path().join("bin");
    let state = scratch.path().join("state");
    let home = scratch.path().join("home");
    let data = scratch.path().join("data");
    let remote = scratch.path().join("remote.git");
    let repo = scratch.path().join("repo");
    let plain = scratch.path().join("plain");
    for dir in [&bin, &state, &home, &remote, &repo, &plain] {
        std::fs::create_dir_all(dir).unwrap();
    }

    for (name, body) in [("claude", CLAUDE_STAND_IN), ("gh", GH_STAND_IN)] {
        std::fs::write(bin.join(name), body).unwrap();
        std::fs::set_permissions(bin.join(name), std::fs::Permissions::from_mode(0o755)).unwrap();
    }
    std::fs::write(state.join("brain"), BRAIN).unwrap();

    let prev_path = std::env::var("PATH").unwrap_or_else(|_| "/usr/bin:/bin".to_owned());
    let real_git = prev_path
        .split(':')
        .map(|dir| Path::new(dir).join("git"))
        .find(|path| path.is_file())
        .expect("git should be on PATH");
    let git_stand_in = format!(
        "#!/bin/sh\nif [ -f \"$UMBRATIC_STAND_IN/fail_land\" ]; then\n  case \"$*\" in\n    *commit-tree*) echo 'simulated commit-tree failure' >&2; exit 1 ;;\n  esac\nfi\nexec \"{}\" \"$@\"\n",
        real_git.display()
    );
    std::fs::write(bin.join("git"), git_stand_in).unwrap();
    std::fs::set_permissions(bin.join("git"), std::fs::Permissions::from_mode(0o755)).unwrap();
    std::env::set_var("PATH", format!("{}:{prev_path}", bin.display()));
    std::env::set_var("HOME", &home);
    std::env::set_var("UMBRATIC_STAND_IN", &state);
    std::env::set_var("UMBRATIC_BRIDGE_BIN", env!("CARGO_BIN_EXE_umbratic-engine"));

    // A bare remote that refuses pushes to `release/1.2` while `protect` is there.
    git(&remote, &["init", "--bare", "-b", "release/1.2"]);
    let protect = state.join("protect");
    let hook_path = remote.join("hooks").join("pre-receive");
    let hook_script = format!(
        "#!/bin/sh\n\
         while read old new ref; do\n\
           if [ \"$ref\" = \"refs/heads/release/1.2\" ] && [ -f \"{}\" ]; then\n\
             echo \"remote: error: GH006: Protected branch update failed for refs/heads/release/1.2.\" >&2\n\
             exit 1\n\
           fi\n\
         done\n\
         exit 0\n",
        protect.display()
    );
    std::fs::write(&hook_path, hook_script).unwrap();
    std::fs::set_permissions(&hook_path, std::fs::Permissions::from_mode(0o755)).unwrap();

    // The person's repository on `release/1.2`, fetched from GitHub's address and pushed to the bare remote.
    git(&repo, &["init", "-b", "release/1.2"]);
    git(&repo, &["config", "user.name", "Test User"]);
    git(&repo, &["config", "user.email", "test@example.com"]);
    std::fs::write(repo.join("README.md"), "base readme\n").unwrap();
    std::fs::write(repo.join("shared.txt"), "initial shared content\n").unwrap();
    git(&repo, &["add", "README.md", "shared.txt"]);
    git(&repo, &["commit", "--no-verify", "-m", "initial commit"]);
    git(&repo, &["remote", "add", "origin", "https://github.com/acme/demo.git"]);
    git(&repo, &["config", "remote.origin.pushurl", &remote.to_string_lossy()]);
    git(&repo, &["push", "-u", "origin", "release/1.2"]);

    let engine = Engine::start(&data, false).unwrap();
    engine.ready().await;
    let ws = create_ws(&engine, &repo, "general").await;

    // 1. A finished task lands on `release/1.2` as one commit named for it, past the person's unsaved edit of
    // another file; finish_task says where, and the channel has no landing card.
    std::fs::write(repo.join("README.md"), "base readme\nmine\n").unwrap();
    let idle = run_prompt(&engine, &ws, "Edit feature one").await;
    assert!(idle["landing"].is_null());
    let feature = task(&engine, &ws, "Feature one").await;
    let head = git(&repo, &["rev-parse", "HEAD"]);
    assert_eq!(feature["status"], "done");
    assert_eq!(
        feature["landing"],
        json!({"status": "applied", "branch": "release/1.2", "commit": head, "filesChanged": 1, "insertions": 1, "deletions": 0,
               "files": ["feature1.txt"], "remoteLabel": "github.com/acme/demo", "prUrl": null, "error": null})
    );
    assert_eq!(git(&repo, &["log", "--format=%s"]), "Feature one\ninitial commit");
    assert_eq!(git(&repo, &["symbolic-ref", "--short", "HEAD"]), "release/1.2");
    assert_eq!(std::fs::read_to_string(repo.join("feature1.txt")).unwrap(), "feature one v1\n");
    assert_eq!(std::fs::read_to_string(repo.join("README.md")).unwrap(), "base readme\nmine\n");
    let said = finished(&state).last().cloned().unwrap();
    assert!(said.starts_with("Merged task 1 'Feature one' and sent its diff to reviewer in the background."), "{said}");
    let reviews = std::fs::read_to_string(state.join("reviews")).unwrap_or_default();
    assert!(reviews.contains("PASS: task 1 'Feature one' is done.") && reviews.contains(&format!("Applied to release/1.2 as {}.", &head[..7])), "{reviews}");
    let diff = on_task(&engine, "tasks.diff", &ws, &feature).await;
    assert!(diff.as_str().unwrap().contains("+feature one v1"), "{diff}");
    let refused = engine.call("channels.land", &json!({"id": ws, "action": "apply"})).await.unwrap_err();
    assert_eq!(refused, "A channel's changes land as each task is done.");

    // 2. Push, then Open PR without gh signed in: the branch of its own is on the remote, and GitHub's page for it.
    let pushed = on_task(&engine, "tasks.push", &ws, &feature).await;
    assert_eq!((&pushed["landing"]["status"], &pushed["landing"]["error"]), (&json!("pushed"), &Value::Null));
    assert_eq!(git(&remote, &["rev-parse", "release/1.2"]), head);
    let opened = on_task(&engine, "tasks.openPr", &ws, &feature).await;
    let pr_branch = format!("umbratic/general/task-{}", feature["id"].as_str().unwrap());
    assert_eq!(opened["landing"]["prUrl"], format!("https://github.com/acme/demo/compare/release/1.2...{pr_branch}?expand=1"));
    assert_eq!(git(&remote, &["rev-parse", &pr_branch]), head);
    assert_eq!(std::fs::read_to_string(state.join("gh.log")).unwrap(), "auth status --hostname github.com\n");

    // 3. Undo of a pushed task reverts it with a commit of its own; the lead reads it in its next turn.
    let undone = on_task(&engine, "tasks.undo", &ws, &feature).await;
    assert_eq!((&undone["landing"]["status"], &undone["landing"]["error"]), (&json!("undone"), &Value::Null));
    assert!(!repo.join("feature1.txt").exists());
    assert_eq!(git(&repo, &["log", "-1", "--format=%s"]), "Revert \"Feature one\"");
    assert_eq!(std::fs::read_to_string(repo.join("README.md")).unwrap(), "base readme\nmine\n");

    // 4. The next task lands on top without bringing the undone one back; Undo of the newest, on no remote, takes it off.
    run_prompt(&engine, &ws, "Edit second").await;
    let prompts = std::fs::read_to_string(state.join("prompts")).unwrap();
    assert!(prompts.contains(&format!("You undid task {} 'Feature one': its changes are off release/1.2 now.", feature["id"].as_str().unwrap())), "{prompts}");
    let second = task(&engine, &ws, "Second").await;
    assert_eq!(second["landing"]["files"], json!(["second.txt"]));
    assert!(!repo.join("feature1.txt").exists());
    let before = git(&repo, &["rev-parse", "HEAD~1"]);
    let undone = on_task(&engine, "tasks.undo", &ws, &second).await;
    assert_eq!(undone["landing"]["status"], "undone");
    assert_eq!(git(&repo, &["rev-parse", "HEAD"]), before);
    assert!(!repo.join("second.txt").exists());

    // 5. Push refused by a protected branch: said in plain words, and the change stays applied.
    run_prompt(&engine, &ws, "Edit protected").await;
    let protected = task(&engine, &ws, "Protected").await;
    std::fs::write(&protect, "1").unwrap();
    let refused = on_task(&engine, "tasks.push", &ws, &protected).await;
    assert_eq!(refused["landing"]["status"], "applied");
    let error = refused["landing"]["error"].as_str().unwrap().to_ascii_lowercase();
    assert!(!error.is_empty() && !error.contains("origin") && !error.contains("worktree"), "{error}");
    std::fs::remove_file(&protect).unwrap();
    // Signed in, Open PR is gh's own pull request.
    std::fs::write(state.join("gh_signed_in"), "").unwrap();
    let opened = on_task(&engine, "tasks.openPr", &ws, &protected).await;
    assert_eq!(opened["landing"]["prUrl"], "https://github.com/acme/demo/pull/9");
    let asked = std::fs::read_to_string(state.join("gh.log")).unwrap();
    let id = protected["id"].as_str().unwrap();
    assert!(asked.contains(&format!("pr create --repo github.com/acme/demo --base release/1.2 --head umbratic/general/task-{id} --title Protected --body ")), "{asked}");

    // 6. The person's unsaved edit of a file the task changes: nothing changes, the task waits with why in its
    // thread and in finish_task's answer, and Try again lands it once the edit is gone.
    std::fs::write(repo.join("shared.txt"), "my unsaved edit\n").unwrap();
    let head = git(&repo, &["rev-parse", "HEAD"]);
    run_prompt(&engine, &ws, "Edit shared").await;
    let shared = task(&engine, &ws, "Shared").await;
    let why = "Your folder has unsaved changes in shared.txt, which these changes also change. Save or undo them there, then press Try again.";
    assert_eq!((&shared["status"], &shared["landing"]["status"], &shared["landing"]["error"]), (&json!("waiting"), &json!("blocked"), &json!(why)));
    assert_eq!(git(&repo, &["rev-parse", "HEAD"]), head);
    assert_eq!(std::fs::read_to_string(repo.join("shared.txt")).unwrap(), "my unsaved edit\n");
    assert!(std::fs::read_to_string(state.join("reviews")).unwrap_or_default().contains(why));
    let messages = ask(&engine, "channels.open", json!({"id": ws})).await["messages"].clone();
    assert!(messages.as_array().unwrap().iter().any(|m| m["thread"] == shared["id"] && m["kind"] == "error" && m["body"] == why));
    let still = on_task(&engine, "tasks.apply", &ws, &shared).await;
    assert_eq!((&still["status"], &still["landing"]["status"]), (&json!("waiting"), &json!("blocked")));
    git(&repo, &["checkout", "--", "shared.txt"]);
    let applied = on_task(&engine, "tasks.apply", &ws, &shared).await;
    assert_eq!((&applied["status"], &applied["landing"]["status"], &applied["landing"]["error"]), (&json!("done"), &json!("applied"), &Value::Null));
    assert_eq!(std::fs::read_to_string(repo.join("shared.txt")).unwrap(), "from channel\n");
    assert_eq!(git(&repo, &["log", "-1", "--format=%s"]), "Shared");

    // 7. A folder that is not a git repository: the changes are there already, with no commit to undo or push.
    let loose = create_ws(&engine, &plain, "Plain").await;
    run_prompt(&engine, &loose, "Edit plain").await;
    let landed = task(&engine, &loose, "Plain").await;
    assert_eq!(std::fs::read_to_string(plain.join("plain.txt")).unwrap(), "plain\n");
    assert_eq!((&landed["landing"]["status"], &landed["landing"]["commit"], &landed["landing"]["files"]), (&json!("applied"), &Value::Null, &json!(["plain.txt"])));
    assert!(engine.call("tasks.undo", &json!({"channelId": loose, "taskId": landed["id"]})).await.is_err());

    // 8. A land_task error during background review records a blocked landing, visible to both channel and Board;
    // when the task moves on (a follow-up that later asks the lead a question), the blocked landing is cleared so it
    // no longer looks like it needs the person.
    let fail_land = state.join("fail_land");
    std::fs::write(&fail_land, "1").unwrap();
    run_prompt(&engine, &ws, "Edit failing").await;
    let failing = task(&engine, &ws, "Failing").await;
    assert_eq!((&failing["status"], &failing["landing"]["status"]), (&json!("waiting"), &json!("blocked")));
    let error = failing["landing"]["error"].as_str().unwrap();
    assert!(error.contains("simulated commit-tree failure"), "{error}");
    let board = ask(&engine, "board", json!({})).await;
    let board_task = board["tasks"]
        .as_array()
        .unwrap()
        .iter()
        .find(|t| t["channelId"] == ws && t["id"] == failing["id"])
        .expect("failing task should appear on the board");
    assert_eq!((&board_task["status"], &board_task["landing"]["status"]), (&json!("waiting"), &json!("blocked")));
    let messages = ask(&engine, "channels.open", json!({"id": ws})).await["messages"].clone();
    assert!(messages.as_array().unwrap().iter().any(|m| m["thread"] == failing["id"] && m["kind"] == "error" && m["body"] == error));

    std::fs::remove_file(&fail_land).unwrap();
    let id = failing["id"].as_str().unwrap();
    run_prompt(&engine, &ws, &format!("Follow up task {id}")).await;
    let resumed = task(&engine, &ws, "Failing").await;
    assert_eq!((&resumed["status"], &resumed["landing"]), (&json!("waiting"), &Value::Null));
    let board = ask(&engine, "board", json!({})).await;
    let board_task = board["tasks"]
        .as_array()
        .unwrap()
        .iter()
        .find(|t| t["channelId"] == ws && t["id"] == failing["id"])
        .expect("resumed task should appear on the board");
    assert_eq!((&board_task["status"], &board_task["landing"]), (&json!("waiting"), &Value::Null));
}
