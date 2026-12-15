//! End-to-end integration tests for the plain-language landing flow:
//! `apply`, `push`, `applyAndPush`, `keep`, `pushBranch`, protected-branch push block,
//! divergent `base_branch` conflict resolution by a writing task, and zero-diff preservation.
#![cfg(unix)]

use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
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
}
start() { tool start_task "{\"title\":\"$1\",\"prompt\":\"$2\",\"writes\":true}"; }
case "$prompt" in
  *'Verify a finished task against its request.'*)
    reply='Looks good across all modified files.\nVERDICT: PASS' ;;
  *'): Applying our changes to'*'hit merge conflicts in:'*)
    start Resolve 'Merge release/1.2 into your worktree and resolve shared.txt.'
    reply='@You Resolving the conflicts.' ;;
  *'): Edit feature one'*) start 'Feature one' 'Write feature one.'; reply='@You Started.' ;;
  *'): Edit keep branch'*) start 'Keep' 'Write the kept change.'; reply='@You Started.' ;;
  *'): Edit protected branch'*) start 'Protected' 'Write the protected change.'; reply='@You Started.' ;;
  *'): Edit shared conflict'*) start 'Shared' 'Write the shared change.'; reply='@You Started.' ;;
  *'reply with only NOTHING.'*)
    id=$(printf '%s\n' "$prompt" | sed -n "s/^worker-[0-9]* finished task \([0-9][0-9]*\) '.*/\1/p" | head -n 1)
    reply=NOTHING
    if [ -n "$id" ]; then tool finish_task "{\"task\":\"$id\"}"; reply='@You Done.'; fi ;;
  *'Task:'*'Merge release/1.2'*)
    git merge --no-edit release/1.2 >/dev/null 2>&1
    printf '%s\n' 'resolved both shared edits' > shared.txt
    reply='Resolved merge conflicts cleanly.' ;;
  *'Task:'*'Write feature one.'*) printf '%s\n' 'feature one v1' > feature1.txt; reply='Added feature1.txt.' ;;
  *'Task:'*'Write the kept change.'*) printf '%s\n' 'kept separate change' > keep_me.txt; reply='Added keep_me.txt.' ;;
  *'Task:'*'Write the protected change.'*) printf '%s\n' 'protected push test' > protected.txt; reply='Added protected.txt.' ;;
  *'Task:'*'Write the shared change.'*) printf '%s\n' 'from channel' > shared.txt; reply='Updated shared.txt.' ;;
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

async fn land(engine: &Arc<Engine>, ws_id: &str, action: &str) -> Value {
    ask(engine, "channels.land", json!({"id": ws_id, "action": action})).await
}

async fn create_ws(engine: &Arc<Engine>, folder: &Path, name: &str) -> String {
    ask(engine, "channels.create", json!({"folder": folder, "name": name}))
        .await["id"]
        .as_str()
        .unwrap()
        .to_owned()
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
    for dir in [&bin, &state, &home, &remote, &repo] {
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

    // Initialize bare remote + user repository on `release/1.2`.
    git(&remote, &["init", "--bare", "-b", "release/1.2"]);
    let protect_flag = state.join("protect_release_1_2");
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
        protect_flag.display()
    );
    std::fs::write(&hook_path, hook_script).unwrap();
    std::fs::set_permissions(&hook_path, std::fs::Permissions::from_mode(0o755)).unwrap();

    git(&repo, &["init", "-b", "release/1.2"]);
    git(&repo, &["config", "user.name", "Test User"]);
    git(&repo, &["config", "user.email", "test@example.com"]);
    std::fs::write(repo.join("README.md"), "base readme\n").unwrap();
    std::fs::write(repo.join("shared.txt"), "initial shared content\n").unwrap();
    git(&repo, &["add", "README.md", "shared.txt"]);
    git(&repo, &["commit", "--no-verify", "-m", "initial commit"]);
    git(&repo, &["remote", "add", "origin", &remote.to_string_lossy()]);
    git(&repo, &["push", "-u", "origin", "release/1.2"]);

    let engine = Engine::start(&data, false).unwrap();
    engine.ready().await;

    let ws1 = create_ws(&engine, &repo, "general").await;

    // 1. An edit on `release/1.2` -> `ready`, user repo untouched;
    //    `apply` -> `appliedLocal`; `push` -> `appliedPushed`.
    let ws1_after = run_prompt(&engine, &ws1, "Edit feature one").await;
    let landing1 = &ws1_after["landing"];
    assert_eq!(landing1["status"], "ready");
    assert_eq!(landing1["baseBranch"], "release/1.2");
    assert_eq!(landing1["remoteLabel"], "online");
    assert!(landing1["filesChanged"].as_u64().unwrap() >= 1);
    assert!(landing1["insertions"].as_u64().unwrap() >= 1);
    assert!(!repo.join("feature1.txt").exists(), "user repo must stay untouched until apply");

    let ws1_applied = land(&engine, &ws1, "apply").await;
    assert_eq!(ws1_applied["landing"]["status"], "appliedLocal");
    assert_eq!(std::fs::read_to_string(repo.join("feature1.txt")).unwrap(), "feature one v1\n");
    assert!(!git_ok(&remote, &["cat-file", "-e", "refs/heads/release/1.2:feature1.txt"]));

    let ws1_pushed = land(&engine, &ws1, "push").await;
    assert_eq!(ws1_pushed["landing"]["status"], "appliedPushed");
    assert!(git_ok(&remote, &["cat-file", "-e", "refs/heads/release/1.2:feature1.txt"]));

    // 2. Zero-diff Q&A on a fresh channel -> `landing == null`;
    //    Zero-diff Q&A after `keep` preserves `"keptSeparate"`.
    let ws_qa = create_ws(&engine, &repo, "QA Stream").await;
    let ws_qa_zero = run_prompt(&engine, &ws_qa, "Zero diff question").await;
    assert!(ws_qa_zero["landing"].is_null(), "zero-diff Q&A must not create a landing card");

    // 3. `keep` -> `keptSeparate`, preserved across zero-diff Q&A, followed by `pushBranch` -> `branchPushed`.
    let ws_qa_edit = run_prompt(&engine, &ws_qa, "Edit keep branch").await;
    assert_eq!(ws_qa_edit["landing"]["status"], "ready");
    let keep_branch = ws_qa_edit["landing"]["branch"].as_str().unwrap().to_owned();

    let ws_qa_kept = land(&engine, &ws_qa, "keep").await;
    assert_eq!(ws_qa_kept["landing"]["status"], "keptSeparate");
    assert!(!repo.join("keep_me.txt").exists());

    let ws_qa_after_zero = run_prompt(&engine, &ws_qa, "Zero diff question").await;
    assert_eq!(
        ws_qa_after_zero["landing"]["status"], "keptSeparate",
        "zero-diff Q&A must preserve existing keptSeparate landing state"
    );

    let ws_qa_branch_pushed = land(&engine, &ws_qa, "pushBranch").await;
    assert_eq!(ws_qa_branch_pushed["landing"]["status"], "branchPushed");
    assert!(git_ok(&remote, &["show-ref", "--verify", "--quiet", &format!("refs/heads/{keep_branch}")]));
    assert!(!git_ok(&remote, &["cat-file", "-e", "refs/heads/release/1.2:keep_me.txt"]));
    assert!(!repo.join("keep_me.txt").exists());

    // 4. Protected branch pre-receive rejection during `applyAndPush`:
    //    applies locally, returns `pushBlocked` with plain error (no `origin`/`worktree`), then `pushBranch` -> `branchPushed`.
    let ws_blocked = create_ws(&engine, &repo, "Protected Stream").await;
    let ws_blocked_ready = run_prompt(&engine, &ws_blocked, "Edit protected branch").await;
    let blocked_branch = ws_blocked_ready["landing"]["branch"].as_str().unwrap().to_owned();

    std::fs::write(&protect_flag, "1").unwrap();
    let ws_blocked_after = land(&engine, &ws_blocked, "applyAndPush").await;
    assert_eq!(ws_blocked_after["landing"]["status"], "pushBlocked");
    let blocked_err = ws_blocked_after["landing"]["error"].as_str().unwrap();
    let blocked_lower = blocked_err.to_ascii_lowercase();
    assert!(!blocked_lower.contains("origin"), "plain push error leaked 'origin': {blocked_err}");
    assert!(!blocked_lower.contains("worktree"), "plain push error leaked 'worktree': {blocked_err}");
    assert_eq!(std::fs::read_to_string(repo.join("protected.txt")).unwrap(), "protected push test\n");
    assert!(!git_ok(&remote, &["cat-file", "-e", "refs/heads/release/1.2:protected.txt"]));

    let ws_blocked_branch = land(&engine, &ws_blocked, "pushBranch").await;
    assert_eq!(ws_blocked_branch["landing"]["status"], "branchPushed");
    assert!(git_ok(&remote, &["show-ref", "--verify", "--quiet", &format!("refs/heads/{blocked_branch}")]));
    std::fs::remove_file(&protect_flag).unwrap();

    // 5. Divergent `release/1.2` conflict:
    //    `apply` -> `conflict` while user repo stays clean;
    //    `resolveConflicts` asks the lead, whose writing task resolves them -> fresh `ready` card;
    //    next `apply` -> `appliedLocal` cleanly into `release/1.2`.
    let ws_conflict = create_ws(&engine, &repo, "Conflict Stream").await;
    let ws_conflict_ready = run_prompt(&engine, &ws_conflict, "Edit shared conflict").await;
    assert_eq!(ws_conflict_ready["landing"]["status"], "ready");

    // Create a divergent commit directly on `release/1.2` touching `shared.txt`.
    std::fs::write(repo.join("shared.txt"), "from release branch\n").unwrap();
    git(&repo, &["add", "shared.txt"]);
    git(&repo, &["commit", "--no-verify", "-m", "divergent release commit"]);

    let ws_conflicted = land(&engine, &ws_conflict, "apply").await;
    assert_eq!(ws_conflicted["landing"]["status"], "conflict");
    let conflict_err = ws_conflicted["landing"]["error"].as_str().unwrap();
    assert!(conflict_err.contains("shared.txt"), "conflict error should name conflicting file: {conflict_err}");
    assert_eq!(std::fs::read_to_string(repo.join("shared.txt")).unwrap(), "from release branch\n");
    assert!(!git_ok(&repo, &["rev-parse", "-q", "--verify", "MERGE_HEAD"]));
    assert!(git(&repo, &["status", "--porcelain"]).is_empty());

    let resolving = land(&engine, &ws_conflict, "resolveConflicts").await;
    assert_eq!(resolving["working"], true);
    let resolved_idle = wait_idle(&engine, &ws_conflict).await;
    assert_eq!(resolved_idle["landing"]["status"], "ready");
    let team_dir = PathBuf::from(&data).join("worktrees").join(&ws_conflict).join("team");
    assert_eq!(std::fs::read_to_string(team_dir.join("shared.txt")).unwrap(), "resolved both shared edits\n");

    let ws_conflict_applied = land(&engine, &ws_conflict, "apply").await;
    assert_eq!(ws_conflict_applied["landing"]["status"], "appliedLocal");
    assert_eq!(std::fs::read_to_string(repo.join("shared.txt")).unwrap(), "resolved both shared edits\n");

}
