//! Whole runs of a team through the engine, with stand-ins for the three CLIs: small programs that take the command
//! lines the engine gives the real ones and print what each real CLI's headless mode prints. What they answer
//! depends only on what they are asked, so every seat can sit on any of them.
#![cfg(unix)]

use std::os::unix::fs::PermissionsExt;
use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use serde_json::{json, Value};
use umbratic_engine::engine::Engine;

/// What a stand-in answers, written as the inside of a JSON string.
const BRAIN: &str = r#"
case "$prompt" in
  *'End with `VERDICT: PASS`'*)
    case "$prompt" in
      *'part three'*) reply='Part three cannot work as it was asked.\nVERDICT: FAIL' ;;
      *'first try'*) reply='The tests are missing.\nVERDICT: FAIL' ;;
      *) reply='Ran the tests; they pass.\nVERDICT: PASS' ;;
    esac ;;
  *'Results from your team:'*) reply='All done: both parts are verified.' ;;
  *'sent it back'*'cannot work'*) reply='BLOCKED: the task has to change before this can pass.' ;;
  *'sent it back'*) reply='Did part one again, with tests. Fixed.' ;;
  *'Task from'*'part one'*) reply='Did part one, first try.' ;;
  *'Task from'*'part two'*) reply='Did part two.' ;;
  *'Task from'*'part three'*) reply='Did part three.' ;;
  *'Take your time'*) echo $$ > "$UMBRATIC_STAND_IN/slow.pid"; sleep 30; reply='Done at last.' ;;
  *'Ship part three'*) reply='@worker-1 Do part three.' ;;
  *'Ship the feature'*) reply='Two parts, one each.\n\n@worker-1 Do part one.\n@worker-2 Do part two.' ;;
  *) reply='Hello.' ;;
esac
"#;

const CLAUDE: &str = r#"#!/bin/sh
case "$1" in
  --version) echo "9.9.9 (stand-in)"; exit 0 ;;
  auth) echo '{"loggedIn": true}'; exit 0 ;;
esac
echo "claude $*" >> "$UMBRATIC_STAND_IN/calls"
session=claude-$$
while [ $# -gt 0 ]; do [ "$1" = --resume ] && session=$2; shift; done
prompt=$(cat)
. "$UMBRATIC_STAND_IN/brain"
printf '{"type":"system","subtype":"init","session_id":"%s"}\n' "$session"
printf '{"type":"assistant","message":{"content":[{"type":"tool_use","name":"Bash","input":{"command":"cargo test"}}]}}\n'
printf '{"type":"assistant","message":{"content":[{"type":"text","text":"%s"}]}}\n' "$reply"
printf '{"type":"result","subtype":"success","is_error":false,"result":"%s","session_id":"%s"}\n' "$reply" "$session"
"#;

const CODEX: &str = r#"#!/bin/sh
case "$1" in
  --version) echo "codex-cli 9.9.9"; exit 0 ;;
  login) echo "Logged in using ChatGPT"; exit 0 ;;
  debug) echo '{"models":[{"slug":"gpt-stand-in","display_name":"GPT Stand-in","visibility":"list"},{"slug":"gpt-hidden","display_name":"Hidden","visibility":"hide"}]}'; exit 0 ;;
esac
echo "codex $*" >> "$UMBRATIC_STAND_IN/calls"
session=codex-$$
while [ $# -gt 0 ]; do [ "$1" = resume ] && session=$2; shift; done
prompt=$(cat)
. "$UMBRATIC_STAND_IN/brain"
printf '{"type":"thread.started","thread_id":"%s"}\n' "$session"
printf '{"type":"turn.started"}\n'
printf '{"type":"item.completed","item":{"id":"item_0","type":"command_execution","command":"npm test","status":"completed"}}\n'
printf '{"type":"item.completed","item":{"id":"item_1","type":"agent_message","text":"%s"}}\n' "$reply"
printf '{"type":"turn.completed","usage":{"input_tokens":1,"output_tokens":1}}\n'
"#;

const AGY: &str = r#"#!/bin/sh
case "$1" in
  --version) echo "agy 9.9.9"; exit 0 ;;
  models) printf 'stand-in-pro    Stand-in Pro\nstand-in-flash  Stand-in Flash\n'; exit 0 ;;
esac
echo "agy $*" >> "$UMBRATIC_STAND_IN/calls"
session=agy-$$
prompt=$2
while [ $# -gt 0 ]; do [ "$1" = --conversation ] && session=$2; shift; done
. "$UMBRATIC_STAND_IN/brain"
printf '{"event":"init","conversation_id":"%s"}\n' "$session"
printf '{"event":"step_update","step_update":{"conversation_id":"%s","step_type":"agent_response"}}\n' "$session"
printf '{"event":"result","result":{"conversation_id":"%s","status":"SUCCESS","response":"%s"}}\n' "$session" "$reply"
"#;

async fn ask(engine: &Arc<Engine>, method: &str, params: Value) -> Value {
    engine.call(method, &params).await.unwrap_or_else(|error| panic!("{method}: {error}"))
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

async fn chat(engine: &Arc<Engine>, workstream: &str) -> Vec<Value> {
    ask(engine, "workstreams.open", json!({"id": workstream})).await["messages"].as_array().cloned().unwrap()
}

/// The verdicts QA gave one worker in a run, in order.
fn verdicts<'a>(messages: &'a [Value], run: &Value, worker: &str) -> Vec<&'a str> {
    let reviews = messages.iter().filter(|message| message["runId"] == *run && message["kind"] == "review" && message["to"] == json!([worker]));
    reviews.map(|review| review["verdict"].as_str().unwrap()).collect()
}

#[tokio::test(flavor = "multi_thread")]
async fn a_team_on_three_clis_takes_a_request_through_workers_and_qa() {
    let scratch = tempfile::tempdir().unwrap();
    let place = |name: &str| {
        let place = scratch.path().join(name);
        std::fs::create_dir_all(&place).unwrap();
        place
    };
    let (bin, state, home, data, project) = (place("bin"), place("state"), place("home"), scratch.path().join("data"), place("project"));
    for (name, program) in [("claude", CLAUDE), ("codex", CODEX), ("agy", AGY)] {
        std::fs::write(bin.join(name), program).unwrap();
        std::fs::set_permissions(bin.join(name), std::fs::Permissions::from_mode(0o755)).unwrap();
    }
    std::fs::write(state.join("brain"), BRAIN).unwrap();
    // The one test of this file, so nothing else reads the environment while it changes.
    std::env::set_var("PATH", format!("{}:/usr/bin:/bin", bin.display()));
    std::env::set_var("HOME", &home);
    std::env::set_var("UMBRATIC_STAND_IN", &state);

    let engine = Engine::start(&data, false).unwrap();
    let mut events = engine.events();

    // All three are found, signed in, and say what they can run.
    let snapshot = ask(&engine, "snapshot", json!({})).await;
    let providers = snapshot["providers"].as_array().unwrap();
    assert!(providers.iter().all(|provider| provider["installed"] == true && provider["signedIn"] == true), "{providers:#?}");
    let models = |index: usize| providers[index]["models"].as_array().unwrap().iter().map(|model| model["id"].as_str().unwrap()).collect::<Vec<_>>();
    assert_eq!(models(1), ["default", "gpt-stand-in"]);
    assert_eq!(models(2), ["default", "stand-in-pro", "stand-in-flash"]);
    assert_eq!(std::fs::metadata(&data).unwrap().permissions().mode() & 0o777, 0o700);

    // A folder comes with a first workstream; its team is put on all three CLIs.
    ask(&engine, "folders.add", json!({"path": project})).await;
    let workstream = ask(&engine, "snapshot", json!({})).await["workstreams"][0]["id"].as_str().unwrap().to_owned();
    let team = json!({
        "orchestrator": {"provider": "antigravity", "model": "default"},
        "workers": [{"provider": "codex", "model": "gpt-stand-in"}, {"provider": "claude", "model": "default"}],
        "qa": {"provider": "claude", "model": "haiku"},
        "access": "auto",
    });
    ask(&engine, "workstreams.setTeam", json!({"id": workstream, "team": team})).await;

    // One request: the orchestrator hands out two tasks, QA sends the first back once, and the answer comes last.
    let messages = request(&engine, &workstream, "Ship the feature").await;
    let run = &messages[0]["runId"];
    let said = |from: &str, kind: &str| messages.iter().filter(|message| message["from"] == from && message["kind"] == kind).collect::<Vec<_>>();
    assert_eq!((messages[0]["from"].as_str(), messages[0]["main"].as_bool()), (Some("user"), Some(true)));
    let tasks = said("orchestrator", "task");
    assert_eq!(
        tasks.iter().map(|task| (&task["to"][0], &task["body"])).collect::<Vec<_>>(),
        [(&json!("worker-1"), &json!("Do part one.")), (&json!("worker-2"), &json!("Do part two."))]
    );
    assert_eq!(
        said("worker-1", "report").iter().map(|report| &report["body"]).collect::<Vec<_>>(),
        ["Did part one, first try.", "Did part one again, with tests. Fixed."]
    );
    assert_eq!(said("worker-2", "report").len(), 1);
    assert!(said("worker-1", "report").iter().all(|report| report["to"] == json!(["qa"]) && report["main"] == false));
    assert_eq!(verdicts(&messages, run, "worker-1"), ["fail", "pass"]);
    assert_eq!(verdicts(&messages, run, "worker-2"), ["pass"]);
    let answer = messages.last().unwrap();
    assert_eq!((answer["from"].as_str(), answer["to"][0].as_str(), answer["main"].as_bool()), (Some("orchestrator"), Some("user"), Some(true)));
    assert_eq!(answer["body"], "All done: both parts are verified.");
    assert_eq!(messages.iter().filter(|message| message["main"] == true).count(), 2);
    assert!(messages.iter().all(|message| message["runId"] == *run));
    assert_eq!(answer["author"], json!({"name": "Antigravity", "role": "orchestrator", "provider": "antigravity", "model": "default"}));
    assert_eq!(said("worker-1", "report")[0]["author"]["provider"], "codex");
    assert_eq!(said("qa", "review")[0]["author"]["model"], "haiku");

    // Each CLI got its own headless command line, and continued its agent's session on the agent's next turn.
    let calls = std::fs::read_to_string(state.join("calls")).unwrap();
    for expected in [
        "--output-format stream-json --mode auto",
        "--conversation agy-",
        "codex exec --json --skip-git-repo-check --color never -c approval_policy=\"never\" --sandbox workspace-write --model gpt-stand-in -",
        "--model gpt-stand-in resume codex-",
        "claude -p --output-format stream-json --verbose --permission-prompts none --permission-mode auto",
        "--permission-mode auto --model haiku --resume claude-",
    ] {
        assert!(calls.contains(expected), "no call with `{expected}` in:\n{calls}");
    }
    // What the agents were doing reached the windows as they did it.
    let mut notes = Vec::new();
    while let Ok(event) = events.try_recv() {
        let event: Value = serde_json::from_str(&event).unwrap();
        if event["event"] == "activity" {
            notes.push(format!("{} {}", event["data"]["handle"].as_str().unwrap(), event["data"]["note"].as_str().unwrap()));
        }
    }
    for expected in ["worker-1 Running npm test", "qa Running cargo test", "orchestrator Writing"] {
        assert!(notes.iter().any(|note| note == expected), "no `{expected}` in {notes:?}");
    }

    // A teammate the person names answers them directly, still through QA.
    let messages = request(&engine, &workstream, "@worker-2 Do part two.").await;
    let answer = messages.last().unwrap();
    assert_eq!((answer["from"].as_str(), answer["main"].as_bool(), answer["body"].as_str()), (Some("worker-2"), Some(true), Some("Did part two.")));
    assert_eq!(verdicts(&messages, &answer["runId"], "worker-2"), ["pass"]);

    // With one round of QA, a result QA fails goes back to the orchestrator as it is.
    ask(&engine, "settings.set", json!({"qaRounds": 1})).await;
    let messages = request(&engine, &workstream, "Ship the feature").await;
    assert_eq!(verdicts(&messages, &messages.last().unwrap()["runId"], "worker-1"), ["fail"]);
    assert_eq!(messages.last().unwrap()["body"], "All done: both parts are verified.");

    // A worker who tells QA that the task itself has to change goes straight back to the orchestrator.
    ask(&engine, "settings.set", json!({"qaRounds": 5})).await;
    let messages = request(&engine, &workstream, "Ship part three").await;
    let run = &messages.last().unwrap()["runId"];
    assert_eq!(verdicts(&messages, run, "worker-1"), ["fail"]);
    let reports: Vec<&Value> = messages.iter().filter(|message| message["runId"] == *run && message["kind"] == "report").collect();
    assert_eq!(
        reports.iter().map(|report| (report["to"][0].as_str().unwrap(), report["body"].as_str().unwrap())).collect::<Vec<_>>(),
        [("qa", "Did part three."), ("orchestrator", "BLOCKED: the task has to change before this can pass."),]
    );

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
    assert_eq!(ask(&engine, "snapshot", json!({})).await["workstreams"][0]["working"], false);
    for _ in 0..40 {
        if !alive(process) {
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert!(!alive(process), "the stopped turn's CLI is still running");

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
