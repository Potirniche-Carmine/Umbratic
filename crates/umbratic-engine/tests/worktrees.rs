//! End-to-end integration tests for worktree-per-seat isolation, completion review on unified diffs,
//! parallel worker merge conflicts, dirty seat preservation on `QUESTION:`, `files.read` scoping, and cleanup.
#![cfg(unix)]

use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Arc;
use std::time::Duration;

use serde_json::{json, Value};
use umbratic_engine::engine::Engine;

const BRAIN: &str = r#"
case "$prompt" in
  *'Verify the completed changes against the user'\''s request.'*)
    case "$prompt" in
      *'DRAFT_WITH_BUG'*)
        reply='Missing the verification note.\nVERDICT: FAIL' ;;
      *)
        reply='Looks good across all modified files.\nVERDICT: PASS' ;;
    esac ;;
  *'The reviewer checked the completed diff and sent it back:'*)
    printf '%s\n' 'Fixed after completion review' > app.txt
    reply='@You Fixed and verified after review.' ;;
  *'Verify the work of @'*)
    reply='Verified worker report.\nVERDICT: PASS' ;;
  *'Integrating your changes into the workstream branch hit merge conflicts'*)
    printf '%s\n' 'merged from worker 1 and 2' > conflict.txt
    reply='Resolved conflict in conflict.txt.' ;;
  *'Results from your team:'*'QUESTION: Which port should we use?'*)
    reply='@worker-1 Use port 8080.' ;;
  *'Results from your team:'*'Conflict scenario done'*|*'Results from your team:'*'Resolved conflict in conflict.txt'*)
    reply='@You Both conflicting edits are resolved and integrated.' ;;
  *'Results from your team:'*)
    reply='@You Team completed the parallel changes cleanly.' ;;
  *'Task from @lead:'*'Write conflict_1'*)
    printf '%s\n' 'from worker one' > conflict.txt
    reply='Wrote conflict.txt from worker-1.' ;;
  *'Task from @lead:'*'Write conflict_2'*)
    printf '%s\n' 'from worker two' > conflict.txt
    reply='Wrote conflict.txt from worker-2.' ;;
  *'Task from @lead:'*'Question task'*)
    printf '%s\n' 'in-progress question edit' > wip.txt
    reply='QUESTION: Which port should we use?' ;;
  *'Task from @lead:'*'Use port 8080.'*)
    printf '%s\n' 'port=8080' > port.txt
    reply='Finished with port 8080 and kept wip.txt.' ;;
  *'Task from @lead:'*'Part alpha'*)
    printf '%s\n' 'alpha from worker-1' > alpha.txt
    reply='Completed alpha.txt.' ;;
  *'Task from @lead:'*'Part beta'*)
    printf '%s\n' 'beta from worker-2' > beta.txt
    reply='Completed beta.txt.' ;;
  *'Task from @lead:'*'PerWorker part'*)
    printf '%s\n' 'per-worker edit' > per_worker.txt
    reply='Completed per_worker.txt.' ;;
  *'Parallel build'*)
    reply='@You Starting both workers.\n\n@worker-1 Part alpha\n@worker-2 Part beta' ;;
  *'Conflict test'*)
    reply='@You Starting conflicting workers.\n\n@worker-1 Write conflict_1\n@worker-2 Write conflict_2' ;;
  *'Question test'*)
    reply='@You Asking worker-1.\n\n@worker-1 Question task' ;;
  *'PerWorker test'*)
    reply='@You Delegating to worker-1.\n\n@worker-1 PerWorker part' ;;
  *'Fail then pass'*)
    printf '%s\n' 'initial buggy draft' > app.txt
    reply='@You DRAFT_WITH_BUG ready.' ;;
  *'Direct edit on stream one'*)
    printf '%s\n' 'stream one value' > stream.txt
    printf '%s\n' 'modified readme in stream one' > README.md
    reply='@You Updated stream one.' ;;
  *'Direct edit on stream two'*)
    printf '%s\n' 'stream two value' > stream.txt
    reply='@You Updated stream two.' ;;
  *'Review off edit'*)
    printf '%s\n' 'review off edit' > off.txt
    reply='@You Edited with review off.' ;;
  *'Zero diff question'*)
    reply='@You Answering without changing any files.' ;;
  *)
    reply='@You Handled.' ;;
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
  prompt=$(printf '%s\n' "$line" | awk '{ bs = "\\"; s = substr($0, index($0, "\"text\":\"") + 8); gsub(/\\\\/, "\001", s); gsub(/\\"/, "\002", s); sub(/".*/, "", s); gsub(/\\n/, "\n", s); gsub(/\\t/, "\t", s); gsub(/\002/, "\"", s); n = split(s, part, "\001"); s = part[1]; for (i = 2; i <= n; i++) s = s bs part[i]; printf "%s", s }')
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

async fn wait_workstream_idle(engine: &Arc<Engine>, ws_id: &str) {
    for _ in 0..400 {
        tokio::time::sleep(Duration::from_millis(40)).await;
        let snap = ask(engine, "snapshot", json!({})).await;
        if let Some(ws) = snap["workstreams"].as_array().and_then(|list| list.iter().find(|w| w["id"] == ws_id)) {
            if ws["working"] == false {
                return;
            }
        }
    }
    panic!("workstream {ws_id} never became idle");
}

async fn request(engine: &Arc<Engine>, ws_id: &str, body: &str) -> Vec<Value> {
    ask(engine, "send", json!({"workstreamId": ws_id, "body": body})).await;
    wait_workstream_idle(engine, ws_id).await;
    ask(engine, "workstreams.open", json!({"id": ws_id})).await["messages"].as_array().cloned().unwrap()
}

#[tokio::test(flavor = "multi_thread")]
async fn worktree_isolation_end_to_end() {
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
    std::fs::write(state.join("brain"), BRAIN).unwrap();

    let prev_path = std::env::var("PATH").unwrap_or_else(|_| "/usr/bin:/bin".to_owned());
    std::env::set_var("PATH", format!("{}:{prev_path}", bin.display()));
    std::env::set_var("HOME", &home);
    std::env::set_var("UMBRATIC_STAND_IN", &state);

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

    let folder = ask(&engine, "folders.add", json!({"path": repo})).await;
    let folder_id = folder["id"].as_str().unwrap().to_owned();
    let snap0 = ask(&engine, "snapshot", json!({})).await;
    let ws1 = snap0["workstreams"][0]["id"].as_str().unwrap().to_owned();
    let ws2 = ask(&engine, "workstreams.create", json!({"folderId": folder_id, "name": "Stream Two"})).await["id"]
        .as_str()
        .unwrap()
        .to_owned();

    let two_worker_team = json!({
        "lead": {"provider": "claude", "model": "default", "effort": "medium"},
        "workers": [
            {"provider": "claude", "model": "default", "effort": "medium"},
            {"provider": "claude", "model": "default", "effort": "medium"}
        ],
        "reviewer": {"provider": "claude", "model": "default", "effort": "medium"},
        "access": "auto"
    });
    // Switch from Auto -> Custom first (first Custom toggle seeds 1 worker), then apply the two-worker Custom team.
    ask(&engine, "workstreams.setTeam", json!({"id": ws1, "team": two_worker_team})).await;
    ask(&engine, "workstreams.setTeam", json!({"id": ws1, "team": two_worker_team})).await;
    ask(&engine, "workstreams.setTeam", json!({"id": ws2, "team": two_worker_team})).await;
    ask(&engine, "workstreams.setTeam", json!({"id": ws2, "team": two_worker_team})).await;

    // 1. Two concurrent workstreams edit the same filename simultaneously without colliding; user's repo stays untouched.
    tokio::join!(
        ask(&engine, "send", json!({"workstreamId": ws1, "body": "Direct edit on stream one"})),
        ask(&engine, "send", json!({"workstreamId": ws2, "body": "Direct edit on stream two"})),
    );
    tokio::join!(wait_workstream_idle(&engine, &ws1), wait_workstream_idle(&engine, &ws2));

    let ws1_team = PathBuf::from(&data).join("worktrees").join(&ws1).join("team");
    let ws2_team = PathBuf::from(&data).join("worktrees").join(&ws2).join("team");
    assert_eq!(std::fs::read_to_string(ws1_team.join("stream.txt")).unwrap(), "stream one value\n");
    assert_eq!(std::fs::read_to_string(ws2_team.join("stream.txt")).unwrap(), "stream two value\n");
    assert_eq!(std::fs::read_to_string(ws1_team.join(".env")).unwrap(), "SECRET=local\n");
    assert!(!repo.join("stream.txt").exists(), "user repo must stay untouched");
    assert_eq!(std::fs::read_to_string(repo.join("README.md")).unwrap(), "original readme\n");

    // 7 (checked here too). `files.read` with `workstreamId` reads from `team/`, whereas without it reads user's repo.
    let read_ws1 = ask(&engine, "files.read", json!({"folderId": folder_id, "path": "README.md", "workstreamId": ws1})).await;
    assert_eq!(read_ws1["content"], "modified readme in stream one\n");
    let read_host = ask(&engine, "files.read", json!({"folderId": folder_id, "path": "README.md"})).await;
    assert_eq!(read_host["content"], "original readme\n");

    // 2. Parallel workers + single Completion review in `team/` without creating `reviewer/`.
    let msgs = request(&engine, &ws1, "Parallel build").await;
    let run_id = &msgs.last().unwrap()["runId"];
    assert_eq!(std::fs::read_to_string(ws1_team.join("alpha.txt")).unwrap(), "alpha from worker-1\n");
    assert_eq!(std::fs::read_to_string(ws1_team.join("beta.txt")).unwrap(), "beta from worker-2\n");
    assert!(!data.join("worktrees").join(&ws1).join("reviewer").exists(), "Completion cadence must not create reviewer/");
    let completion_reviews: Vec<&Value> = msgs
        .iter()
        .filter(|m| m["runId"] == *run_id && m["kind"] == "review" && m["from"] == "reviewer" && m["to"] == json!(["lead"]))
        .collect();
    assert_eq!(completion_reviews.len(), 1);
    assert_eq!(completion_reviews[0]["verdict"], "pass");

    // Completion review FAIL -> rework -> PASS does not post the failed draft answer to the user.
    let fail_pass_msgs = request(&engine, &ws1, "Fail then pass").await;
    let fp_run = &fail_pass_msgs.last().unwrap()["runId"];
    let fp_user_replies: Vec<&str> = fail_pass_msgs
        .iter()
        .filter(|m| m["runId"] == *fp_run && m["from"] == "lead" && m["to"] == json!(["user"]) && m["kind"] == "message")
        .map(|m| m["body"].as_str().unwrap())
        .collect();
    assert_eq!(fp_user_replies, ["@You Fixed and verified after review."]);
    assert!(!fp_user_replies.iter().any(|body| body.contains("DRAFT_WITH_BUG")));
    let fp_verdicts: Vec<&str> = fail_pass_msgs
        .iter()
        .filter(|m| m["runId"] == *fp_run && m["kind"] == "review" && m["to"] == json!(["lead"]))
        .map(|m| m["verdict"].as_str().unwrap())
        .collect();
    assert_eq!(fp_verdicts, ["fail", "pass"]);
    assert_eq!(std::fs::read_to_string(ws1_team.join("app.txt")).unwrap(), "Fixed after completion review\n");

    // 3a. Zero-diff Q&A skips @reviewer in Completion mode.
    let zero_msgs = request(&engine, &ws1, "Zero diff question").await;
    let zero_run = &zero_msgs.last().unwrap()["runId"];
    assert!(!zero_msgs.iter().any(|m| m["runId"] == *zero_run && m["kind"] == "review"));

    // 3b. ReviewCadence::Off skips @reviewer even when files change.
    ask(&engine, "settings.set", json!({"reviewCadence": "off"})).await;
    let off_msgs = request(&engine, &ws1, "Review off edit").await;
    let off_run = &off_msgs.last().unwrap()["runId"];
    assert!(!off_msgs.iter().any(|m| m["runId"] == *off_run && m["kind"] == "review"));
    assert_eq!(std::fs::read_to_string(ws1_team.join("off.txt")).unwrap(), "review off edit\n");

    // Restore Completion cadence for conflict & QUESTION tests.
    ask(&engine, "settings.set", json!({"reviewCadence": "completion"})).await;

    // 4. Parallel worker merge conflict routes back to the conflicting worker and merges cleanly.
    let conflict_msgs = request(&engine, &ws1, "Conflict test").await;
    let c_run = &conflict_msgs.last().unwrap()["runId"];
    assert_eq!(conflict_msgs.last().unwrap()["body"], "@You Both conflicting edits are resolved and integrated.");
    assert_eq!(std::fs::read_to_string(ws1_team.join("conflict.txt")).unwrap(), "merged from worker 1 and 2\n");
    let prompts_log = std::fs::read_to_string(state.join("prompts")).unwrap();
    assert!(prompts_log.contains("Integrating your changes into the workstream branch hit merge conflicts"));
    let _ = c_run;

    // 5. Worker `QUESTION:` preserves dirty worker-1 edits (`wip.txt`) across rounds until answered and merged.
    let q_msgs = request(&engine, &ws1, "Question test").await;
    assert_eq!(q_msgs.last().unwrap()["body"], "@You Team completed the parallel changes cleanly.");
    assert_eq!(std::fs::read_to_string(ws1_team.join("wip.txt")).unwrap(), "in-progress question edit\n");
    assert_eq!(std::fs::read_to_string(ws1_team.join("port.txt")).unwrap(), "port=8080\n");

    // 3c. ReviewCadence::PerWorker lazily creates `reviewer/` and reviews per worker.
    ask(&engine, "settings.set", json!({"reviewCadence": "perWorker"})).await;
    let pw_msgs = request(&engine, &ws1, "PerWorker test").await;
    let pw_run = &pw_msgs.last().unwrap()["runId"];
    assert!(data.join("worktrees").join(&ws1).join("reviewer").is_dir(), "PerWorker should create reviewer/");
    assert_eq!(std::fs::read_to_string(ws1_team.join("per_worker.txt")).unwrap(), "per-worker edit\n");
    assert!(pw_msgs.iter().any(|m| m["runId"] == *pw_run && m["kind"] == "review" && m["to"] == json!(["worker-1"])));

    // 6. Renaming a workstream preserves its disk path `<ws_id>` and branch `umbratic/<slug>`.
    let branch_before = git(&ws1_team, &["symbolic-ref", "--short", "HEAD"]);
    ask(&engine, "workstreams.rename", json!({"id": ws1, "name": "Renamed Stream"})).await;
    let branch_after = git(&ws1_team, &["symbolic-ref", "--short", "HEAD"]);
    assert_eq!(branch_before, branch_after);
    assert!(ws1_team.is_dir());

    // 8. `workstreams.remove` removes worktrees and hidden `refs/umbratic/<ws_id>/*`, preserves unmerged branch,
    //    and deletes the branch once merged into `base_branch` (`release/1.2`).
    let ws2_branch = git(&ws2_team, &["symbolic-ref", "--short", "HEAD"]);
    assert!(!git(&repo, &["for-each-ref", &format!("refs/umbratic/{ws1}/")]).is_empty());

    // Remove `ws1` while unmerged: worktree dir & hidden refs vanish, unmerged branch stays.
    ask(&engine, "workstreams.remove", json!({"id": ws1})).await;
    assert!(!data.join("worktrees").join(&ws1).exists());
    assert!(git(&repo, &["for-each-ref", &format!("refs/umbratic/{ws1}/")]).is_empty());
    assert!(git_ok(&repo, &["show-ref", "--verify", "--quiet", &format!("refs/heads/{branch_before}")]));

    // Merge `ws2_branch` into `release/1.2`, then remove `ws2`: branch MUST be deleted automatically.
    git(&repo, &["merge", "--no-verify", "--no-edit", &ws2_branch]);
    ask(&engine, "workstreams.remove", json!({"id": ws2})).await;
    assert!(!data.join("worktrees").join(&ws2).exists());
    assert!(!git_ok(&repo, &["show-ref", "--verify", "--quiet", &format!("refs/heads/{ws2_branch}")]));
}
