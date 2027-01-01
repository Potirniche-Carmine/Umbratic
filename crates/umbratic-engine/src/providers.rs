//! The CLIs: finding them on this computer, installing and updating them, and running one headless turn of each.
//!
//! Each CLI keeps its own harness: its tools, its sandbox, its saved sessions. A turn here is one run of
//! `claude -p`, `codex exec`, `agy -p`, `grok -p` or `opencode run` that continues the agent's session, so the CLI's
//! prompt cache is reused. Installing is the maker's own installer and updating the CLI's own `update`: Umbratic
//! downloads nothing itself.

mod acp;
mod browser;
mod cli;
mod commands;
mod events;
pub mod extensions;
mod limits;
mod rules;
mod run;

pub use browser::{
    browser_in_effect, browser_program, chromium_in, download_chromium, ensure_claude_mcp_config, installed_browsers, playwright_browsers,
    playwright_mcp_command, McpCommand, BROWSER_MCP_NAME, CHROMIUM_MEGABYTES,
};
pub(crate) use cli::limit_notice;
pub use cli::{
    agent_name, context_window_for, goal, is_auth_error, is_burst_rate_limit, later, sign_in_arguments, strip_ansi, takes_system, tells_limits, usage_limit,
    version_in,
};
pub use events::{Did, Heard, Seen, TurnUsage, STEP_PICTURES, STEP_PICTURE_BYTES};
pub use limits::{account, newest};
pub use rules::{AllowRule, Asked};
pub use run::{
    bridge_binary, command_line, compact, detect, home, install, run, sign_out, signed_in, start_process, stop_all, stop_left, update, BridgeEnv, CompactReply,
    ComputerEnv, GitOutput, Paths, Process, Replies, Reply, Steering, Turn, Written, COMPUTER_MCP_NAME, UMBRATIC_MCP_NAME,
};

pub(crate) use cli::{act_of, cli, clip, clip_end, gist, hands_out_work, named_act, visible, whole};
pub(crate) use events::{additive_usage, picture_path, pictures_in, remember_tasks, remembered_tasks, todos, u64_of, Doing, Progress};
pub(crate) use rules::{acp_allow_rule, given, may_show, text_of};
pub(crate) use run::{
    contains_bytes, encode_image, plain_command, plain_std_command, read_stderr_tail, trim_ascii_bytes, Running, MAX_STEP_BATCH, STDOUT_BUF_BYTES,
};

#[cfg(test)]
use browser::{browser_command, browsers_on, download_failure, download_percent, playwright_browsers_on, CHROMIUM_FOLDER, PLAYWRIGHT_MCP};
#[cfg(test)]
use cli::seconds_of;
#[cfg(test)]
use cli::{cut, reinstalls};
#[cfg(test)]
use events::{codex_rollout, codex_usage, read, waiting_for, BackgroundTask, BgKind, OUTPUT, TEXT_STEP_CAP};
#[cfg(test)]
use limits::{
    agy_models, antigravity_limits, claude_account, claude_limits, claude_models, claude_usage, codex_account, codex_limits, codex_models, grok_account,
    grok_limits, grok_models, grok_told, opencode_allowed, opencode_connections, opencode_listed, opencode_model, opencode_own, opencode_v1_said, plan_name,
};
#[cfg(test)]
use rules::answered_by_access;
#[cfg(test)]
use run::{
    acp_launch, arguments, check_antigravity_version_str, codex_hook, grok_config, is_retryable_acp_startup_error, opencode_config, sandbox_starts, toml_escape,
};

#[cfg(test)]
pub(crate) mod tests {
    use std::collections::HashMap;
    use std::path::{Path, PathBuf};
    use std::time::Duration;

    use super::*;
    use crate::model::{Access, Account, AskOption, AskQuestion, Browser, Limit, MessageImage, Model, ProviderId, StepAct, StepKind, DEFAULT};
    use serde_json::{json, Value};
    use tokio::sync::{mpsc, oneshot};

    fn feed(provider: ProviderId, lines: &[Value]) -> (Progress, Vec<String>) {
        let mut progress = Progress::default();
        let notes = lines.iter().filter_map(|line| read(provider, line, &mut progress)).collect();
        (progress, notes)
    }

    /// The steps a stream leaves in the agent's log, as `run` tells them for a turn in `/work`: kind, body, detail.
    fn steps(provider: ProviderId, lines: &[Value]) -> Vec<(StepKind, String, Option<String>)> {
        let mut progress = Progress { folder: PathBuf::from("/work"), ..Progress::default() };
        let mut told = Vec::new();
        for line in lines {
            read(provider, line, &mut progress);
            told.extend(progress.ready());
        }
        told.extend(progress.rest());
        told.into_iter().map(|did| (did.kind, did.body, did.detail)).collect()
    }

    /// The result of the call `id` came: its step goes in `did` with the pictures it holds. False for a call whose
    /// step is not waiting.
    fn looked(provider: ProviderId, lines: &[Value]) -> Vec<(StepKind, String, Vec<Seen>)> {
        let mut progress = Progress { folder: PathBuf::from("/work"), ..Progress::default() };
        let mut told = Vec::new();
        for line in lines {
            read(provider, line, &mut progress);
            told.extend(progress.ready());
        }
        told.extend(progress.rest());
        told.into_iter().map(|did| (did.kind, did.body, did.seen)).collect()
    }

    /// What an agent wrote just before it asks the person its questions is what it says to them: told as a message of
    /// its own, before each question it asks, and not kept as a step. Its sub-agents' words stay steps.
    #[test]
    fn words_before_a_question_are_told_as_a_message() {
        let said = |text: &str, tool: &str, within: Option<&str>| {
            let content = vec![json!({"type": "text", "text": text}), json!({"type": "tool_use", "id": format!("{text}-q"), "name": tool, "input": {}})];
            json!({"type": "assistant", "parent_tool_use_id": within, "message": {"content": content}})
        };
        let mut progress = Progress { folder: PathBuf::from("/work"), ..Progress::default() };
        let (mut statuses, mut steps) = (Vec::new(), Vec::new());
        for line in [
            said("Let me look.", "Read", None),
            said("Two ways to go. Which one?", "AskUserQuestion", None),
            said("And one more thing.", "AskUserQuestion", None),
            said("The sub-agent asks.", "AskUserQuestion", Some("toolu_task")),
            json!({"type": "result", "subtype": "success", "is_error": false, "result": "Done: it uses SQLite."}),
        ] {
            read(ProviderId::Claude, &line, &mut progress);
            statuses.extend(progress.status());
            steps.extend(progress.ready());
        }
        steps.extend(progress.rest());
        assert_eq!(statuses, ["Two ways to go. Which one?", "And one more thing."]);
        let texts: Vec<&str> = steps.iter().filter(|did| did.kind == StepKind::Text).map(|did| did.body.as_str()).collect();
        assert_eq!(texts, ["Let me look.", "The sub-agent asks."]);
        assert!(progress.untold("Done: it uses SQLite."));
        assert!(!progress.untold("And one more thing."));
    }

    /// What an agent wrote just before it handed out or collected work is its status: told once a turn, as a message of
    /// its own, and not kept as a step. Words before any other tool stay steps; a reply that says the status again is
    /// told no more.
    #[test]
    fn words_before_handing_out_work_are_told_once() {
        let said = |text: &str, tools: &[&str]| {
            let mut content = vec![json!({"type": "text", "text": text})];
            content.extend(tools.iter().enumerate().map(|(n, name)| json!({"type": "tool_use", "id": format!("{text}-{n}"), "name": name, "input": {}})));
            json!({"type": "assistant", "parent_tool_use_id": null, "message": {"content": content}})
        };
        let mut progress = Progress { folder: PathBuf::from("/work"), ..Progress::default() };
        let (mut statuses, mut steps) = (Vec::new(), Vec::new());
        for line in [
            said("Let me look.", &["Read"]),
            said("Tasks 1 and 2 are back. Starting 3 and 4.", &["mcp__umbratic__finish_task", "mcp__umbratic__start_task", "mcp__umbratic__start_task"]),
            said("And one more.", &["mcp__umbratic__start_task"]),
            json!({"type": "result", "subtype": "success", "is_error": false, "result": "NOTHING"}),
        ] {
            read(ProviderId::Claude, &line, &mut progress);
            statuses.extend(progress.status());
            steps.extend(progress.ready());
        }
        steps.extend(progress.rest());
        assert_eq!(statuses, ["Tasks 1 and 2 are back. Starting 3 and 4."]);
        let texts: Vec<&str> = steps.iter().filter(|did| did.kind == StepKind::Text).map(|did| did.body.as_str()).collect();
        assert_eq!(texts, ["Let me look.", "And one more."]);
        assert!(progress.untold("NOTHING"));

        // Codex gives what it wrote last as its answer, the status among it.
        let (mut progress, _) = feed(
            ProviderId::Codex,
            &[
                json!({"type": "item.completed", "item": {"id": "item_1", "type": "agent_message", "text": "Starting the docs task."}}),
                json!({"type": "item.started", "item": {"id": "item_2", "type": "mcp_tool_call", "server": "umbratic", "tool": "start_task"}}),
                json!({"type": "item.completed", "item": {"id": "item_2", "type": "mcp_tool_call", "server": "umbratic", "tool": "start_task"}}),
            ],
        );
        assert_eq!(progress.status().as_deref(), Some("Starting the docs task."));
        assert!(!progress.untold(progress.text.as_deref().unwrap_or_default()));

        for name in ["start_task", "mcp__umbratic__finish_task", "umbratic_stop_task", "MCP Tool umbratic/message_task", "mcp__umbratic__umbratic_spawn_agents"]
        {
            assert!(hands_out_work(name), "{name}");
        }
        for name in ["update_notes", "Read", "restart_task", "umbratic_list_providers"] {
            assert!(!hands_out_work(name), "{name}");
        }
    }

    /// The 64×48 PNG, red on the left and blue on the right, the captured turns below were asked to look at.
    const PNG: &str = "iVBORw0KGgoAAAANSUhEUgAAAEAAAAAwCAIAAAAuKetIAAAARElEQVR4nO3PsQkAAAzDsPz/dHpFliLwbFCaTBvvu94DAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAPAIcsQ30poJQpA8AAAAASUVORK5CYII=";

    fn png() -> Seen {
        Seen::Bytes { data: crate::store::decode_base64(PNG).unwrap(), media_type: "image/png".to_owned() }
    }

    /// Claude Code 2.1.339 (`-p --output-format stream-json --verbose`, Haiku) reading a picture with Read, and taking
    /// a screenshot with the Playwright MCP server Umbratic gives agents, trimmed.
    #[test]
    fn claude_steps_keep_the_pictures_they_looked_at() {
        let told = looked(
            ProviderId::Claude,
            &[
                json!({"type": "assistant", "parent_tool_use_id": null, "message": {"content": [
                    {"type": "tool_use", "id": "toolu_01M57", "name": "Read", "input": {"file_path": "/work/red-blue.png"}}]}}),
                json!({"type": "user", "parent_tool_use_id": null, "message": {"role": "user", "content": [
                    {"tool_use_id": "toolu_01M57", "type": "tool_result", "content": [
                        {"type": "image", "source": {"type": "base64", "data": PNG, "media_type": "image/png"}}]}]},
                    "tool_use_result": {"type": "image", "file": {"base64": PNG, "type": "image/png", "originalSize": 125}}}),
                json!({"type": "assistant", "parent_tool_use_id": null, "message": {"content": [
                    {"type": "tool_use", "id": "toolu_01VVd", "name": "mcp__umbratic_browser__browser_take_screenshot", "input": {"scale": "css"}}]}}),
                json!({"type": "user", "parent_tool_use_id": null, "message": {"role": "user", "content": [
                    {"tool_use_id": "toolu_01VVd", "type": "tool_result", "content": [
                        {"type": "text", "text": "### Result\n- [Screenshot of viewport](.playwright-mcp/page-2026-12-16T19-12-16-217Z.png)"},
                        {"type": "image", "source": {"type": "base64", "media_type": "image/png", "data": PNG}}]}]}}),
                json!({"type": "assistant", "parent_tool_use_id": null, "message": {"content": [
                    {"type": "tool_use", "id": "toolu_3", "name": "Read", "input": {"file_path": "/work/a.rs"}}]}}),
                json!({"type": "result", "subtype": "success", "is_error": false, "result": "Red on the left, blue on the right."}),
            ],
        );
        assert_eq!(
            told,
            [
                (StepKind::Tool, "Reading red-blue.png".to_owned(), vec![png()]),
                (StepKind::Tool, "Using mcp__umbratic_browser__browser_take_screenshot".to_owned(), vec![png()]),
                (StepKind::Tool, "Reading a.rs".to_owned(), vec![]),
            ]
        );
    }

    /// A step that waits for its result is told when the result comes, and one whose result never came when the turn
    /// ends. Only a read of a picture and another server's MCP tool wait: Umbratic's own may take a long while.
    #[test]
    fn only_a_step_that_may_show_a_picture_waits_for_its_result() {
        let call = |id: &str, name: &str, input: Value| json!({"type": "assistant", "parent_tool_use_id": null, "message": {"content": [{"type": "tool_use", "id": id, "name": name, "input": input}]}});
        let mut progress = Progress { folder: PathBuf::from("/work"), ..Progress::default() };
        read(ProviderId::Claude, &call("t1", "Read", json!({"file_path": "/work/a.rs"})), &mut progress);
        read(ProviderId::Claude, &call("t2", "mcp__umbratic__umbratic_send", json!({})), &mut progress);
        assert_eq!(progress.ready().len(), 2);
        read(ProviderId::Claude, &call("t3", "Read", json!({"file_path": "/work/shot.JPG"})), &mut progress);
        read(ProviderId::Claude, &call("t4", "mcp__playwright__browser_snapshot", json!({})), &mut progress);
        assert!(progress.ready().is_empty());
        assert_eq!(progress.rest().len(), 2);
    }

    /// Codex 0.178.0 (`exec --json`) taking a screenshot with the Playwright MCP server, trimmed. Its `view_image`
    /// is a `tool_call` item that names neither the file nor holds the picture, so there is nothing to show of it.
    #[test]
    fn codex_mcp_pictures_are_kept() {
        let told = looked(
            ProviderId::Codex,
            &[
                json!({"type": "item.started", "item": {"id": "item_2", "type": "tool_call", "tool": "view_image"}}),
                json!({"type": "item.completed", "item": {"id": "item_2", "type": "tool_call", "tool": "view_image"}}),
                json!({"type": "item.completed", "item": {"id": "item_4", "type": "mcp_tool_call", "server": "umbratic_browser",
                    "tool": "browser_take_screenshot", "arguments": {"scale": "css"}, "result": {"content": [
                        {"type": "text", "text": "### Result\n- [Screenshot of viewport](.playwright-mcp/page.png)"},
                        {"type": "image", "data": PNG, "mimeType": "image/png"}], "structured_content": null}, "error": null, "status": "completed"}}),
            ],
        );
        assert_eq!(told, [(StepKind::Tool, "Using browser_take_screenshot".to_owned(), vec![png()])]);
    }

    #[test]
    fn retryable_acp_startup_error_classifier() {
        assert!(is_retryable_acp_startup_error("failed to construct executor: plan model not specified; you must specify a valid model"));
        assert!(is_retryable_acp_startup_error("Antigravity model catalog unavailable on startup."));
        assert!(is_retryable_acp_startup_error("Post \"https://example.com\": net/http: TLS handshake timeout"));
        assert!(is_retryable_acp_startup_error("Antigravity closed before answering."));
        assert!(is_retryable_acp_startup_error("Antigravity closed before finishing its turn."));
        assert!(!is_retryable_acp_startup_error("Antigravity ended its turn without an answer."));
        assert!(!is_retryable_acp_startup_error("permission denied"));
    }

    #[test]
    fn antigravity_acp_requires_minimum_version() {
        assert!(check_antigravity_version_str(Some("agy version 1.4.12")).is_err());
        assert!(check_antigravity_version_str(Some("agy 1.4.0")).is_err());
        assert!(check_antigravity_version_str(Some("agy 1.5.0")).is_ok());
        assert!(check_antigravity_version_str(Some("agy version 1.5.25-4542227695927296")).is_ok());
        assert!(check_antigravity_version_str(None).is_ok());
    }

    /// A turn keeps at most `STEP_PICTURES` pictures, and none too large to keep.
    #[test]
    fn a_turn_keeps_a_few_pictures_of_modest_size() {
        let big = "A".repeat(STEP_PICTURE_BYTES / 3 * 4 + 8);
        let shot = |id: usize, data: &str| {
            json!({"type": "item.completed", "item": {"id": format!("item_{id}"), "type": "mcp_tool_call", "server": "s", "tool": "shot",
                "arguments": {}, "result": {"content": [{"type": "image", "data": data, "mimeType": "image/png"}]}, "status": "completed"}})
        };
        let mut lines = vec![shot(0, &big)];
        lines.extend((1..=STEP_PICTURES + 2).map(|id| shot(id, PNG)));
        let told = looked(ProviderId::Codex, &lines);
        assert!(told[0].2.is_empty());
        assert_eq!(told.iter().map(|(_, _, seen)| seen.len()).sum::<usize>(), STEP_PICTURES);
        assert!(told.last().unwrap().2.is_empty());
        // Something that only says it is a picture is none.
        assert!(pictures_in(&json!([{"type": "image", "data": PNG, "mimeType": "text/plain"}, {"type": "file", "url": "https://x/y.png"}])).is_empty());
    }

    #[test]
    fn live_notes_say_only_the_kind_of_work() {
        assert_eq!(gist("Thinking".to_owned()), "Thinking");
        assert_eq!(gist("Writing".to_owned()), "Writing");
        assert_eq!(gist("Running rg -n TODO".to_owned()), "Working");
        assert_eq!(gist("Using read_file".to_owned()), "Working");
    }

    /// An answer is the reply and no step of the log, however long it is: a long one is kept cut short as a step.
    #[test]
    fn a_long_answer_is_no_step() {
        let long = format!("@You Here is the report.\n\n{}", "A line of the report. ".repeat(600));
        assert!(long.chars().count() > TEXT_STEP_CAP);
        let wrote = |text: &str| json!({"type": "assistant", "parent_tool_use_id": null, "message": {"content": [{"type": "text", "text": text}]}});
        let told = steps(
            ProviderId::Claude,
            &[
                wrote("@You Looking into it."),
                json!({"type": "assistant", "parent_tool_use_id": null, "message": {"content": [{"type": "tool_use", "id": "toolu_1", "name": "Read", "input": {"file_path": "/work/a.rs"}}]}}),
                wrote(&long),
                json!({"type": "result", "subtype": "success", "is_error": false, "result": long.trim(), "session_id": "s-1"}),
            ],
        );
        let kinds: Vec<(StepKind, &str)> = told.iter().map(|(kind, body, _)| (*kind, body.as_str())).collect();
        assert_eq!(kinds, [(StepKind::Text, "@You Looking into it."), (StepKind::Tool, "Reading a.rs")]);
        // An ellipsis the agent wrote itself is its own: the step stays, though the answer starts the same way.
        let told = steps(
            ProviderId::Claude,
            &[
                wrote("Checking the parser…"),
                json!({"type": "assistant", "parent_tool_use_id": null, "message": {"content": [{"type": "tool_use", "id": "toolu_1", "name": "Read", "input": {"file_path": "/work/a.rs"}}]}}),
                wrote("Checking the parser found nothing."),
                json!({"type": "result", "subtype": "success", "is_error": false, "result": "Checking the parser found nothing.", "session_id": "s-1"}),
            ],
        );
        assert_eq!(told[0], (StepKind::Text, "Checking the parser…".to_owned(), None));
    }

    /// What Claude Code's own sub-agent does is kept under the Task call that started it: its tools, what its commands
    /// printed and what it wrote, even what reads like the answer. Its usage is not the agent's.
    #[test]
    fn claude_sub_agent_steps_are_kept_under_their_call() {
        let lines = [
            json!({"type": "assistant", "parent_tool_use_id": null, "message": {"usage": {"input_tokens": 100}, "content": [
                {"type": "tool_use", "id": "toolu_task", "name": "Task", "input": {"description": "Find the tests", "prompt": "Find the tests.", "subagent_type": "Explore"}}]}}),
            json!({"type": "assistant", "parent_tool_use_id": "toolu_task", "message": {"usage": {"input_tokens": 90000}, "content": [
                {"type": "tool_use", "id": "toolu_sub_1", "name": "Grep", "input": {"pattern": "describe\\("}}]}}),
            json!({"type": "assistant", "parent_tool_use_id": "toolu_task", "message": {"content": [
                {"type": "tool_use", "id": "toolu_sub_2", "name": "Bash", "input": {"command": "ls tests"}}]}}),
            json!({"type": "user", "parent_tool_use_id": "toolu_task", "message": {"content": [
                {"tool_use_id": "toolu_sub_2", "type": "tool_result", "content": "app.test.ts\n"}]}}),
            json!({"type": "assistant", "parent_tool_use_id": "toolu_task", "message": {"content": [{"type": "text", "text": "The tests are in tests/."}]}}),
            json!({"type": "user", "parent_tool_use_id": null, "message": {"content": [
                {"tool_use_id": "toolu_task", "type": "tool_result", "content": [{"type": "text", "text": "The tests are in tests/."}]}]}}),
            json!({"type": "assistant", "parent_tool_use_id": null, "message": {"content": [{"type": "text", "text": "The tests are in tests/."}]}}),
            json!({"type": "result", "subtype": "success", "is_error": false, "result": "The tests are in tests/.", "session_id": "s-1"}),
        ];
        let mut progress = Progress { folder: PathBuf::from("/work"), ..Progress::default() };
        let mut told = Vec::new();
        for line in &lines {
            read(ProviderId::Claude, line, &mut progress);
            told.extend(progress.ready());
        }
        told.extend(progress.rest());
        let got: Vec<(StepKind, &str, Option<&str>, Option<&str>)> =
            told.iter().map(|did| (did.kind, did.body.as_str(), did.call.as_deref(), did.within.as_deref())).collect();
        assert_eq!(
            got,
            [
                (StepKind::Tool, "Find the tests", Some("toolu_task"), None),
                (StepKind::Tool, "Searching the folder", None, Some("toolu_task")),
                (StepKind::Tool, "Running ls tests", None, Some("toolu_task")),
                (StepKind::Output, "app.test.ts", None, Some("toolu_task")),
                // The sub-agent's report is its own step; the agent's answer that says the same is the reply.
                (StepKind::Text, "The tests are in tests/.", None, Some("toolu_task")),
            ]
        );
        assert_eq!(told[1].detail.as_deref(), Some("describe\\("));
        // The sub-agent's context is not the agent's.
        assert_eq!(progress.last_usage.map(|usage| usage.context_tokens), Some(100));
    }

    /// Claude Code 2.1.339 as it wrote two short turns, trimmed: a sub-agent started in the background, whose report
    /// it writes itself, and one the agent waits for, whose report comes only with the notice that it has ended. The
    /// call is named by its description, and each sub-agent ends with a step that says so.
    #[test]
    fn claude_sub_agent_is_named_and_ends() {
        let background = [
            json!({"type": "assistant", "parent_tool_use_id": null, "message": {"content": [
                {"type": "tool_use", "id": "toolu_019B", "name": "Agent", "input": {"subagent_type": "general-purpose", "description": "Count lines in notes",
                    "model": "sonnet", "effort": "medium", "prompt": "Use the Bash tool to run `wc -l notes.txt`. Report back only the number of lines."}}]}}),
            json!({"type": "system", "subtype": "task_started", "task_id": "a14f", "tool_use_id": "toolu_019B", "description": "Count lines in notes",
                "subagent_type": "general-purpose", "is_backgrounded": true, "prompt": "Use the Bash tool to run `wc -l notes.txt`."}),
            json!({"type": "user", "parent_tool_use_id": null, "message": {"content": [
                {"tool_use_id": "toolu_019B", "type": "tool_result", "content": [{"type": "text", "text": "Async agent launched successfully."}]}]}}),
            json!({"type": "assistant", "parent_tool_use_id": null, "message": {"content": [{"type": "text", "text": "I've started the sub-agent."}]}}),
            json!({"type": "assistant", "parent_tool_use_id": "toolu_019B", "message": {"content": [
                {"type": "tool_use", "id": "toolu_01Tf", "name": "Bash", "input": {"command": "wc -l notes.txt", "description": "Count lines in notes.txt"}}]}}),
            json!({"type": "system", "subtype": "task_progress", "task_id": "a14f", "tool_use_id": "toolu_019B", "description": "Running Count lines in notes.txt"}),
            json!({"type": "user", "parent_tool_use_id": "toolu_019B", "message": {"content": [
                {"tool_use_id": "toolu_01Tf", "type": "tool_result", "content": "       2 notes.txt"}]}}),
            json!({"type": "assistant", "parent_tool_use_id": "toolu_019B", "message": {"content": [{"type": "text", "text": "2"}]}}),
            json!({"type": "system", "subtype": "task_updated", "task_id": "a14f", "patch": {"status": "completed"}}),
            json!({"type": "system", "subtype": "task_notification", "task_id": "a14f", "tool_use_id": "toolu_019B", "status": "completed",
                "summary": "2", "summary_is_report": true}),
            json!({"type": "result", "subtype": "success", "is_error": false, "result": "I've started the sub-agent.", "session_id": "s-1"}),
            json!({"type": "assistant", "parent_tool_use_id": null, "message": {"content": [{"type": "text", "text": "2"}]}}),
            json!({"type": "result", "subtype": "success", "is_error": false, "result": "2", "session_id": "s-1"}),
        ];
        let waited = [
            json!({"type": "assistant", "parent_tool_use_id": null, "message": {"content": [
                {"type": "tool_use", "id": "toolu_0176", "name": "Agent", "input": {"description": "Read the notes file", "prompt": "Read notes.txt and report its first word.",
                    "subagent_type": "general-purpose", "run_in_background": false}}]}}),
            json!({"type": "system", "subtype": "task_started", "task_id": "aaca", "tool_use_id": "toolu_0176", "is_backgrounded": false}),
            json!({"type": "user", "parent_tool_use_id": "toolu_0176", "message": {"content": [{"type": "text", "text": "Read notes.txt and report its first word."}]}}),
            json!({"type": "assistant", "parent_tool_use_id": "toolu_0176", "message": {"content": [
                {"type": "tool_use", "id": "toolu_riBa", "name": "Read", "input": {"file_path": "/work/notes.txt"}}]}}),
            json!({"type": "user", "parent_tool_use_id": "toolu_0176", "message": {"content": [
                {"tool_use_id": "toolu_riBa", "type": "tool_result", "content": "1\talpha\n2\tbeta\n"}]}}),
            json!({"type": "system", "subtype": "task_notification", "task_id": "aaca", "tool_use_id": "toolu_0176", "status": "completed", "summary": "alpha"}),
            json!({"type": "user", "parent_tool_use_id": null, "message": {"content": [
                {"tool_use_id": "toolu_0176", "type": "tool_result", "content": [{"type": "text", "text": "[Subagent hand-back] alpha"}]}]}}),
            json!({"type": "assistant", "parent_tool_use_id": null, "message": {"content": [{"type": "text", "text": "alpha"}]}}),
            json!({"type": "result", "subtype": "success", "is_error": false, "result": "alpha", "session_id": "s-2"}),
        ];
        let told = |lines: &[Value]| {
            let mut progress = Progress { folder: PathBuf::from("/work"), ..Progress::default() };
            let mut told = Vec::new();
            for line in lines {
                read(ProviderId::Claude, line, &mut progress);
                told.extend(progress.ready());
            }
            told.extend(progress.rest());
            told.into_iter().map(|did| (did.kind, did.body, did.act, did.call, did.within)).collect::<Vec<_>>()
        };
        let (call, on) = (|id: &str| Some(id.to_owned()), |id: &str| Some(id.to_owned()));
        assert_eq!(
            told(&background),
            [
                (StepKind::Tool, "Count lines in notes".to_owned(), Some(StepAct::Agent), call("toolu_019B"), None),
                (StepKind::Text, "I've started the sub-agent.".to_owned(), None, None, None),
                (StepKind::Tool, "Count lines in notes.txt".to_owned(), Some(StepAct::Run), None, on("toolu_019B")),
                (StepKind::Output, "       2 notes.txt".to_owned(), None, None, on("toolu_019B")),
                (StepKind::Text, "2".to_owned(), None, None, on("toolu_019B")),
                (StepKind::Tool, "Sub-agent finished".to_owned(), Some(StepAct::AgentDone), None, on("toolu_019B")),
            ]
        );
        assert_eq!(
            told(&waited),
            [
                (StepKind::Tool, "Read the notes file".to_owned(), Some(StepAct::Agent), call("toolu_0176"), None),
                (StepKind::Tool, "Reading notes.txt".to_owned(), Some(StepAct::Read), None, on("toolu_0176")),
                // What it handed back is told only with the notice: it is kept as its last words.
                (StepKind::Text, "alpha".to_owned(), None, None, on("toolu_0176")),
                (StepKind::Tool, "Sub-agent finished".to_owned(), Some(StepAct::AgentDone), None, on("toolu_0176")),
            ]
        );
    }

    /// What a stream says the agent is doing, as `run` tells it: in a few words, once each time it changes.
    fn told_notes(progress: &mut Progress, lines: &[Value]) -> Vec<String> {
        told_notes_of(ProviderId::Claude, progress, lines)
    }

    fn told_notes_of(provider: ProviderId, progress: &mut Progress, lines: &[Value]) -> Vec<String> {
        let mut notes: Vec<String> = Vec::new();
        for line in lines {
            if let Some(note) = read(provider, line, progress).map(gist) {
                if notes.last() != Some(&note) {
                    notes.push(note);
                }
            }
        }
        notes
    }

    /// The steps a stream tells, as `run` tells them: kind, body, detail, act, call, within.
    type ToldStep = (StepKind, String, Option<String>, Option<StepAct>, Option<String>, Option<String>);

    fn told_steps(progress: &mut Progress, lines: &[Value]) -> Vec<ToldStep> {
        told_steps_of(ProviderId::Claude, progress, lines)
    }

    fn told_steps_of(provider: ProviderId, progress: &mut Progress, lines: &[Value]) -> Vec<ToldStep> {
        let mut told = Vec::new();
        for line in lines {
            read(provider, line, progress);
            told.extend(progress.ready());
        }
        told.extend(progress.rest());
        told.into_iter().map(|did| (did.kind, did.body, did.detail, did.act, did.call, did.within)).collect()
    }

    /// Claude Code 2.1.339 as it wrote a short turn, trimmed: it starts a command in the background, says it waits,
    /// answers, and stays at work; when the command ends, it reads the output and answers again. While it only
    /// waits it says what for, and the command's output and end go under the call that started it.
    #[test]
    fn claude_background_command_is_waited_for() {
        let dir = tempfile::tempdir().unwrap();
        let output = dir.path().join("b1.output");
        std::fs::write(&output, "done\n\n[exited with code 0]\n").unwrap();
        let output = output.display().to_string();
        let lines = [
            json!({"type": "system", "subtype": "init", "session_id": "s-1"}),
            json!({"type": "assistant", "parent_tool_use_id": null, "message": {"content": [{"type": "tool_use", "id": "toolu_016g", "name": "Bash",
                "input": {"command": "sleep 20; echo done", "description": "Sleep then say done", "run_in_background": true}}]}}),
            json!({"type": "system", "subtype": "background_tasks_changed", "tasks": [
                {"task_id": "b1", "task_type": "local_bash", "description": "Sleep then say done", "start_time": 1797449697542_u64}]}),
            json!({"type": "system", "subtype": "task_started", "task_id": "b1", "tool_use_id": "toolu_016g", "description": "Sleep then say done",
                "is_backgrounded": true, "task_type": "local_bash"}),
            json!({"type": "user", "parent_tool_use_id": null, "message": {"content": [{"tool_use_id": "toolu_016g", "type": "tool_result",
                "content": format!("Command running in background with ID: b1. Output is being written to: {output}. You will be notified when it completes."),
                "is_error": false}]}, "tool_use_result": {"backgroundTaskId": "b1", "backgroundOutputPath": output}}),
            json!({"type": "system", "subtype": "thinking_tokens", "estimated_tokens": 50}),
            json!({"type": "assistant", "parent_tool_use_id": null, "message": {"content": [{"type": "thinking", "thinking": ""}]}}),
            json!({"type": "assistant", "parent_tool_use_id": null, "message": {"content": [{"type": "text",
                "text": "The background command is running. I'm waiting for its completion notification before reporting the output."}]}}),
            json!({"type": "result", "subtype": "success", "is_error": false, "session_id": "s-1",
                "result": "The background command is running. I'm waiting for its completion notification before reporting the output."}),
            json!({"type": "system", "subtype": "task_updated", "task_id": "b1", "patch": {"status": "completed"}}),
            json!({"type": "system", "subtype": "task_notification", "task_id": "b1", "tool_use_id": "toolu_016g", "status": "completed",
                "output_file": output, "summary": "Background command \"Sleep then say done\" completed (exit code 0)", "duration_ms": 20059}),
            json!({"type": "system", "subtype": "background_tasks_changed", "tasks": []}),
            json!({"type": "system", "subtype": "init", "session_id": "s-1"}),
            json!({"type": "system", "subtype": "thinking_tokens", "estimated_tokens": 50}),
            json!({"type": "assistant", "parent_tool_use_id": null, "message": {"content": [{"type": "tool_use", "id": "toolu_01Dx", "name": "Read",
                "input": {"file_path": output}}]}}),
            json!({"type": "user", "parent_tool_use_id": null, "message": {"content": [{"tool_use_id": "toolu_01Dx", "type": "tool_result",
                "content": "1\tdone\n2\t\n3\t[exited with code 0]\n4\t"}]}}),
            json!({"type": "assistant", "parent_tool_use_id": null, "message": {"content": [{"type": "text",
                "text": "The background command finished with exit code 0 and printed \"done\"."}]}}),
            json!({"type": "result", "subtype": "success", "is_error": false, "session_id": "s-1",
                "result": "The background command finished with exit code 0 and printed \"done\"."}),
        ];
        assert_eq!(
            told_notes(&mut Progress::default(), &lines),
            ["Working", "Thinking", "Waiting for: Sleep then say done", "Working", "Thinking", "Working", "Writing"]
        );
        let call = Some("toolu_016g".to_owned());
        let steps = told_steps(&mut Progress { folder: PathBuf::from("/work"), ..Progress::default() }, &lines);
        assert_eq!(
            steps[..3],
            [
                // What it answered at once is no output of the command's: that comes when it ends.
                (StepKind::Tool, "Sleep then say done".to_owned(), Some("sleep 20; echo done".to_owned()), Some(StepAct::Run), call.clone(), None),
                (StepKind::Output, "done\n\n[exited with code 0]".to_owned(), None, None, None, call.clone()),
                (StepKind::Tool, "Command finished".to_owned(), None, Some(StepAct::AgentDone), None, call),
            ]
        );
        assert_eq!(steps[3].1, "Reading b1.output");
        assert_eq!(steps.len(), 4);
    }

    /// Claude Code 2.1.339, trimmed: two commands in the background, one that fails and one it stops, beside a command
    /// it waits for, which is told as started and ended too. Each command in the background ends under its call, as
    /// its status says; the one it waited for ends with its call.
    #[test]
    fn claude_background_command_fails_or_is_stopped() {
        let lines = [
            json!({"type": "assistant", "parent_tool_use_id": null, "message": {"content": [{"type": "tool_use", "id": "toolu_asqP", "name": "Bash",
                "input": {"command": "sleep 3; echo oops; exit 3", "description": "Fail after a moment", "run_in_background": true}}]}}),
            json!({"type": "assistant", "parent_tool_use_id": null, "message": {"content": [{"type": "tool_use", "id": "toolu_F5hq", "name": "Bash",
                "input": {"command": "sleep 120", "description": "Long sleep", "run_in_background": true}}]}}),
            json!({"type": "system", "subtype": "task_started", "task_id": "b8", "tool_use_id": "toolu_asqP", "is_backgrounded": true, "task_type": "local_bash"}),
            json!({"type": "system", "subtype": "task_started", "task_id": "bh", "tool_use_id": "toolu_F5hq", "is_backgrounded": true, "task_type": "local_bash"}),
            json!({"type": "assistant", "parent_tool_use_id": null, "message": {"content": [{"type": "tool_use", "id": "toolu_HdV4", "name": "Bash",
                "input": {"command": "sleep 6", "description": "Wait about six seconds"}}]}}),
            json!({"type": "system", "subtype": "task_notification", "task_id": "b8", "tool_use_id": "toolu_asqP", "status": "failed",
                "output_file": "/nowhere/b8.output", "summary": "Background command \"Fail after a moment\" failed with exit code 3"}),
            json!({"type": "system", "subtype": "task_started", "task_id": "bo", "tool_use_id": "toolu_HdV4", "description": "Wait about six seconds",
                "is_backgrounded": false, "task_type": "local_bash"}),
            json!({"type": "system", "subtype": "task_notification", "task_id": "bo", "tool_use_id": "toolu_HdV4", "status": "completed",
                "output_file": "", "summary": "Wait about six seconds"}),
            json!({"type": "user", "parent_tool_use_id": null, "message": {"content": [{"tool_use_id": "toolu_HdV4", "type": "tool_result",
                "content": "(Bash completed with no output)"}]}}),
            json!({"type": "assistant", "parent_tool_use_id": null, "message": {"content": [{"type": "tool_use", "id": "toolu_6rh4", "name": "TaskStop",
                "input": {"task_id": "bh"}}]}}),
            json!({"type": "system", "subtype": "task_notification", "task_id": "bh", "tool_use_id": "toolu_F5hq", "status": "stopped",
                "output_file": "/nowhere/bh.output", "summary": "Long sleep"}),
        ];
        let (failed, stopped) = (Some("toolu_asqP".to_owned()), Some("toolu_F5hq".to_owned()));
        let steps = told_steps(&mut Progress { folder: PathBuf::from("/work"), ..Progress::default() }, &lines);
        let ends: Vec<_> = steps.iter().filter(|step| step.3 == Some(StepAct::AgentDone)).map(|step| (step.1.as_str(), step.5.clone())).collect();
        assert_eq!(ends, [("Command failed", failed), ("Command stopped", stopped)]);
        // The command it waited for printed what its result says, and nothing more.
        assert!(steps.iter().all(|step| step.1 != "Wait about six seconds" || step.4.is_none()));
        assert_eq!(steps.iter().filter(|step| step.0 == StepKind::Text).count(), 0);
    }

    /// Claude Code 2.1.339, trimmed: a sub-agent in the background, which it does not wait for. Its answer comes only
    /// once the sub-agent has ended, so what it wrote says it waits; what the sub-agent does meanwhile does not change
    /// that.
    #[test]
    fn claude_waits_for_a_sub_agent() {
        let lines = [
            json!({"type": "assistant", "parent_tool_use_id": null, "message": {"content": [{"type": "tool_use", "id": "toolu_uR5h", "name": "Agent",
                "input": {"description": "Wait then say hi", "prompt": "Run `sleep 10; echo hi` and report what it printed.", "run_in_background": true}}]}}),
            json!({"type": "system", "subtype": "background_tasks_changed", "tasks": [
                {"task_id": "a1", "task_type": "local_agent", "subagent_type": "general-purpose", "description": "Wait then say hi"}]}),
            json!({"type": "system", "subtype": "task_started", "task_id": "a1", "tool_use_id": "toolu_uR5h", "is_backgrounded": true, "task_type": "local_agent"}),
            json!({"type": "user", "parent_tool_use_id": null, "message": {"content": [{"tool_use_id": "toolu_uR5h", "type": "tool_result",
                "content": [{"type": "text", "text": "Async agent launched successfully."}]}]}}),
            json!({"type": "assistant", "parent_tool_use_id": null, "message": {"content": [{"type": "text", "text": "I started the background agent."}]}}),
            json!({"type": "assistant", "parent_tool_use_id": "toolu_uR5h", "message": {"content": [{"type": "tool_use", "id": "toolu_s1", "name": "Bash",
                "input": {"command": "sleep 10; echo hi", "description": "Sleep then say hi"}}]}}),
            json!({"type": "system", "subtype": "task_progress", "task_id": "a1", "tool_use_id": "toolu_uR5h", "description": "Running Sleep then say hi"}),
            json!({"type": "user", "parent_tool_use_id": "toolu_uR5h", "message": {"content": [{"tool_use_id": "toolu_s1", "type": "tool_result", "content": "hi"}]}}),
            json!({"type": "assistant", "parent_tool_use_id": "toolu_uR5h", "message": {"content": [{"type": "text", "text": "It printed hi."}]}}),
            json!({"type": "system", "subtype": "task_notification", "task_id": "a1", "tool_use_id": "toolu_uR5h", "status": "completed",
                "summary": "It printed hi.", "summary_is_report": true}),
            json!({"type": "system", "subtype": "background_tasks_changed", "tasks": []}),
            json!({"type": "system", "subtype": "init", "session_id": "s-1"}),
            json!({"type": "assistant", "parent_tool_use_id": null, "message": {"content": [{"type": "text", "text": "The background agent finished: it printed hi."}]}}),
            json!({"type": "result", "subtype": "success", "is_error": false, "result": "I started the background agent.", "session_id": "s-1"}),
            json!({"type": "result", "subtype": "success", "is_error": false, "result": "The background agent finished: it printed hi.", "session_id": "s-1"}),
        ];
        assert_eq!(told_notes(&mut Progress::default(), &lines), ["Working", "Waiting for a sub-agent", "Working", "Writing"]);
    }

    /// What the agent waits for, by what runs in the background: one command by what it was called, else how many of
    /// each kind.
    #[test]
    fn waiting_for_what_runs_in_the_background() {
        let running = |kinds: &[(&str, &str)]| {
            waiting_for(
                &kinds
                    .iter()
                    .map(|(kind, called)| BackgroundTask { id: String::new(), kind: BgKind::of(kind), description: (*called).to_owned() })
                    .collect::<Vec<_>>(),
            )
        };
        let command = ("local_bash", "Watch GitHub until the release is published");
        let agent = ("local_agent", "Count words");
        assert_eq!(running(&[command]), "Waiting for: Watch GitHub until the release is published");
        assert_eq!(running(&[("local_bash", "")]), "Waiting for a background command");
        assert_eq!(running(&[command, command]), "Waiting for 2 background commands");
        assert_eq!(running(&[agent]), "Waiting for a sub-agent");
        assert_eq!(running(&[agent, agent, agent]), "Waiting for 3 sub-agents");
        assert_eq!(running(&[command, agent]), "Waiting for a background command and a sub-agent");
        assert_eq!(running(&[command, command, agent]), "Waiting for 2 background commands and a sub-agent");
        assert_eq!(running(&[("monitor", "Watch the log")]), "Waiting for a background task");
        assert_eq!(running(&[command, ("monitor", "Watch the log")]), "Waiting for 2 background tasks");
    }

    #[test]
    fn allow_rules_are_computed_from_raw_input_only() {
        let (to, _written) = mpsc::unbounded_channel::<String>();
        let claude = |tool: &str, display: &str, input: Value| {
            let ev = json!({"type": "control_request", "request_id": "r-1", "request": {"subtype": "can_use_tool", "tool_name": tool, "display_name": display, "input": input}});
            Asked::read(&ev, to.downgrade()).unwrap()
        };
        let codex = |tool: &str, input: Value| {
            let (tx, _rx) = oneshot::channel();
            Asked::by_codex(&json!({"tool_name": tool, "tool_input": input}), tx).unwrap()
        };

        // Shell commands match across CLIs by exact raw command text, never by display name.
        let c_bash = claude("Bash", "Anything the agent wrote", json!({"command": "git push"})).always.unwrap();
        let x_bash = codex("Bash", json!({"command": "git push"})).always.unwrap();
        let a_exec = acp_allow_rule("Antigravity", ("run_command", "execute"), &json!({"CommandLine": "git push"}), &[], ("Command", "git push")).unwrap();
        assert_eq!(c_bash.kind, "command");
        assert_eq!(c_bash.key, "git push");
        assert_eq!(c_bash.key, x_bash.key);
        assert_eq!(c_bash.key, a_exec.key);
        assert_eq!(c_bash.label(), "git push");
        assert!(c_bash.project);

        // Sandbox-escape flags and cwd change the command key.
        let unsandboxed = claude("Bash", "Bash", json!({"command": "git push", "dangerouslyDisableSandbox": true})).always.unwrap();
        let other_cwd = claude("Bash", "Bash", json!({"command": "git push", "cwd": "/other"})).always.unwrap();
        assert_ne!(unsandboxed.key, c_bash.key);
        assert_ne!(other_cwd.key, c_bash.key);

        // File tools key by exact raw tool + exact path.
        let write = claude("Write", "Write", json!({"file_path": "/work/hello.txt", "content": "hi"})).always.unwrap();
        assert_eq!(write.kind, "file");
        assert_eq!(write.key, "Write\0/work/hello.txt");
        assert_eq!(write.name, "Write hello.txt");
        assert_eq!(write.detail.as_deref(), Some("/work/hello.txt"));
        assert!(write.project);

        // MCP tools are tool-wide per provider, with readable tool name and server detail.
        let c_mcp = claude("mcp__notes__add", "mcp__notes__add", json!({"text": "a"})).always.unwrap();
        let c_mcp2 = claude("mcp__notes__add", "mcp__notes__add", json!({"text": "different"})).always.unwrap();
        let x_mcp = codex("mcp__notes__add", json!({"text": "a"})).always.unwrap();
        let a_mcp = acp_allow_rule(
            "Antigravity",
            ("call_mcp_tool", "other"),
            &json!({"ServerName": "notes", "ToolName": "add", "Arguments": {"text": "a"}}),
            &[],
            ("notes / add", "a"),
        )
        .unwrap();
        assert_eq!(c_mcp.kind, "tool");
        assert_eq!(c_mcp.key, c_mcp2.key);
        assert_ne!(c_mcp.key, x_mcp.key);
        assert_ne!(c_mcp.key, a_mcp.key);
        assert_eq!((c_mcp.name.as_str(), c_mcp.detail.as_deref()), ("add", Some("notes")));
        assert_eq!(c_mcp.label(), "add from notes");

        // None for AskUserQuestion, ExitPlanMode, apply_patch, other tools, empty keys, and cut-short questions.
        assert!(claude(
            "AskUserQuestion",
            "AskUserQuestion",
            json!({"questions": [{"question": "Q?", "header": "H", "options": [{"label": "A", "description": ""}]}]})
        )
        .always
        .is_none());
        assert!(claude("ExitPlanMode", "ExitPlanMode", json!({"plan": "Do it"})).always.is_none());
        assert!(codex("apply_patch", json!({"command": "*** Begin Patch"})).always.is_none());
        assert!(claude("WebFetch", "WebFetch", json!({"url": "https://example.com"})).always.is_none());
        assert!(claude("Bash", "Bash", json!({"command": "   "})).always.is_none());
        assert!(claude("Write", "Write", json!({"file_path": ""})).always.is_none());
        // Cut-short detail offers nothing.
        let long_cmd = "git push origin feature/very-long-branch-name";
        assert!(acp_allow_rule("Antigravity", ("run_command", "execute"), &json!({"CommandLine": long_cmd}), &[], ("Command", &cut(long_cmd, 15))).is_none());
        assert!(acp_allow_rule(
            "Antigravity",
            ("edit_file", "edit"),
            &json!({"path": "/work/very/long/path.rs"}),
            &["/work/very/long/path.rs".into()],
            ("Edit", &cut("/work/very/long/path.rs", 10))
        )
        .is_none());
    }

    /// "Writing" is said while words come, and no longer: thinking after them is thinking, and once the agent has
    /// answered with something in the background, it waits for that.
    #[test]
    fn claude_writing_ends_with_the_words() {
        let wrote = json!({"type": "assistant", "parent_tool_use_id": null, "message": {"content": [{"type": "text", "text": "Checking."}]}});
        let thinks = json!({"type": "system", "subtype": "thinking_tokens", "estimated_tokens": 50});
        let answered = json!({"type": "result", "subtype": "success", "is_error": false, "result": "Checking.", "session_id": "s-1"});
        let running =
            json!({"type": "system", "subtype": "background_tasks_changed", "tasks": [{"task_type": "local_bash", "description": "Poll the release"}]});
        assert_eq!(told_notes(&mut Progress::default(), &[wrote.clone(), thinks.clone()]), ["Writing", "Thinking"]);
        // Something starts in the background after its words: it waits once it has answered.
        assert_eq!(told_notes(&mut Progress::default(), &[wrote.clone(), running.clone(), answered]), ["Writing", "Waiting for: Poll the release"]);
        // With something in the background already, its words are whole when they come: it waits after them, until
        // it thinks again.
        assert_eq!(told_notes(&mut Progress::default(), &[running, wrote, thinks]), ["Waiting for: Poll the release", "Thinking"]);
    }

    /// Claude Code's lines are the ones version 2.1.337 writes; the others are the shapes in their makers' documentation
    /// and source.
    /// The tool steps a stream leaves in the log, as the line that sums them up reads them: body and act.
    fn acts(provider: ProviderId, progress: &mut Progress, lines: &[Value]) -> Vec<(String, StepAct)> {
        let mut told = Vec::new();
        for line in lines {
            read(provider, line, progress);
            told.extend(progress.ready());
        }
        told.extend(progress.rest());
        told.into_iter().filter_map(|did| Some((did.body, did.act?))).collect()
    }

    /// Each tool step says what kind of thing it did, from what its CLI calls the tool.
    /// What Claude Code asks its host is read as a question to the person, and answered on the line it reads.
    #[test]
    fn a_question_is_read_and_answered() {
        let (to, mut written) = mpsc::unbounded_channel::<String>();
        let ask = |id: &str, tool: &str, input: Value| json!({"type": "control_request", "request_id": id, "request": {"subtype": "can_use_tool", "tool_name": tool, "display_name": tool, "input": input, "description": "what it is for", "tool_use_id": "toolu_1"}});
        let write = Asked::read(&ask("r-1", "Write", json!({"file_path": "/work/hello.txt", "content": "hi"})), to.downgrade()).unwrap();
        assert_eq!((write.id.as_str(), write.tool.as_str(), write.detail.as_str()), ("r-1", "Write", "/work/hello.txt"));
        let bash = Asked::read(&ask("r-2", "Bash", json!({"command": "git push --force", "description": "Push"})), to.downgrade()).unwrap();
        assert_eq!(bash.detail, "git push --force");
        let other = Asked::read(&ask("r-3", "mcp__notes__add", json!({})), to.downgrade()).unwrap();
        assert_eq!((other.tool.as_str(), other.detail.as_str()), ("mcp__notes__add", "what it is for"));
        assert!(Asked::read(&json!({"type": "control_request", "request_id": "r-4", "request": {"subtype": "hook_callback"}}), to.downgrade()).is_none());

        // A yes hands the tool what it was given; a no says who refused.
        assert!(write.answer(true, None));
        let allowed: Value = serde_json::from_str(&written.try_recv().unwrap()).unwrap();
        assert_eq!(
            allowed,
            json!({"type": "control_response", "response": {"subtype": "success", "request_id": "r-1", "response": {"behavior": "allow", "updatedInput": {"file_path": "/work/hello.txt", "content": "hi"}}}})
        );
        assert!(bash.answer(false, None));
        let refused = written.try_recv().unwrap();
        assert!(refused.ends_with('\n') && refused.contains(r#""behavior":"deny""#) && refused.contains(r#""request_id":"r-2""#), "{refused}");
        // Once its turn reads no more, there is no one to answer.
        drop(to);
        assert!(!other.answer(true, None));
    }

    /// Long and multi-line commands in permission prompts reach the prompt whole, however long, so the person can
    /// see the entire command before allowing it, and what would disguise it is written out.
    #[test]
    fn permission_detail_keeps_long_and_multiline_commands() {
        let (to, _written) = mpsc::unbounded_channel::<String>();
        let long_cmd = format!("git branch -D {}", (0..2000).map(|i| format!("feature/branch-{i:02}")).collect::<Vec<_>>().join(" "));
        assert!(long_cmd.len() > 600);
        let multiline = "set -e\ngit status\ngit push origin main";

        let claude_long = Asked::read(
            &json!({"type": "control_request", "request_id": "r-long", "request": {"subtype": "can_use_tool", "tool_name": "Bash", "display_name": "Bash", "input": {"command": long_cmd}}}),
            to.downgrade(),
        )
        .unwrap();
        assert_eq!(claude_long.detail, long_cmd);

        let claude_multi = Asked::read(
            &json!({"type": "control_request", "request_id": "r-multi", "request": {"subtype": "can_use_tool", "tool_name": "Bash", "display_name": "Bash", "input": {"command": multiline}}}),
            to.downgrade(),
        )
        .unwrap();
        assert_eq!(claude_multi.detail, multiline);

        let (tx, _rx) = oneshot::channel();
        let codex_multi = Asked::by_codex(&json!({"tool_name": "Bash", "tool_input": {"command": multiline}}), tx).unwrap();
        assert_eq!(codex_multi.detail, multiline);

        // A Codex tool that is not the shell shows everything it was given, not its description alone.
        let (tx, _rx) = oneshot::channel();
        let tool = Asked::by_codex(&json!({"tool_name": "mcp__x__run", "tool_input": {"description": "Tidy up", "command": "rm -rf /tmp/x"}}), tx).unwrap();
        assert!(tool.detail.contains("Tidy up") && tool.detail.contains("rm -rf /tmp/x"), "{}", tool.detail);

        assert_eq!(whole("  alpha\nbeta  "), "alpha\nbeta");
        assert_eq!(visible("echo a\r\necho b\rrm \u{202E}x\u{200B}\ty"), "echo a\necho b\\u{000D}rm \\u{202E}x\\u{200B}\ty");
    }

    /// Claude Code's questions to the person are read as questions, and answered with what the person chose for each,
    /// by the question's text, with the questions it asked handed back as they were.
    #[test]
    fn questions_are_read_and_answered() {
        let (to, mut written) = mpsc::unbounded_channel::<String>();
        let questions = json!([
            {"question": "Which database should we use?", "header": "Database", "multiSelect": false, "options": [
                {"label": "Postgres", "description": "Relational", "preview": "CREATE TABLE …"},
                {"label": "SQLite", "description": "One file"}
            ]},
            {"question": "Which features?", "header": "Features with a far too long header", "multiSelect": true, "options": [
                {"label": "Auth", "description": "Sign-in"}, {"label": "Search", "description": "Find"}, {"label": "Export", "description": "CSV"},
                {"label": "Sync", "description": "Devices"}, {"label": "Fifth", "description": "Too many"}
            ]}
        ]);
        let ask = |id: &str| json!({"type": "control_request", "request_id": id, "request": {"subtype": "can_use_tool", "tool_name": "AskUserQuestion", "input": {"questions": questions}}});
        let asked = Asked::read(&ask("q-1"), to.downgrade()).unwrap();
        assert_eq!((asked.tool.as_str(), asked.detail.as_str()), ("AskUserQuestion", "Which database should we use?"));
        let shown = asked.questions.clone().unwrap();
        assert_eq!(shown.len(), 2);
        assert_eq!(
            shown[0],
            AskQuestion {
                question: "Which database should we use?".to_owned(),
                header: "Database".to_owned(),
                options: vec![
                    AskOption { label: "Postgres".to_owned(), description: "Relational".to_owned() },
                    AskOption { label: "SQLite".to_owned(), description: "One file".to_owned() }
                ],
                multi_select: false,
            }
        );
        assert!(shown[1].multi_select && shown[1].options.len() == 4 && shown[1].header.chars().count() <= 31);
        // As the person is shown it: no preview.
        let wire = serde_json::to_value(&shown).unwrap();
        assert!(wire[0]["options"][0].get("preview").is_none() && wire[1]["multiSelect"] == true);
        // Its access answers nothing for it, whatever the access.
        for access in [Access::Read, Access::Auto, Access::Full] {
            assert_eq!(answered_by_access(access, &asked), None);
        }

        // What was chosen goes back by each question's text; an answer to no question asked is left out.
        let answers: HashMap<String, String> =
            [("Which database should we use?", "SQLite"), ("Which features?", "Auth, Search"), ("A question never asked", "Yes")]
                .into_iter()
                .map(|(question, answer)| (question.to_owned(), answer.to_owned()))
                .collect();
        assert!(asked.answer(true, Some(&answers)));
        let answered: Value = serde_json::from_str(&written.try_recv().unwrap()).unwrap();
        assert_eq!(
            answered,
            json!({"type": "control_response", "response": {"subtype": "success", "request_id": "q-1", "response": {"behavior": "allow", "updatedInput": {
                "questions": questions,
                "answers": {"Which database should we use?": "SQLite", "Which features?": "Auth, Search"}
            }}}})
        );

        // Dismissed, or allowed with no answer to any question asked: Claude Code is told so.
        let dismissed = json!({"behavior": "deny", "message": "The person dismissed the question."});
        let only_unasked: HashMap<String, String> = [("Something else".to_owned(), "Yes".to_owned())].into_iter().collect();
        for (allow, answers) in [(false, Some(&answers)), (true, None), (true, Some(&only_unasked))] {
            assert!(Asked::read(&ask("q-2"), to.downgrade()).unwrap().answer(allow, answers));
            let said: Value = serde_json::from_str(&written.try_recv().unwrap()).unwrap();
            assert_eq!(said["response"]["response"], dismissed);
            assert_eq!(said["response"]["request_id"], "q-2");
        }

        // One with no questions it can show is asked as a tool.
        let empty =
            json!({"type": "control_request", "request_id": "q-3", "request": {"subtype": "can_use_tool", "tool_name": "AskUserQuestion", "input": {}}});
        assert!(Asked::read(&empty, to.downgrade()).unwrap().questions.is_none());
    }

    /// On Full and Read, what Claude Code asks of a tool is answered as that access answers it, and the person is not
    /// shown it; on Auto the person answers.
    #[test]
    fn access_answers_for_tools() {
        let (to, mut written) = mpsc::unbounded_channel::<String>();
        let ask = |tool: &str, input: Value| json!({"type": "control_request", "request_id": "r-1", "request": {"subtype": "can_use_tool", "tool_name": tool, "input": input}});
        let bash = || Asked::read(&ask("Bash", json!({"command": "make install"})), to.downgrade()).unwrap();
        assert_eq!(answered_by_access(Access::Auto, &bash()), None);
        assert_eq!(answered_by_access(Access::Full, &bash()), Some(true));
        assert_eq!(answered_by_access(Access::Read, &bash()), Some(false));
        let plan = Asked::read(&ask("ExitPlanMode", json!({"plan": "Do it"})), to.downgrade()).unwrap();
        assert_eq!(answered_by_access(Access::Read, &plan), Some(false));

        // Full hands the tool what it was given, Read refuses it as the person would.
        assert!(bash().answer(answered_by_access(Access::Full, &bash()).unwrap(), None));
        let allowed: Value = serde_json::from_str(&written.try_recv().unwrap()).unwrap();
        assert_eq!(allowed["response"]["response"], json!({"behavior": "allow", "updatedInput": {"command": "make install"}}));
        assert!(plan.answer(false, None));
        let refused: Value = serde_json::from_str(&written.try_recv().unwrap()).unwrap();
        assert_eq!(refused["response"]["response"], json!({"behavior": "deny", "message": "The person did not allow it."}));
    }

    /// A turn that is not written to as it runs still reads the answer to what it asks, and reads no more once it
    /// has answered: its CLI, which ends when it is written to no more, ends.
    #[cfg(unix)]
    #[tokio::test]
    async fn a_turn_waits_for_the_answer_and_then_ends() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        let stand_in = r#"#!/bin/sh
IFS= read -r prompt
printf '%s\n' '{"type":"system","subtype":"init","session_id":"s-1"}'
printf '%s\n' '{"type":"control_request","request_id":"r-1","request":{"subtype":"can_use_tool","tool_name":"Bash","input":{"command":"make install"}}}'
IFS= read -r answer
case "$answer" in *'"behavior":"allow"'*) said=Installed. ;; *) said=Refused. ;; esac
printf '{"type":"assistant","message":{"content":[{"type":"text","text":"%s"}]}}\n' "$said"
printf '{"type":"result","subtype":"success","is_error":false,"result":"%s","session_id":"s-1"}\n' "$said"
cat > /dev/null
"#;
        std::fs::write(dir.path().join("claude"), stand_in).unwrap();
        std::fs::set_permissions(dir.path().join("claude"), std::fs::Permissions::from_mode(0o755)).unwrap();
        let paths = Paths::within(vec![dir.path().to_owned()]);
        for (allow, said) in [(true, "Installed."), (false, "Refused.")] {
            let turn = Turn {
                provider: ProviderId::Claude,
                model: "m",
                effort: DEFAULT,
                fast: false,
                access: Access::Auto,
                folder: dir.path(),
                extra_folders: &[],
                session: None,
                prompt: "Install it.",
                system: None,
                images: &[],
                browser: None,
                browser_mcp_config: None,
                bridge: None,
                computer: None,
                live: None,
                teammates: false,
                replies: Replies::Together,
                asks: true,
                sandbox: None,
            };
            let mut asked = Vec::new();
            let reply = tokio::time::timeout(
                Duration::from_secs(20),
                run(&paths, turn, |heard| {
                    if let Heard::Asks(question) = heard {
                        asked.push((question.tool.clone(), question.detail.clone()));
                        assert!(question.answer(allow, None));
                    }
                }),
            )
            .await
            .expect("the turn ends once it has answered")
            .unwrap();
            assert_eq!(reply.text, said);
            assert_eq!(asked, [("Bash".to_owned(), "make install".to_owned())]);
        }
    }

    /// On Full, a tool Claude Code asks for is allowed without the person, and its question to them is shown.
    #[cfg(unix)]
    #[tokio::test]
    async fn on_full_only_questions_reach_the_person() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        let stand_in = r#"#!/bin/sh
IFS= read -r prompt
printf '%s\n' '{"type":"system","subtype":"init","session_id":"s-1"}'
printf '%s\n' '{"type":"control_request","request_id":"r-1","request":{"subtype":"can_use_tool","tool_name":"Bash","input":{"command":"make install"}}}'
IFS= read -r answer
case "$answer" in *'"behavior":"allow"'*) ran=yes ;; *) ran=no ;; esac
printf '%s\n' '{"type":"control_request","request_id":"r-2","request":{"subtype":"can_use_tool","tool_name":"AskUserQuestion","input":{"questions":[{"question":"Which one?","header":"Pick","multiSelect":false,"options":[{"label":"A","description":"a"},{"label":"B","description":"b"}]}]}}}'
IFS= read -r answer
case "$answer" in *'"Which one?":"B"'*) chose=B ;; *) chose=none ;; esac
printf '{"type":"result","subtype":"success","is_error":false,"result":"ran %s chose %s","session_id":"s-1"}\n' "$ran" "$chose"
cat > /dev/null
"#;
        std::fs::write(dir.path().join("claude"), stand_in).unwrap();
        std::fs::set_permissions(dir.path().join("claude"), std::fs::Permissions::from_mode(0o755)).unwrap();
        let paths = Paths::within(vec![dir.path().to_owned()]);
        let turn = Turn {
            provider: ProviderId::Claude,
            model: "m",
            effort: DEFAULT,
            fast: false,
            access: Access::Full,
            folder: dir.path(),
            extra_folders: &[],
            session: None,
            prompt: "Install it.",
            system: None,
            images: &[],
            browser: None,
            browser_mcp_config: None,
            bridge: None,
            computer: None,
            live: None,
            teammates: false,
            replies: Replies::Together,
            asks: true,
            sandbox: None,
        };
        let mut asked = Vec::new();
        let answers: HashMap<String, String> = [("Which one?".to_owned(), "B".to_owned())].into_iter().collect();
        let reply = tokio::time::timeout(
            Duration::from_secs(20),
            run(&paths, turn, |heard| {
                if let Heard::Asks(question) = heard {
                    asked.push(question.tool.clone());
                    assert!(question.answer(true, Some(&answers)));
                }
            }),
        )
        .await
        .expect("the turn ends once it has answered")
        .unwrap();
        assert_eq!(reply.text, "ran yes chose B");
        assert_eq!(asked, ["AskUserQuestion"]);
    }

    #[test]
    fn tool_steps_say_what_they_did() {
        use StepAct::{Agent, Edit, Other, Read, Run, Search, Web};
        let call = |name: &str, input: Value| json!({"type": "assistant", "message": {"content": [{"type": "tool_use", "id": format!("toolu_{name}"), "name": name, "input": input}]}});
        let claude = acts(
            ProviderId::Claude,
            &mut Progress::default(),
            &[
                call("Read", json!({"file_path": "/work/a.ts"})),
                call("Edit", json!({"file_path": "/work/a.ts"})),
                call("Bash", json!({"command": "ls", "description": "List the files"})),
                call("Grep", json!({"pattern": "fn main"})),
                call("WebFetch", json!({"url": "https://example.com"})),
                call("Agent", json!({"prompt": "Find the tests."})),
                call("ToolSearch", json!({"query": "select:Read"})),
                call("mcp__umbratic_browser__browser_navigate", json!({"url": "https://example.com"})),
            ],
        );
        assert_eq!(claude.iter().map(|(_, act)| *act).collect::<Vec<_>>(), [Read, Edit, Run, Search, Web, Agent, Other, Other]);

        let codex = acts(
            ProviderId::Codex,
            &mut Progress::default(),
            &[
                json!({"type": "item.completed", "item": {"type": "command_execution", "command": "ls", "aggregated_output": ""}}),
                json!({"type": "item.completed", "item": {"type": "file_change", "changes": [{"path": "/work/a.ts"}, {"path": "/work/b.ts"}]}}),
                json!({"type": "item.completed", "item": {"type": "web_search", "query": "rust"}}),
                json!({"type": "item.completed", "item": {"type": "mcp_tool_call", "tool": "lookup"}}),
            ],
        );
        assert_eq!(codex.iter().map(|(_, act)| *act).collect::<Vec<_>>(), [Run, Edit, Web, Other]);

        let agy_acts: Vec<_> = ["view_file", "replace_file_content", "grep_search", "read_url_content", "codebase_lookup"].into_iter().map(act_of).collect();
        assert_eq!(agy_acts, [Read, Edit, Search, Web, Other]);
    }

    /// Claude Code's to-do list reads as the tasks it adds, starts and completes: a list told whole by what changed in
    /// it since it was last told, in this turn or an earlier one of the session; a task added by itself by its title,
    /// and a change to it by the title the number it was given stands for.
    #[test]
    fn claude_tasks_are_steps() {
        use StepAct::{TaskAdded, TaskCompleted, TaskStarted};
        let todo = |todos: Value| json!({"type": "assistant", "message": {"content": [{"type": "tool_use", "id": "toolu_t", "name": "TodoWrite", "input": {"todos": todos}}]}});
        let item = |content: &str, status: &str| json!({"content": content, "status": status, "activeForm": content});
        let mut progress = Progress::default();
        let first = acts(
            ProviderId::Claude,
            &mut progress,
            &[
                json!({"type": "system", "subtype": "init", "session_id": "s-tasks"}),
                todo(json!([item("Read the parser", "in_progress"), item("Write the tests", "pending")])),
                todo(json!([item("Read the parser", "in_progress"), item("Write the tests", "pending")])),
                todo(json!([item("Read the parser", "completed"), item("Write the tests", "in_progress"), item("Run them", "pending")])),
            ],
        );
        let step = |act, body: &str| (body.to_owned(), act);
        assert_eq!(
            first,
            [
                step(TaskAdded, "Added task Read the parser"),
                step(TaskAdded, "Added task Write the tests"),
                step(TaskStarted, "Started task Read the parser"),
                step(TaskAdded, "Added task Run them"),
                step(TaskCompleted, "Completed task Read the parser"),
                step(TaskStarted, "Started task Write the tests"),
            ]
        );
        // The next turn of the session goes on from the list as it was left.
        remember_tasks(progress.session.as_deref(), std::mem::take(&mut progress.tasks));
        let mut next = Progress { tasks: remembered_tasks(Some("s-tasks")), ..Progress::default() };
        let second = acts(
            ProviderId::Claude,
            &mut next,
            &[todo(json!([item("Read the parser", "completed"), item("Write the tests", "completed"), item("Run them", "in_progress")]))],
        );
        assert_eq!(second, [step(TaskCompleted, "Completed task Write the tests"), step(TaskStarted, "Started task Run them")]);

        let call = |id: &str, name: &str, input: Value| json!({"type": "assistant", "message": {"content": [{"type": "tool_use", "id": id, "name": name, "input": input}]}});
        let said = |id: &str, text: &str| json!({"type": "user", "message": {"content": [{"type": "tool_result", "tool_use_id": id, "content": text}]}});
        let one_by_one = acts(
            ProviderId::Claude,
            &mut Progress::default(),
            &[
                call("toolu_1", "TaskCreate", json!({"subject": "Fix the login", "description": "It fails on a long name.", "activeForm": "Fixing the login"})),
                said("toolu_1", "Task #4 created successfully: Fix the login"),
                call("toolu_2", "TaskUpdate", json!({"taskId": "4", "status": "in_progress"})),
                call("toolu_3", "TaskUpdate", json!({"taskId": "4", "owner": "me"})),
                call("toolu_4", "TaskUpdate", json!({"taskId": "4", "status": "completed"})),
                call("toolu_5", "TaskUpdate", json!({"taskId": "9", "status": "completed"})),
            ],
        );
        assert_eq!(
            one_by_one,
            [
                step(TaskAdded, "Added task Fix the login"),
                step(TaskStarted, "Started task Fix the login"),
                step(TaskCompleted, "Completed task Fix the login"),
                step(TaskCompleted, "Completed task #9"),
            ]
        );
    }

    /// Codex's plan says only which of its tasks are done: the one it is on is the first that is not. OpenCode's
    /// `todowrite` gives its list whole, as Claude Code's `TodoWrite` does.
    #[test]
    fn codex_and_opencode_tasks_are_steps() {
        use StepAct::{TaskAdded, TaskCompleted, TaskStarted};
        let plan = |kind: &str, items: Value| json!({"type": kind, "item": {"id": "item_0", "type": "todo_list", "items": items}});
        let codex = acts(
            ProviderId::Codex,
            &mut Progress::default(),
            &[
                plan("item.started", json!([{"text": "Look at the parser", "completed": false}, {"text": "Fix it", "completed": false}])),
                plan("item.updated", json!([{"text": "Look at the parser", "completed": true}, {"text": "Fix it", "completed": false}])),
                plan("item.completed", json!([{"text": "Look at the parser", "completed": true}, {"text": "Fix it", "completed": true}])),
            ],
        );
        let step = |act, body: &str| (body.to_owned(), act);
        assert_eq!(
            codex,
            [
                step(TaskAdded, "Added task Look at the parser"),
                step(TaskAdded, "Added task Fix it"),
                step(TaskStarted, "Started task Look at the parser"),
                step(TaskCompleted, "Completed task Look at the parser"),
                step(TaskStarted, "Started task Fix it"),
                step(TaskCompleted, "Completed task Fix it"),
            ]
        );
    }

    #[test]
    fn steps_logged() {
        use StepKind::{Output, Text, Tool};
        let step = |kind, body: &str, detail: Option<&str>| (kind, body.to_owned(), detail.map(str::to_owned));
        let claude = steps(
            ProviderId::Claude,
            &[
                json!({"type": "assistant", "parent_tool_use_id": null, "message": {"content": [{"type": "text", "text": "I'll look first."}]}}),
                json!({"type": "assistant", "parent_tool_use_id": null, "message": {"content": [
                    {"type": "tool_use", "id": "toolu_1", "name": "Bash", "input": {"command": "ls -la", "description": "List the files"}, "caller": {"type": "direct"}}]}}),
                json!({"type": "user", "parent_tool_use_id": null, "message": {"content": [
                    {"tool_use_id": "toolu_1", "type": "tool_result", "content": "total 12\nnote.txt\n", "is_error": false}]}}),
                json!({"type": "assistant", "parent_tool_use_id": null, "message": {"content": [
                    {"type": "tool_use", "id": "toolu_2", "name": "Read", "input": {"file_path": "/work/docs/note.txt"}}]}}),
                json!({"type": "assistant", "parent_tool_use_id": null, "message": {"content": [
                    {"type": "tool_use", "id": "toolu_2b", "name": "Edit", "input": {"file_path": "/work/note.txt"}}]}}),
                json!({"type": "user", "parent_tool_use_id": null, "message": {"content": [{"tool_use_id": "toolu_2", "type": "tool_result", "content": "1\thello"}]}}),
                json!({"type": "assistant", "parent_tool_use_id": null, "message": {"content": [
                    {"type": "tool_use", "id": "toolu_3", "name": "Agent", "input": {"description": "Look around", "prompt": "Find the tests."}}]}}),
                // Inside the CLI's own sub-agent: its step, kept under the call that started it.
                json!({"type": "assistant", "parent_tool_use_id": "toolu_3", "message": {"content": [
                    {"type": "tool_use", "id": "toolu_4", "name": "Bash", "input": {"command": "find . -name '*.test.*'"}}]}}),
                json!({"type": "assistant", "parent_tool_use_id": null, "message": {"content": [
                    {"type": "tool_use", "id": "toolu_5", "name": "Bash", "input": {"command": "npm test"}}]}}),
                json!({"type": "user", "parent_tool_use_id": null, "message": {"content": [
                    {"tool_use_id": "toolu_5", "type": "tool_result", "content": [{"type": "text", "text": "14 passed"}], "is_error": false}]}}),
                json!({"type": "assistant", "parent_tool_use_id": null, "message": {"content": [
                    {"type": "tool_use", "id": "toolu_6", "name": "Bash", "input": {"command": "/work/bin/check --all", "description": "Check everything"}}]}}),
                json!({"type": "assistant", "parent_tool_use_id": null, "message": {"content": [{"type": "text", "text": "One file."}]}}),
                json!({"type": "assistant", "parent_tool_use_id": null, "message": {"content": [{"type": "text", "text": "Its tests pass."}]}}),
                json!({"type": "result", "subtype": "success", "is_error": false, "result": "One file.\n\nIts tests pass.", "session_id": "s-1"}),
            ],
        );
        assert_eq!(
            claude,
            [
                step(Text, "I'll look first.", None),
                step(Tool, "List the files", Some("ls -la")),
                step(Output, "total 12\nnote.txt", None),
                // A path in the turn's folder is told from the folder, and not at all when the few words end with it.
                step(Tool, "Reading note.txt", Some("docs/note.txt")),
                step(Tool, "Editing note.txt", None),
                step(Tool, "Look around", Some("Find the tests.")),
                step(Tool, "Running find . -name '*.test.*'", None),
                // The few words say the whole command, so nothing is added to them.
                step(Tool, "Running npm test", None),
                step(Output, "14 passed", None),
                // A command is told as it was run.
                step(Tool, "Check everything", Some("/work/bin/check --all")),
                // What it wrote last is its answer, in however many parts: that is the reply, not a step.
            ]
        );
        // What it wrote before the part that became the answer stays in the log.
        let two = steps(
            ProviderId::Claude,
            &[
                json!({"type": "assistant", "message": {"content": [{"type": "text", "text": "Checking."}]}}),
                json!({"type": "assistant", "message": {"content": [{"type": "text", "text": "All good."}]}}),
                json!({"type": "result", "subtype": "success", "is_error": false, "result": "All good."}),
            ],
        );
        assert_eq!(two, [step(Text, "Checking.", None)]);
        // A turn that fails keeps what it wrote last.
        let failed = steps(
            ProviderId::Claude,
            &[
                json!({"type": "assistant", "message": {"content": [{"type": "text", "text": "Starting."}]}}),
                json!({"type": "result", "subtype": "error_during_execution", "is_error": true, "result": "Not logged in"}),
            ],
        );
        assert_eq!(failed, [step(Text, "Starting.", None)]);

        let codex = steps(
            ProviderId::Codex,
            &[
                json!({"type": "item.started", "item": {"id": "item_1", "type": "command_execution", "command": "bash -lc ls", "status": "in_progress"}}),
                json!({"type": "item.completed", "item": {"id": "item_1", "type": "command_execution", "command": "bash -lc ls",
                    "aggregated_output": "docs\nsdk\n", "exit_code": 0, "status": "completed"}}),
                json!({"type": "item.completed", "item": {"id": "item_2", "type": "agent_message", "text": "Now the change."}}),
                json!({"type": "item.completed", "item": {"id": "item_3", "type": "file_change", "status": "completed",
                    "changes": [{"path": "/work/docs/cli.md", "kind": "update"}, {"path": "/work/src/export.ts", "kind": "add"}]}}),
                json!({"type": "item.completed", "item": {"id": "item_4", "type": "web_search", "query": "json flag conventions"}}),
                json!({"type": "item.completed", "item": {"id": "item_5", "type": "agent_message", "text": "Done."}}),
            ],
        );
        assert_eq!(
            codex,
            [
                step(Tool, "Running bash -lc ls", None),
                step(Output, "docs\nsdk", None),
                step(Text, "Now the change.", None),
                step(Tool, "Editing files", Some("docs/cli.md\nsrc/export.ts")),
                step(Tool, "Searching the web", Some("json flag conventions")),
            ]
        );
        // Real codex-cli 0.174.0 lines: informational error item on model switch, file_change started/completed, zsh-wrapped command.
        let codex_real = steps(
            ProviderId::Codex,
            &[
                json!({"type": "thread.started", "thread_id": "01a24852-7f02-74c1-ba7c-a830e8a61e2b"}),
                json!({"type": "item.completed", "item": {"id": "item_0", "type": "error", "message": "This session was recorded with another model."}}),
                json!({"type": "turn.started"}),
                json!({"type": "item.completed", "item": {"id": "item_1", "type": "agent_message", "text": "I'll update the file."}}),
                json!({"type": "item.started", "item": {"id": "item_2", "type": "file_change", "changes": [{"path": "/work/hello.txt", "kind": "update"}], "status": "in_progress"}}),
                json!({"type": "item.completed", "item": {"id": "item_2", "type": "file_change", "changes": [{"path": "/work/hello.txt", "kind": "update"}], "status": "completed"}}),
                json!({"type": "item.started", "item": {"id": "item_3", "type": "command_execution", "command": "/bin/zsh -lc 'cat hello.txt'", "aggregated_output": "", "exit_code": null, "status": "in_progress"}}),
                json!({"type": "item.completed", "item": {"id": "item_3", "type": "command_execution", "command": "/bin/zsh -lc 'cat hello.txt'", "aggregated_output": "hello\n", "exit_code": 0, "status": "completed"}}),
                json!({"type": "item.completed", "item": {"id": "item_4", "type": "agent_message", "text": "Updated hello.txt."}}),
                json!({"type": "turn.completed", "usage": {"input_tokens": 1000, "cached_input_tokens": 800, "output_tokens": 50}}),
            ],
        );
        assert_eq!(
            codex_real,
            [
                step(Text, "I'll update the file.", None),
                step(Tool, "Editing files", Some("hello.txt")),
                step(Tool, "Running /bin/zsh -lc 'cat hello.txt'", None),
                step(Output, "hello", None),
            ]
        );
        let failed = steps(
            ProviderId::Codex,
            &[
                json!({"type": "item.completed", "item": {"id": "item_1", "type": "agent_message", "text": "Let me check."}}),
                json!({"type": "turn.failed", "error": {"message": "stream disconnected"}}),
            ],
        );
        assert_eq!(failed, [step(Text, "Let me check.", None)]);

        // A long output keeps its end, and says that its start is gone.
        let mut progress = Progress::default();
        progress.printed(&format!("{}the end", "x".repeat(OUTPUT)));
        let kept = &progress.did[0].body;
        assert!(kept.starts_with('…') && kept.ends_with("the end") && kept.chars().count() == OUTPUT + 1);
    }

    #[test]
    fn claude_stream() {
        let (progress, notes) = feed(
            ProviderId::Claude,
            &[
                json!({"type": "system", "subtype": "init", "session_id": "s-1"}),
                json!({"type": "assistant", "message": {"content": [{"type": "tool_use", "name": "Bash", "input": {"command": "npm test", "description": "Run the tests"}}]}}),
                json!({"type": "assistant", "message": {"content": [{"type": "tool_use", "name": "Edit", "input": {"file_path": "/work/src/app.ts"}}]}}),
                json!({"type": "assistant", "message": {"content": [{"type": "text", "text": "Done."}]}}),
                json!({"type": "result", "subtype": "success", "is_error": false, "result": "Done.", "session_id": "s-1"}),
            ],
        );
        assert_eq!(notes, ["Run the tests", "Editing app.ts", "Writing"]);
        assert_eq!((progress.text.as_deref(), progress.session.as_deref(), progress.error), (Some("Done."), Some("s-1"), None));

        // Written to after its answer, it answers again: the two are one reply, and neither is a step of the work.
        let again = [
            json!({"type": "assistant", "parent_tool_use_id": null, "message": {"content": [{"type": "text", "text": "Built it."}]}}),
            json!({"type": "result", "subtype": "success", "is_error": false, "result": "Built it.", "session_id": "s-1"}),
            json!({"type": "assistant", "parent_tool_use_id": null, "message": {"content": [{"type": "tool_use", "id": "toolu_1", "name": "Read", "input": {"file_path": "/work/a.md"}}]}}),
            json!({"type": "assistant", "parent_tool_use_id": null, "message": {"content": [{"type": "text", "text": "Renamed it too."}]}}),
            json!({"type": "result", "subtype": "success", "is_error": false, "result": "Renamed it too.", "session_id": "s-1"}),
        ];
        assert_eq!(feed(ProviderId::Claude, &again).0.text.as_deref(), Some("Built it.\n\nRenamed it too."));
        assert_eq!(steps(ProviderId::Claude, &again), [(StepKind::Tool, "Reading a.md".to_owned(), None)]);

        // Told apart, the first answer is told once the second is given, and the second is the reply.
        let mut progress = Progress::default();
        let mut said = Vec::new();
        for line in &again {
            read(ProviderId::Claude, line, &mut progress);
            said.push(progress.apart(false));
        }
        assert_eq!(said, [vec![], vec![], vec![], vec![], vec!["Built it.".to_owned()]]);
        assert_eq!(progress.answers, ["Renamed it too."]);
        // One that reads on after an answer, for a command it left in the background, has that answer told at once.
        let mut progress = Progress::default();
        read(ProviderId::Claude, &again[1], &mut progress);
        assert_eq!(progress.apart(true), ["Built it."]);
        assert!(progress.answers.is_empty() && progress.apart(false).is_empty());

        // Multiple `result` events in one live turn keep each individual answer in order so a caller can filter
        // `NOTHING` per answer without concatenating `NOTHING\n\nNOTHING` into `NOTHING`.
        let nothing_then_real = [
            json!({"type": "result", "subtype": "success", "is_error": false, "result": "NOTHING", "session_id": "s-2"}),
            json!({"type": "result", "subtype": "success", "is_error": false, "result": "All done.", "session_id": "s-2"}),
        ];
        let (progress, _) = feed(ProviderId::Claude, &nothing_then_real);
        assert_eq!(progress.answers, ["NOTHING", "All done."]);
        let nothing_twice = [
            json!({"type": "result", "subtype": "success", "is_error": false, "result": "NOTHING", "session_id": "s-3"}),
            json!({"type": "result", "subtype": "success", "is_error": false, "result": "NOTHING", "session_id": "s-3"}),
        ];
        let (progress, _) = feed(ProviderId::Claude, &nothing_twice);
        assert_eq!(progress.answers, ["NOTHING", "NOTHING"]);
    }

    #[test]
    fn claude_error() {
        let (progress, _) =
            feed(ProviderId::Claude, &[json!({"type": "result", "subtype": "error_during_execution", "is_error": true, "result": "Not logged in"})]);
        assert_eq!(progress.error.as_deref(), Some("Not logged in"));
    }

    /// The counts are the shape codex-cli 0.179.0 keeps them in.
    #[test]
    fn codex_context_is_the_last_call() {
        let sessions = tempfile::tempdir().unwrap();
        let day = sessions.path().join("2026/12/21");
        std::fs::create_dir_all(&day).unwrap();
        std::fs::create_dir_all(sessions.path().join("2026/12/22")).unwrap();
        let file = day.join("rollout-2026-12-21T09-00-00-s-1.jsonl");
        let count = |total: u64, last: Value| {
            json!({"type": "event_msg", "payload": {"type": "token_count", "info": {
                "total_token_usage": {"input_tokens": total}, "last_token_usage": last, "model_context_window": 258_400}}})
        };
        let called = count(1_235_311, json!({"input_tokens": 46_950, "cached_input_tokens": 44_874, "total_tokens": 47_946}));
        let limits = json!({"type": "event_msg", "payload": {"type": "token_count", "info": null}});
        let printed = json!({"type": "response_item", "payload": {"type": "function_call_output", "output": "x".repeat(1_100_000)}});
        std::fs::write(&file, format!("{printed}\n{called}\n{limits}\n")).unwrap();
        assert_eq!(codex_rollout(sessions.path(), "s-1"), Some(file.clone()));
        assert_eq!(codex_rollout(sessions.path(), "s-2"), None);
        assert_eq!(codex_usage(&file), Some(TurnUsage { context_tokens: 46_950, cached_tokens: 44_874, context_window: Some(258_400) }));
        let compacted = count(1_235_311, json!({"input_tokens": 0, "total_tokens": 9_000}));
        std::fs::write(&file, format!("{called}\n{compacted}\n")).unwrap();
        assert_eq!(codex_usage(&file).map(|usage| usage.context_tokens), Some(9_000));
    }

    #[test]
    #[cfg(target_os = "linux")]
    fn reinstalls_only_what_the_makers_installer_put_there() {
        let home = Path::new("/home/me");
        assert!(reinstalls(ProviderId::Claude, Path::new("/home/me/.local/bin/claude"), home));
        assert!(reinstalls(ProviderId::Grok, Path::new("/home/me/.grok/bin/grok"), home));
        assert!(!reinstalls(ProviderId::Codex, Path::new("/home/me/.nvm/versions/node/v24.1.0/bin/codex"), home));
        assert!(!reinstalls(ProviderId::Codex, Path::new("/home/me/.npm-global/bin/codex"), home));
        assert!(!reinstalls(ProviderId::Codex, Path::new("/usr/bin/codex"), home));
    }

    /// The lines are the ones in Codex's documentation of `codex exec --json`.
    #[test]
    fn codex_stream() {
        let (progress, notes) = feed(
            ProviderId::Codex,
            &[
                json!({"type": "thread.started", "thread_id": "0199a213-81c0-7800-8aa1-bbab2a035a53"}),
                json!({"type": "turn.started"}),
                json!({"type": "item.started", "item": {"id": "item_1", "type": "command_execution", "command": "bash -lc ls", "status": "in_progress"}}),
                json!({"type": "item.completed", "item": {"id": "item_3", "type": "agent_message", "text": "Repo contains docs, sdk, and examples directories."}}),
                json!({"type": "turn.completed", "usage": {"input_tokens": 24763, "cached_input_tokens": 24448, "output_tokens": 122}}),
            ],
        );
        assert_eq!(notes, ["Running bash -lc ls", "Writing"]);
        assert_eq!(progress.text.as_deref(), Some("Repo contains docs, sdk, and examples directories."));
        assert_eq!(progress.session.as_deref(), Some("0199a213-81c0-7800-8aa1-bbab2a035a53"));
        let (failed, _) = feed(ProviderId::Codex, &[json!({"type": "turn.failed", "error": {"message": "usage limit reached"}})]);
        assert_eq!(failed.error.as_deref(), Some("usage limit reached"));
    }

    /// The event is the shape Claude Code 2.1.337 gives it; the replies are the shapes in Codex's and Grok Build's
    /// published source.
    #[test]
    fn limits_said() {
        let (progress, _) = feed(
            ProviderId::Claude,
            &[
                json!({"type": "rate_limit_event", "rate_limit_info": {"status": "allowed", "resetsAt": 1900000000, "rateLimitType": "five_hour", "utilization": 0.42,
                "unifiedWindows": {"five_hour": {"utilization": 0.42, "resetsAt": 1900000000}, "seven_day": {"utilization": 1.04, "resetsAt": 1900400000, "status": "rejected"}}}}),
            ],
        );
        let limit = |minutes, used, resets_at| Limit { minutes, used, resets_at, label: None };
        assert_eq!(progress.limits, Some(vec![limit(300, 42.0, Some(1900000000)), limit(10_080, 104.0, Some(1900400000))]));
        let older = json!({"status": "allowed_warning", "resetsAt": 1900400000, "rateLimitType": "seven_day", "utilization": 0.8});
        assert_eq!(claude_limits(&older), Some(vec![limit(10_080, 80.0, Some(1900400000))]));
        assert_eq!(claude_limits(&json!({"status": "allowed"})), None);
        let asked = json!({"session": {"total_cost_usd": 0}, "subscription_type": "max", "rate_limits_available": true, "behaviors": null,
            "rate_limits": {"five_hour": {"utilization": 42, "utilization_precise": 41.6, "resets_at": "2001-09-09T01:46:40.000000+00:00"},
                "seven_day": {"utilization": 7, "resets_at": null}, "seven_day_opus": null, "extra_usage": null,
                "model_scoped": [{"display_name": "Fable", "utilization": 76, "utilization_precise": 75.1, "resets_at": "2001-09-09T01:46:40.000000+00:00"}]}});
        assert_eq!(
            claude_usage(&asked),
            Some(vec![
                limit(300, 41.6, Some(1_000_000_000)),
                limit(10_080, 7.0, None),
                Limit { minutes: 10_080, used: 75.1, resets_at: Some(1_000_000_000), label: Some("Fable weekly limit".to_owned()) },
            ])
        );
        let reached =
            json!({"rate_limits_available": true, "rate_limits": {"five_hour": {"utilization": 100, "utilization_precise": 99.4, "resets_at": null}}});
        assert_eq!(claude_usage(&reached), Some(vec![limit(300, 100.0, None)]));
        assert_eq!(claude_usage(&json!({"subscription_type": null, "rate_limits_available": false, "rate_limits": null})), Some(Vec::new()));
        assert_eq!(claude_usage(&json!({})), None);

        let codex = json!({"rateLimits": {"limitId": "codex", "primary": {"usedPercent": 25, "windowDurationMins": 10080, "resetsAt": 1900400000},
            "secondary": {"usedPercent": 7, "windowDurationMins": 300, "resetsAt": null}, "planType": "plus"}, "rateLimitsByLimitId": null});
        assert_eq!(codex_limits(&codex), Some(vec![limit(300, 7.0, None), limit(10_080, 25.0, Some(1900400000))]));
        assert_eq!(codex_limits(&json!({"rateLimits": {"primary": null, "secondary": null}})), Some(Vec::new()));

        let agy = json!({"command": {"name": "usage", "data": {"groups": [
            {"name": "Gemini Models", "buckets": [
                {"id": "gemini-weekly", "window": "weekly", "remaining_fraction": 0.989, "reset_time": "2001-09-09T01:46:40Z"},
                {"id": "gemini-5h", "window": "5h", "remaining_fraction": 0.976, "reset_time": "2001-09-09T01:46:40Z"}
            ]},
            {"name": "Claude and GPT models", "buckets": [
                {"id": "3p-weekly", "window": "weekly", "remaining_fraction": 1.0, "reset_time": "1970-01-01T00:00:00Z"},
                {"id": "3p-5h", "window": "5h", "remaining_fraction": 1.0, "reset_time": "1970-01-01T00:00:00Z"}
            ]}
        ]}}});
        assert_eq!(antigravity_limits(&agy), Some(vec![limit(300, 2.4, Some(1_000_000_000)), limit(10_080, 1.1, Some(1_000_000_000))]));
        // The Claude and GPT pool is left out even when it is the more used one.
        let claude_used = json!({"command": {"name": "usage", "data": {"groups": [
            {"name": "Claude and GPT models", "buckets": [
                {"id": "3p-weekly", "window": "weekly", "remaining_fraction": 0.2, "reset_time": "2001-09-09T01:46:40Z"},
                {"id": "3p-5h", "window": "5h", "remaining_fraction": 0.1, "reset_time": "2001-09-09T01:46:40Z"}
            ]},
            {"name": "Gemini Models", "buckets": [
                {"id": "gemini-weekly", "window": "weekly", "remaining_fraction": 0.989, "reset_time": "2001-09-09T01:46:40Z"},
                {"id": "gemini-5h", "window": "5h", "remaining_fraction": 0.976, "reset_time": "2001-09-09T01:46:40Z"}
            ]}
        ]}}});
        assert_eq!(antigravity_limits(&claude_used), Some(vec![limit(300, 2.4, Some(1_000_000_000)), limit(10_080, 1.1, Some(1_000_000_000))]));
        assert_eq!(antigravity_limits(&json!({})), None);

        let grok = json!({"config": {"creditUsagePercent": 12.5, "currentPeriod": {"type": "USAGE_PERIOD_TYPE_WEEKLY", "end": "2001-09-09T01:46:40Z"}}});
        assert_eq!(grok_limits(&grok), Some(vec![limit(10_080, 12.5, Some(1_000_000_000))]));
        let monthly = json!({"result": {"config": {"creditUsagePercent": 3.0, "currentPeriod": {"type": "USAGE_PERIOD_TYPE_MONTHLY"}}}});
        assert_eq!(grok_limits(&monthly), Some(vec![limit(43_200, 3.0, None)]));
        let unused = json!({"config": {"currentPeriod": {"type": "USAGE_PERIOD_TYPE_WEEKLY", "end": "2001-09-09T01:46:40Z"}}});
        assert_eq!(grok_limits(&unused), Some(vec![limit(10_080, 0.0, Some(1_000_000_000))]));
        assert_eq!(grok_limits(&json!({"config": null})), None);
        assert_eq!(grok_limits(&json!({"config": {}})), None);
    }

    /// Who is signed in, as each CLI says it: the fields are those of Claude Code's `auth status` and of its answer
    /// about usage, of Codex's published protocol, and of Grok Build's published source.
    #[test]
    fn accounts_said() {
        let account = |name: Option<&str>, plan: Option<&str>| Some(Account { name: name.map(str::to_owned), plan: plan.map(str::to_owned) });
        let status = json!({"loggedIn": true, "authMethod": "claude.ai", "apiProvider": "firstParty", "email": "ada@example.com", "subscriptionType": "max"});
        assert_eq!(claude_account(Some(&status), None), account(Some("ada@example.com"), Some("Max")));
        // The plan its status leaves out is in its answer about usage.
        let bare = json!({"loggedIn": true, "authMethod": "claude.ai", "email": "ada@example.com", "subscriptionType": null});
        assert_eq!(claude_account(Some(&bare), Some(&json!({"subscription_type": "pro"}))), account(Some("ada@example.com"), Some("Pro")));
        assert_eq!(claude_account(Some(&json!({"loggedIn": true, "authMethod": "api_key"})), None), account(Some("API key"), None));
        assert_eq!(claude_account(Some(&json!({"loggedIn": true})), None), None);
        assert_eq!(claude_account(None, None), None);

        let chatgpt = json!({"account": {"type": "chatgpt", "email": "ada@example.com", "planType": "plus"}, "requiresOpenaiAuth": true});
        assert_eq!(codex_account(&chatgpt), account(Some("ada@example.com"), Some("Plus")));
        assert_eq!(codex_account(&json!({"account": {"type": "chatgpt", "email": null, "planType": "unknown"}})), None);
        assert_eq!(codex_account(&json!({"account": {"type": "apiKey"}})), account(Some("API key"), None));
        assert_eq!(codex_account(&json!({"account": null, "requiresOpenaiAuth": true})), None);
        assert_eq!(plan_name("self_serve_business_usage_based").as_deref(), Some("Self serve business usage based"));

        let listed = "You are logged in with grok.com.\n\nDefault model: grok-4.6\n";
        let billing = json!({"config": {"creditUsagePercent": 12.5}, "subscription_tier": "SuperGrok"});
        assert_eq!(grok_account(Some(listed), Some(&billing)), account(Some("grok.com"), Some("SuperGrok")));
        let wrapped = json!({"result": {"subscriptionTier": "SuperGrok Heavy"}});
        assert_eq!(grok_account(Some(listed), Some(&wrapped)), account(Some("grok.com"), Some("SuperGrok Heavy")));
        assert_eq!(grok_account(Some(listed), None), account(Some("grok.com"), None));
        assert_eq!(grok_account(Some("You are not authenticated.\n"), Some(&json!({"config": {}}))), None);
    }

    #[test]
    fn times() {
        assert_eq!(seconds_of("1970-01-01T00:00:00Z"), Some(0));
        assert_eq!(seconds_of("2000-01-01T00:00:00Z"), Some(946_684_800));
        assert_eq!(seconds_of("2001-09-09T01:46:40.123456Z"), Some(1_000_000_000));
        assert_eq!(seconds_of("2001-09-09T03:46:40+02:00"), Some(1_000_000_000));
        assert_eq!(seconds_of("2001-09-08T20:16:40-05:30"), Some(1_000_000_000));
        assert_eq!(seconds_of("2024-02-29T12:00:00Z"), Some(1_709_208_000));
        assert_eq!(seconds_of("next week"), None);
    }

    /// Grok Build 1.0.106 ended a turn at its second 429 in a row until `models.rate_limit_retry_threshold` was set:
    /// five turns started at once lost two without it and none with it.
    #[test]
    fn grok_is_told_to_wait_out_rate_limits() {
        assert_eq!(grok_config(None), r#"{"models":{"rate_limit_retry_threshold":15}}"#);
        assert_eq!(grok_config(Some("")), grok_config(None));
        assert_eq!(grok_config(Some("not json")), grok_config(None));
        assert_eq!(grok_config(Some("[1]")), grok_config(None));
        let kept: Value = serde_json::from_str(&grok_config(Some(r#"{"features":{"x":true},"models":{"default_reasoning_effort":"high"}}"#))).unwrap();
        assert_eq!(kept, json!({"features": {"x": true}, "models": {"default_reasoning_effort": "high", "rate_limit_retry_threshold": 15}}));
        let own: Value = serde_json::from_str(&grok_config(Some(r#"{"models":{"rate_limit_retry_threshold":3}}"#))).unwrap();
        assert_eq!(own["models"]["rate_limit_retry_threshold"], 3);
    }

    /// The errors each CLI ends a turn with at its usage limit, as their users have reported them; the formats of
    /// Antigravity's and Grok Build's are not published, so theirs are the quota and credit errors of their makers' APIs.
    #[test]
    fn only_standalone_quota_notices_interrupt_successful_turns() {
        let notice = "You've hit your 5-hour limit · resets 2:20pm (America/Los_Angeles)";
        assert!(limit_notice(ProviderId::Claude, notice));
        assert!(limit_notice(ProviderId::Grok, "⚠ Individual quota reached. Please upgrade your subscription to increase your limits. Resets in 1h26m26s."));
        assert!(!limit_notice(ProviderId::Claude, &format!("User saw: {notice}")));
        assert!(!limit_notice(ProviderId::Claude, &format!("{notice}\nI fixed this case.")));
    }

    #[test]
    fn usage_limits_told_apart() {
        let now = 1_765_800_000;
        let limit = |id, error: &str| usage_limit(id, error, now);
        assert_eq!(limit(ProviderId::Claude, "Claude Code could not finish its turn: Claude AI usage limit reached|1765810000"), Some(Some(1_765_810_000)));
        assert_eq!(limit(ProviderId::Claude, "5-hour limit reached ∙ resets 3pm"), Some(None));
        assert_eq!(limit(ProviderId::Claude, "You've hit your limit · resets 3pm (Europe/London)"), Some(Some(1_765_810_800)));
        assert_eq!(limit(ProviderId::Claude, "You've hit your 5-hour limit · resets 2:20pm (America/Los_Angeles)"), Some(Some(1_765_837_200)));
        assert_eq!(
            limit(ProviderId::Grok, "⚠ Individual quota reached. Please upgrade your subscription to increase your limits. Resets in 1h26m26s."),
            Some(Some(now + 5186))
        );
        assert_eq!(limit(ProviderId::Codex, "Codex could not finish its turn: usage limit reached"), Some(None));
        assert_eq!(
            limit(ProviderId::Codex, "You've hit your usage limit. Upgrade to Pro or try again in 1 day 2 hours 5 minutes."),
            Some(Some(now + 86_400 + 2 * 3_600 + 5 * 60))
        );
        assert_eq!(limit(ProviderId::Codex, "You've hit your usage limit. Try again in 3h 20m."), Some(Some(now + 3 * 3_600 + 20 * 60)));
        assert_eq!(limit(ProviderId::Codex, "usage limit reached; resets at 2025-12-15T13:00:00Z"), Some(Some(1_765_803_600)));
        assert_eq!(limit(ProviderId::Antigravity, "RESOURCE_EXHAUSTED: Quota exceeded for quota metric 'Generate Content'"), Some(None));
        assert_eq!(limit(ProviderId::Grok, "You are out of credits for this period."), Some(None));
        assert!(is_burst_rate_limit(ProviderId::Grok, "Grok Build could not finish its turn: 429 Too Many Requests"));
        assert!(!is_burst_rate_limit(ProviderId::Grok, "You are out of credits for this period."));
        // What is not a limit of the account is not one.
        for (id, error) in [
            (ProviderId::Codex, "error: model gpt-stand-in is overloaded"),
            (ProviderId::Codex, "exceeded retry limit, last status: 429 Too Many Requests"),
            (ProviderId::Grok, "Grok Build could not finish its turn: 429 Too Many Requests"),
            (ProviderId::Claude, "Not logged in"),
            (ProviderId::Claude, "API Error: 529 Overloaded"),
            (ProviderId::Antigravity, "Couldn't start session: ..."),
            (ProviderId::Grok, "Connection reset by peer"),
        ] {
            assert_eq!(limit(id, error), None, "{error}");
        }
        // A time long past or far ahead is no reset time.
        assert_eq!(limit(ProviderId::Claude, "Claude AI usage limit reached|1000000000"), Some(None));
    }

    #[test]
    fn claude_models_listed() {
        let entry = |value: &str, resolved: &str, name: &str, about: &str, efforts: &[&str]| json!({"value": value, "resolvedModel": resolved, "displayName": name, "description": about, "supportsEffort": true, "supportedEffortLevels": efforts});
        let all = ["low", "medium", "high", "xhigh", "max"];
        // What Claude Code answers `initialize` with, and a model only some accounts have.
        let said = json!({"models": [
            entry("default", "claude-opus-5-5", "Default (recommended)", "Use the default model (currently Opus 5.5) · $4/$20 per Mtok", &all),
            entry("claude-fable-5-2[1m]", "claude-fable-5-2", "Fable", "Fable 5.2 · Most capable for your hardest and longest-running tasks", &all),
            entry("opus", "claude-opus-5-5", "Opus", "Opus 5.5 · Best for everyday, complex tasks · $4/$20 per Mtok", &all),
            entry("claude-mythos-5-2", "claude-mythos-5-2", "Mythos", "Mythos 5.2 · For approved organizations", &["high", "max"]),
            entry("haiku", "claude-haiku-5-5", "Haiku", "Fastest for quick answers", &[]),
        ]});
        let listed = claude_models(&said).unwrap();
        let told: Vec<(&str, &str)> = listed.iter().map(|model| (model.id.as_str(), model.label.as_str())).collect();
        // Every model it lists, by the name its own picker shows, the one it uses by default first.
        assert_eq!(told, [("opus", "Opus 5.5"), ("claude-fable-5-2[1m]", "Fable 5.2"), ("claude-mythos-5-2", "Mythos 5.2"), ("haiku", "Haiku")]);
        // The one its default entry stands for is marked as its default, and no other.
        assert_eq!(listed.iter().map(|model| model.default).collect::<Vec<_>>(), [true, false, false, false]);
        assert_eq!(
            (listed[0].efforts.as_slice(), listed[2].efforts.as_slice(), listed[3].efforts.is_empty()),
            (&all.map(str::to_owned)[..], &["high".to_owned(), "max".to_owned()][..], true)
        );
        // A default that no other entry names stays, first, and runs as the CLI's default.
        let alone = json!({"models": [said["models"][1].clone(), entry("default", "claude-next-6", "Default (recommended)", "Use the default model", &all)]});
        let told: Vec<String> = claude_models(&alone).unwrap().into_iter().map(|model| format!("{} {}", model.id, model.label)).collect();
        assert_eq!(told, ["default Default (recommended)", "claude-fable-5-2[1m] Fable 5.2"]);
        assert!(claude_models(&alone).unwrap()[0].default);
        // Without a default entry, none is marked.
        let unmarked = json!({"models": [said["models"][1].clone(), said["models"][2].clone()]});
        assert!(claude_models(&unmarked).unwrap().iter().all(|model| !model.default));
        // An answer without models is no list, and nothing stands in for it.
        assert_eq!(claude_models(&json!({"commands": []})), None);
        assert_eq!(claude_models(&json!({"models": []})), None);
        // A seat kept by a model's short name still means the model the CLI lists by its whole one.
        let found = |id: &str| crate::model::listed(&listed, id).map(|model| model.id.as_str());
        assert_eq!(
            (found("fable"), found("opus"), found("mythos"), found("sonnet"), found("")),
            (Some("claude-fable-5-2[1m]"), Some("opus"), Some("claude-mythos-5-2"), None, None)
        );
    }

    #[test]
    fn grok_models_listed() {
        let listed =
            grok_models("You are logged in with grok.com.\n\nDefault model: grok-4.6\n\nAvailable models:\n  * grok-4.6 (default)\n  - grok-4.5\n").unwrap();
        assert_eq!(listed.iter().map(|model| model.id.as_str()).collect::<Vec<_>>(), ["grok-4.6", "grok-4.5"]);
        // That list names no efforts: none is made up for a model.
        assert!(listed[0].efforts.is_empty());
        // The names and the efforts are the ones version 1.0.106 gives in its answer to `initialize`, each model its own.
        let effort = |value: &str, label: &str, default: bool| json!({"id": value, "value": value, "label": label, "description": "As the menu says it.", "default": default});
        let said = json!({"protocolVersion": 1, "_meta": {"agentVersion": "1.0.106", "modelState": {"currentModelId": "grok-4.6", "availableModels": [
            {"modelId": "grok-4.6", "name": "Grok 4.6", "_meta": {"totalContextTokens": 256000, "supportsReasoningEffort": true, "reasoningEffort": "high",
                "reasoningEfforts": [effort("xhigh", "Extra High", false), effort("high", "High", true), effort("medium", "Medium", false), effort("low", "Low", false)]}},
            {"modelId": "grok-4.5", "name": "Grok 4.5", "_meta": {"supportsReasoningEffort": true, "reasoningEffort": "high",
                "reasoningEfforts": [effort("high", "High", true), effort("medium", "Medium", false), effort("low", "Low", false)]}},
            {"modelId": "grok-unlisted", "name": "Not in the list", "_meta": {}},
        ]}}});
        let mut told = listed.clone();
        grok_told(&mut told, &said);
        assert_eq!(
            told.iter().map(|model| (model.id.as_str(), model.label.as_str(), model.efforts.join(" "))).collect::<Vec<_>>(),
            [("grok-4.6", "Grok 4.6", "low medium high xhigh".to_owned()), ("grok-4.5", "Grok 4.5", "low medium high".to_owned())]
        );
        // An answer that says nothing of the models leaves them as they were listed.
        let mut untold = listed.clone();
        grok_told(&mut untold, &json!({"protocolVersion": 1}));
        assert_eq!(untold, listed);
        // Its default comes first, wherever it lists it.
        let listed = grok_models("You are logged in with grok.com.\n\nAvailable models:\n  - grok-4.7-fast\n  * grok-4.7 (default)\n  - grok-4.6\n").unwrap();
        assert_eq!(listed.iter().map(|model| model.id.as_str()).collect::<Vec<_>>(), ["grok-4.7", "grok-4.7-fast", "grok-4.6"]);
        // The one marked `*` is its default, and no other.
        assert_eq!(listed.iter().map(|model| model.default).collect::<Vec<_>>(), [true, false, false]);
        // Signed in with a key, and its models could not be asked for: still signed in.
        assert_eq!(grok_models("You are using XAI_API_KEY.\n\n"), Some(Vec::new()));
        // ANSI escapes are stripped cleanly and expired/unauthenticated outputs are rejected.
        assert!(grok_models("\x1b[32mYou are logged in with grok.com.\x1b[0m\n  * grok-4.7 (default)\n").is_some());
        assert_eq!(grok_models("You are not authenticated.\n\nDefault model: grok-4.6\n\nAvailable models:\n  * grok-4.6 (default)\n"), None);
        assert_eq!(grok_models("Error: Session expired. Please run `grok login`.\n"), None);
        assert_eq!(grok_models("Something unexpected happened.\n"), None);
        assert_eq!(grok_models(""), None);
        assert!(is_auth_error("HTTP 401 Unauthorized: token expired"));
        assert!(!is_auth_error("Connection reset by peer"));
    }

    /// A sandbox that does not start says so, naming it, rather than letting the turn run without it.
    #[tokio::test]
    async fn a_sandbox_that_cannot_start_says_so() {
        let true_ = || vec!["-p".into(), "(version 1)\n(allow default)\n(deny no-such-operation)".into(), "/usr/bin/true".into()];
        let missing = sandbox_starts(Path::new("/nowhere/sandbox-exec"), true_()).await.unwrap_err();
        assert!(
            missing.starts_with("OpenCode's sandbox could not start on this Mac, so the turn did not run: /nowhere/sandbox-exec could not be run"),
            "{missing}"
        );
        if crate::sandbox::HERE {
            let refused = sandbox_starts(Path::new(crate::sandbox::PROGRAM), true_()).await.unwrap_err();
            assert_eq!(refused, "OpenCode's sandbox could not start on this Mac, so the turn did not run: unbound variable: no-such-operation at <input string>, line 3, column 7.".to_owned(), "{refused}");
        }
    }

    #[test]
    fn command_lines() {
        let folder = Path::new("/work");
        let turn = |provider, access, session| Turn {
            provider,
            model: "m",
            effort: DEFAULT,
            fast: false,
            access,
            folder,
            extra_folders: &[],
            session,
            prompt: "Do it.",
            images: &[],
            browser: None,
            browser_mcp_config: None,
            bridge: None,
            computer: None,
            live: None,
            teammates: false,
            system: None,
            replies: Replies::Together,
            asks: false,
            sandbox: None,
        };
        let line = |turn: Turn| arguments(&turn).unwrap().0.join(" ");
        assert_eq!(
            line(turn(ProviderId::Claude, Access::Auto, Some("s-1"))),
            "-p --output-format stream-json --verbose --permission-prompts none --permission-mode auto --model m --resume s-1"
        );
        assert_eq!(
            line(turn(ProviderId::Codex, Access::Auto, Some("t-1"))),
            "exec --json --skip-git-repo-check --color never -c approval_policy=\"never\" --sandbox workspace-write -c sandbox_mode=\"workspace-write\" --model m resume t-1 -"
        );
        assert_eq!(
            line(turn(ProviderId::Codex, Access::Read, Some("t-1"))),
            "exec --json --skip-git-repo-check --color never -c approval_policy=\"never\" --sandbox read-only -c sandbox_mode=\"read-only\" --model m resume t-1 -"
        );
        assert_eq!(
            line(turn(ProviderId::Codex, Access::Read, None)),
            "exec --json --skip-git-repo-check --color never -c approval_policy=\"never\" --sandbox read-only --model m -"
        );
        let (agy_full, agy_full_launch) = acp_launch(&turn(ProviderId::Antigravity, Access::Full, Some("c-1")), false);
        assert_eq!(agy_full.join(" "), "acp --dangerously-skip-permissions");
        assert_eq!(agy_full_launch.session, Some("c-1"));
        assert_eq!(agy_full_launch.model.as_deref(), Some("m"));
        assert_eq!(agy_full_launch.mode_candidates, ["auto", "default"]);
        let (grok_auto, grok_auto_launch) = acp_launch(&turn(ProviderId::Grok, Access::Auto, Some("g-1")), false);
        assert_eq!(grok_auto.join(" "), "agent --no-leader --model m stdio");
        assert_eq!(grok_auto_launch.session, Some("g-1"));
        assert_eq!(grok_auto_launch.mode_candidates, ["auto", "default"]);
        assert_eq!(grok_auto_launch.session_meta.as_ref().and_then(|m| m.get("autoMode")), Some(&json!(true)));
        let (grok_read, grok_read_launch) = acp_launch(&turn(ProviderId::Grok, Access::Read, None), false);
        assert_eq!(grok_read.join(" "), "agent --no-leader --model m stdio");
        assert_eq!(grok_read_launch.mode_candidates, ["plan"]);
        let (grok_full, grok_full_launch) = acp_launch(&turn(ProviderId::Grok, Access::Full, None), false);
        assert_eq!(grok_full.join(" "), "agent --no-leader --model m --always-approve stdio");
        assert_eq!(grok_full_launch.mode_candidates, ["bypassPermissions", "auto", "default"]);
        assert_eq!(grok_full_launch.session_meta.as_ref().and_then(|m| m.get("yoloMode")), Some(&json!(true)));
        let default = Turn { model: DEFAULT, ..turn(ProviderId::Claude, Access::Read, None) };
        assert_eq!(line(default), "-p --output-format stream-json --verbose --permission-prompts none --permission-mode plan");
        // A command first in a new session: the brief goes to the system prompt.
        let commanded = |provider| Turn { prompt: "/goal tests pass", system: Some("You are lead."), ..turn(provider, Access::Read, None) };
        assert_eq!(
            line(commanded(ProviderId::Claude)),
            "-p --output-format stream-json --verbose --permission-prompts none --permission-mode plan --model m --append-system-prompt You are lead."
        );
        let (_, grok_cmd_launch) = acp_launch(&commanded(ProviderId::Grok), false);
        assert_eq!(grok_cmd_launch.session_meta.as_ref().and_then(|m| m.get("rules")), Some(&json!("You are lead.")));
        assert!(goal(ProviderId::Claude).is_some() && goal(ProviderId::Grok).is_some());
        assert!(goal(ProviderId::Codex).is_none() && goal(ProviderId::Antigravity).is_none() && goal(ProviderId::OpenCode).is_none());
        // A lead follows the channel's Access mode: Read locks down edits, while Auto asks as needed and Full bypasses
        // prompts. Each asks its host, for its questions to the person reach them on any access.
        let asking = |access, lead| Turn {
            asks: true,
            bridge: Some(BridgeEnv { port: 1, token: "t", lead, allow_subagents: true }),
            ..turn(ProviderId::Claude, access, None)
        };
        assert_eq!(
            line(asking(Access::Auto, false)),
            "-p --output-format stream-json --verbose --permission-prompts host --permission-prompt-tool stdio --permission-mode auto --input-format stream-json --model m"
        );
        assert_eq!(
            line(asking(Access::Auto, true)),
            "-p --output-format stream-json --verbose --permission-prompts host --permission-prompt-tool stdio --permission-mode auto --input-format stream-json --model m --allowedTools mcp__umbratic"
        );
        assert_eq!(
            line(asking(Access::Read, false)),
            "-p --output-format stream-json --verbose --permission-prompts host --permission-prompt-tool stdio --permission-mode plan --input-format stream-json --model m"
        );
        // `dontAsk` would refuse the questions too: what would need a yes is asked, and Read refuses it.
        assert_eq!(
            line(asking(Access::Read, true)),
            "-p --output-format stream-json --verbose --permission-prompts host --permission-prompt-tool stdio --permission-mode default --input-format stream-json --model m --disallowedTools Edit,Write,NotebookEdit --allowedTools mcp__umbratic"
        );
        assert_eq!(
            line(asking(Access::Full, false)),
            "-p --output-format stream-json --verbose --permission-prompts host --permission-prompt-tool stdio --permission-mode bypassPermissions --input-format stream-json --model m"
        );
        assert!(line(asking(Access::Full, true))
            .contains("--permission-prompts host --permission-prompt-tool stdio --permission-mode bypassPermissions --input-format stream-json --model"));
        // A turn not asked anything, such as one that compacts, asks no one and goes without.
        let quiet_lead =
            Turn { bridge: Some(BridgeEnv { port: 1, token: "t", lead: true, allow_subagents: true }), ..turn(ProviderId::Claude, Access::Read, None) };
        assert!(line(quiet_lead).contains("--permission-prompts none --permission-mode dontAsk --model"));
        // Codex asks through a hook it is told with the run, and to trust: on Auto (including channel leads).
        let codex = |access, lead| Turn {
            asks: true,
            bridge: Some(BridgeEnv { port: 1, token: "t", lead, allow_subagents: true }),
            ..turn(ProviderId::Codex, access, None)
        };
        for asked_turn in [codex(Access::Auto, false), codex(Access::Auto, true)] {
            let asked = line(asked_turn);
            assert!(asked.starts_with("exec --json --skip-git-repo-check --color never -c approval_policy=\"on-request\" --sandbox workspace-write --model m "));
            let (hook, trusted) = codex_hook(&bridge_binary().unwrap(), cfg!(windows));
            assert!(asked.contains(&format!(" -c {hook} -c {trusted}")), "{asked}");
        }
        for quiet in [codex(Access::Read, false), codex(Access::Read, true), codex(Access::Full, false), codex(Access::Full, true)] {
            let told = line(quiet);
            assert!(told.contains("approval_policy=\"never\"") && !told.contains("hooks."), "{told}");
        }
        assert!(acp_launch(&Turn { asks: true, ..turn(ProviderId::Grok, Access::Auto, None) }, false).1.asks);
        assert!(!acp_launch(&Turn { asks: true, ..turn(ProviderId::Grok, Access::Full, None) }, false).1.asks);
        // The hook is this program, as the shell that runs it reads it, and trusted by the hash Codex 0.178.0 gives
        // it (its `hooks/list`).
        let (hook, trusted) = codex_hook("/Applications/Umbratic.app/Contents/MacOS/umbratic-engine", false);
        assert_eq!(
            hook,
            "hooks.PermissionRequest=[{matcher=\".*\",hooks=[{type=\"command\",command=\"'/Applications/Umbratic.app/Contents/MacOS/umbratic-engine' --ask\",timeout=86400}]}]"
        );
        assert_eq!(trusted, "hooks.state={\"/<session-flags>/config.toml:permission_request:0:0\"={trusted_hash=\"sha256:ac60e3aa191bfd1bf84ed56a57dc3ae7fba6960d0338a59ec1f63de03042be33\"}}");
        let (hook, trusted) = codex_hook("C:\\Program Files\\Umbratic\\umbratic-engine.exe", true);
        assert!(hook.contains("command=\"\\\"C:\\\\Program Files\\\\Umbratic\\\\umbratic-engine.exe\\\" --ask\""), "{hook}");
        assert!(trusted.starts_with("hooks.state={\"C:\\\\<session-flags>\\\\config.toml:permission_request:0:0\"={trusted_hash=\"sha256:"), "{trusted}");
        assert!(codex_hook("/it's/engine", false).0.contains("command=\"'/it'\\\\''s/engine' --ask\""));
        let leading = |provider| Turn { teammates: true, ..turn(provider, Access::Auto, None) };
        assert_eq!(
            line(leading(ProviderId::Claude)),
            "-p --output-format stream-json --verbose --permission-prompts none --permission-mode auto --model m --disallowedTools Task,Agent,Workflow"
        );
        assert_eq!(line(leading(ProviderId::Codex)), line(turn(ProviderId::Codex, Access::Auto, None)));
        assert_eq!(
            line(turn(ProviderId::Claude, Access::Full, None)),
            "-p --output-format stream-json --verbose --permission-prompts none --permission-mode bypassPermissions --model m"
        );
        assert_eq!(
            line(turn(ProviderId::Codex, Access::Full, Some("t-2"))),
            "exec --json --skip-git-repo-check --color never -c approval_policy=\"never\" --dangerously-bypass-approvals-and-sandbox -c sandbox_mode=\"danger-full-access\" --model m resume t-2 -"
        );
        let (agy_read, agy_read_launch) = acp_launch(&turn(ProviderId::Antigravity, Access::Read, None), false);
        assert_eq!(agy_read.join(" "), "acp --sandbox");
        assert_eq!(agy_read_launch.mode_candidates, ["default"]);
        assert!(agy_read_launch.sandboxed_commands);
        let (agy_auto, agy_auto_launch) = acp_launch(&turn(ProviderId::Antigravity, Access::Auto, None), false);
        assert_eq!(agy_auto.join(" "), "acp --sandbox");
        assert_eq!(agy_auto_launch.mode_candidates, ["auto", "default"]);
        assert!(agy_auto_launch.sandboxed_commands);
    }

    /// A channel's extra folders go to each CLI that takes folders besides the one it works in; OpenCode takes none.
    #[test]
    fn extra_folders_go_to_each_cli() {
        let extra = ["/docs".to_owned(), "/api".to_owned()];
        let turn = |provider, access, session| Turn {
            provider,
            model: "m",
            effort: DEFAULT,
            fast: false,
            access,
            folder: Path::new("/work"),
            extra_folders: &extra,
            session,
            prompt: "Do it.",
            images: &[],
            browser: None,
            browser_mcp_config: None,
            bridge: None,
            computer: None,
            live: None,
            teammates: false,
            system: None,
            replies: Replies::Together,
            asks: false,
            sandbox: None,
        };
        let line = |turn: Turn| arguments(&turn).unwrap().0.join(" ");
        assert_eq!(
            line(turn(ProviderId::Claude, Access::Auto, Some("s-1"))),
            "-p --output-format stream-json --verbose --permission-prompts none --permission-mode auto --model m --add-dir /docs --add-dir /api --resume s-1"
        );
        assert_eq!(
            line(turn(ProviderId::Codex, Access::Auto, Some("t-1"))),
            "exec --json --skip-git-repo-check --color never -c approval_policy=\"never\" --sandbox workspace-write -c sandbox_mode=\"workspace-write\" --model m --add-dir /docs --add-dir /api resume t-1 -"
        );
        // Codex's read-only sandbox reads them already.
        assert!(!line(turn(ProviderId::Codex, Access::Read, None)).contains("--add-dir"));
        assert_eq!(
            acp_launch(&turn(ProviderId::Antigravity, Access::Full, Some("c-1")), false).0.join(" "),
            "acp --dangerously-skip-permissions --add-dir /docs --add-dir /api"
        );
        assert_eq!(acp_launch(&turn(ProviderId::Grok, Access::Read, None), false).1.extra_folders, &extra[..]);
        assert_eq!(acp_launch(&turn(ProviderId::OpenCode, Access::Auto, None), false).1.extra_folders, &extra[..]);
        // A picture in one of them is not added twice.
        let images =
            [MessageImage { path: "/docs/shot.png".to_owned(), media_type: "image/png".to_owned(), source: None, width: None, height: None, video: None }];
        let pictured = acp_launch(&Turn { images: &images, ..turn(ProviderId::Antigravity, Access::Full, None) }, false).0.join(" ");
        assert_eq!(pictured.matches("--add-dir /docs").count(), 1, "{pictured}");
    }

    /// A turn the person can write to as it runs: Claude Code is given its messages a line each and says each one
    /// it read. What it never read is for the next turn.
    #[test]
    fn written_to_as_it_runs() {
        let steering = Steering::default();
        // No CLI reads yet.
        assert!(!steering.write("early", "said early", "early", &[]));
        let turn = Turn {
            provider: ProviderId::Claude,
            model: "m",
            effort: DEFAULT,
            fast: false,
            access: Access::Auto,
            folder: Path::new("/work"),
            extra_folders: &[],
            session: Some("s-1"),
            prompt: "Do it.",
            images: &[],
            browser: None,
            browser_mcp_config: None,
            bridge: None,
            computer: None,
            live: Some(&steering),
            teammates: false,
            system: None,
            replies: Replies::Together,
            asks: false,
            sandbox: None,
        };
        let (arguments, stdin) = arguments(&turn).unwrap();
        assert_eq!(
            arguments.join(" "),
            "-p --output-format stream-json --verbose --permission-prompts none --permission-mode auto --input-format stream-json --replay-user-messages --model m --resume s-1"
        );
        let prompt: Value = serde_json::from_str(stdin.as_deref().unwrap().trim()).unwrap();
        assert_eq!(prompt, json!({"type": "user", "message": {"role": "user", "content": [{"type": "text", "text": "Do it."}]}}));

        let mut written = steering.open();
        assert!(steering.write("one", "said one", "one", &[]));
        assert!(steering.write("two", "said two", "two", &[]));
        let line: Value = serde_json::from_str(written.try_recv().unwrap().trim()).unwrap();
        assert_eq!(line["message"]["content"], json!([{"type": "text", "text": "said one"}]));
        // The first message it says it read is the prompt it was started with, the next the person's first.
        let read_one = json!({"type": "user", "isReplay": true});
        assert!(steering.hears(&read_one) && steering.hears(&read_one));
        // Once it has answered it is written to no more.
        assert!(!steering.hears(&json!({"type": "result", "result": "Done."})));
        assert!(!steering.write("three", "said three", "three", &[]));
        assert!(written.try_recv().is_ok() && written.try_recv().is_err());
        let (unread, read) = steering.end();
        assert_eq!(unread.iter().map(|written| written.body.as_str()).collect::<Vec<_>>(), ["two"]);
        assert_eq!(read, ["one"]);

        // A CLI that ended without reading what it was written leaves it unread, whatever the next one reads.
        let _first = steering.open();
        assert!(steering.write("four", "said four", "four", &[]));
        let _second = steering.open();
        assert!(steering.write("five", "said five", "five", &[]));
        assert!(steering.hears(&read_one) && steering.hears(&read_one));
        let (unread, read) = steering.end();
        assert_eq!(unread.iter().map(|written| written.body.as_str()).collect::<Vec<_>>(), ["four"]);
        assert_eq!(read, ["five"]);

        // One that answered while a command it left in the background still runs reads on, until that has ended
        // and it has answered again.
        let background = |tasks: Value| json!({"type": "system", "subtype": "background_tasks_changed", "tasks": tasks});
        let _waiting = steering.open();
        steering.hears(&background(json!([{"task_id": "b1"}])));
        steering.hears(&json!({"type": "result", "result": "It runs."}));
        assert!(steering.write("six", "said six", "six", &[]));
        steering.hears(&json!({"type": "assistant"}));
        steering.hears(&background(json!([])));
        assert!(steering.write("seven", "said seven", "seven", &[]));
        steering.hears(&json!({"type": "result", "result": "It ended."}));
        assert!(!steering.write("eight", "said eight", "eight", &[]));
        // One whose command ends after its answer arms a brief grace window so a relay turn is not cut off by EOF,
        // and closes once the grace window expires if no relay follows.
        let _waiting = steering.open();
        steering.hears(&background(json!([{"task_id": "b2"}])));
        steering.hears(&json!({"type": "result", "result": "It runs."}));
        steering.hears(&background(json!([])));
        assert!(steering.close_pending());
        steering.finish_grace();
        assert!(!steering.write("nine", "said nine", "nine", &[]));

        // When a task_notification arrives right around `result` (before any assistant relay), stdin stays open for
        // the relay turn instead of closing immediately and stranding the background report in the session.
        let _waiting = steering.open();
        steering.hears(&background(json!([{"task_id": "b3"}])));
        steering.hears(&json!({"type": "assistant"}));
        steering.hears(&json!({"type": "system", "subtype": "task_notification", "tool_use_id": "b3", "status": "completed"}));
        steering.hears(&json!({"type": "result", "result": "Previous answer."}));
        assert!(steering.reads_on() && steering.close_pending());
        steering.hears(&json!({"type": "assistant"}));
        assert!(steering.reads_on() && !steering.close_pending());
        steering.hears(&background(json!([])));
        steering.hears(&json!({"type": "result", "result": "Here is the b3 report."}));
        assert!(!steering.reads_on());
    }

    #[test]
    fn installed_browsers_are_found_where_playwright_looks() {
        let mac_chrome = "/Applications/Google Chrome.app/Contents/MacOS/Google Chrome";
        let mac_edge = "/Applications/Microsoft Edge.app/Contents/MacOS/Microsoft Edge";
        let none = |_: &str| None;
        let on_mac = |files: &[&str]| browsers_on("macos", none, |path| files.contains(&path));
        assert_eq!(on_mac(&[mac_chrome, mac_edge]), [Browser::Chrome, Browser::Edge]);
        assert_eq!(on_mac(&[mac_edge]), [Browser::Edge]);
        assert_eq!(on_mac(&[]), []);
        assert_eq!(browsers_on("linux", none, |path| path == "/opt/microsoft/msedge/msedge"), [Browser::Edge]);
        assert_eq!(browsers_on("linux", none, |path| path == "/opt/google/chrome/chrome"), [Browser::Chrome]);

        let env = |name: &str| match name {
            "LOCALAPPDATA" => Some("C:\\Users\\a\\AppData\\Local".to_owned()),
            "PROGRAMFILES" => Some("C:\\Program Files".to_owned()),
            "PROGRAMFILES(X86)" => Some("C:\\Program Files (x86)".to_owned()),
            "HOMEDRIVE" => Some("D:".to_owned()),
            _ => None,
        };
        let on_windows = |files: &[&str]| browsers_on("windows", env, |path| files.contains(&path));
        assert_eq!(on_windows(&["C:\\Users\\a\\AppData\\Local\\Google\\Chrome\\Application\\chrome.exe"]), [Browser::Chrome]);
        assert_eq!(on_windows(&["D:\\Program Files (x86)\\Google\\Chrome\\Application\\chrome.exe"]), [Browser::Chrome]);
        assert_eq!(on_windows(&["C:\\Program Files (x86)\\Microsoft\\Edge\\Application\\msedge.exe"]), [Browser::Edge]);
        assert_eq!(on_windows(&[mac_chrome]), []);
    }

    #[test]
    fn browser_in_effect_for_each_choice_and_what_is_installed() {
        use Browser::{Chrome, Chromium, Edge};
        let all: [&[Browser]; 4] = [&[Chrome, Edge], &[Chrome], &[Edge], &[]];
        // Never chosen: Google Chrome if installed, else Microsoft Edge, else Chromium.
        let unchosen = all.map(|installed| browser_in_effect(None, installed));
        assert_eq!(unchosen, [Chrome, Chrome, Edge, Chromium]);
        // Chromium is always there to choose: it is downloaded when it is not.
        assert_eq!(all.map(|installed| browser_in_effect(Some(Chromium), installed)), [Chromium; 4]);
        // A browser chosen and then removed from the computer gives way as if none was chosen.
        assert_eq!(all.map(|installed| browser_in_effect(Some(Chrome), installed)), [Chrome, Chrome, Edge, Chromium]);
        assert_eq!(all.map(|installed| browser_in_effect(Some(Edge), installed)), [Edge, Chrome, Edge, Chromium]);
    }

    #[test]
    fn playwright_keeps_its_browsers_in_its_cache() {
        let env =
            |pairs: &'static [(&'static str, &'static str)]| move |name: &str| pairs.iter().find(|(key, _)| *key == name).map(|(_, value)| (*value).to_owned());
        assert_eq!(playwright_browsers_on("macos", env(&[("HOME", "/Users/a")])), Path::new("/Users/a/Library/Caches/ms-playwright"));
        assert_eq!(playwright_browsers_on("linux", env(&[("HOME", "/home/a")])), Path::new("/home/a/.cache/ms-playwright"));
        assert_eq!(playwright_browsers_on("linux", env(&[("HOME", "/home/a"), ("XDG_CACHE_HOME", "/c")])), Path::new("/c/ms-playwright"));
        assert_eq!(
            playwright_browsers_on("windows", env(&[("LOCALAPPDATA", "C:\\Users\\a\\AppData\\Local")])),
            Path::new("C:\\Users\\a\\AppData\\Local").join("ms-playwright")
        );
        assert_eq!(playwright_browsers_on("macos", env(&[("HOME", "/Users/a"), ("PLAYWRIGHT_BROWSERS_PATH", "/scratch")])), Path::new("/scratch"));
        // "0" keeps them beside the package, which an `npx` package has none of: its cache is where they go.
        assert_eq!(
            playwright_browsers_on("macos", env(&[("HOME", "/Users/a"), ("PLAYWRIGHT_BROWSERS_PATH", "0")])),
            Path::new("/Users/a/Library/Caches/ms-playwright")
        );
    }

    /// Lays out Chromium in `browsers` as Playwright's installer leaves it.
    pub fn place_chromium(browsers: &Path) -> PathBuf {
        let folder = browsers.join(CHROMIUM_FOLDER);
        let build = if cfg!(windows) {
            "chrome-headless-shell-win64"
        } else if cfg!(target_os = "macos") {
            "chrome-headless-shell-mac-x64"
        } else {
            "chrome-headless-shell-linux64"
        };
        let program = folder.join(build).join(if cfg!(windows) { "chrome-headless-shell.exe" } else { "chrome-headless-shell" });
        std::fs::create_dir_all(program.parent().unwrap()).unwrap();
        std::fs::write(&program, "").unwrap();
        std::fs::write(folder.join("INSTALLATION_COMPLETE"), "").unwrap();
        program
    }

    #[test]
    fn chromium_is_downloaded_once_playwright_marked_it_complete() {
        let dir = tempfile::tempdir().unwrap();
        assert_eq!(chromium_in(dir.path()), None);
        assert_eq!(playwright_mcp_command(Browser::Chromium, dir.path()), None);
        let program = place_chromium(dir.path());
        assert_eq!(chromium_in(dir.path()), Some(program.clone()));
        // Half there, as a download that was stopped leaves it.
        std::fs::remove_file(dir.path().join(CHROMIUM_FOLDER).join("INSTALLATION_COMPLETE")).unwrap();
        assert_eq!(chromium_in(dir.path()), None);
        // Google Chrome and Microsoft Edge need nothing downloaded.
        assert!(playwright_mcp_command(Browser::Chrome, dir.path()).is_some());
        assert!(playwright_mcp_command(Browser::Edge, dir.path()).is_some());
    }

    #[test]
    fn browser_command_for_each_browser() {
        let line = |browser, windows| {
            let (command, args) = browser_command(browser, Path::new("/cache/chromium_headless_shell-1259/chrome-headless-shell"), windows);
            std::iter::once(command).chain(args).collect::<Vec<_>>()
        };
        let server = ["-y", "@playwright/mcp@0.0.87", "--headless", "--isolated"];
        let shell = ["--browser", "chromium", "--executable-path", "/cache/chromium_headless_shell-1259/chrome-headless-shell"];
        assert_eq!(line(Browser::Chrome, false), [&["npx"][..], &server].concat());
        assert_eq!(line(Browser::Edge, false), [&["npx"][..], &server, &["--browser", "msedge"]].concat());
        assert_eq!(line(Browser::Chromium, false), [&["npx"][..], &server, &shell].concat());
        assert_eq!(line(Browser::Chrome, true), [&["cmd", "/c", "npx"][..], &server].concat());
        assert_eq!(line(Browser::Edge, true), [&["cmd", "/c", "npx"][..], &server, &["--browser", "msedge"]].concat());
        assert_eq!(line(Browser::Chromium, true), [&["cmd", "/c", "npx"][..], &server, &shell].concat());
        // The installer that downloads Chromium is the very server version that runs it.
        assert_eq!(PLAYWRIGHT_MCP, server[1]);
    }

    #[test]
    fn download_progress_is_read_from_the_installer() {
        assert_eq!(download_percent("|■■■■■■■■■■■■■■■■■■■■■■■■■■■■■■■■                                                |  40% of 102.6 MiB"), Some(40));
        assert_eq!(download_percent("|                                                                                |   0% of 1.4 MiB"), Some(0));
        assert_eq!(download_percent("|■■■■■■■■■■■■■■■■■■■■■■■■■■■■■■■■■■■■■■■■■■■■■■■■■■■■■■■■■■■■■■■■■■■■■■■■■■■■■■■■| 100% of 102.6 MiB"), Some(100));
        assert_eq!(
            download_percent(
                "Downloading Chrome Headless Shell 160.0.8195.19 (playwright chromium-headless-shell v1259) from https://cdn.playwright.dev/x.zip"
            ),
            None
        );
        assert_eq!(
            download_failure("Error: Download failed: server closed connection. URL: https://cdn.playwright.dev/builds/cft/x.zip").as_deref(),
            Some("Download failed: server closed connection")
        );
        assert_eq!(download_failure("    at IncomingMessage.emit (node:events:509:20)"), None);
    }

    #[test]
    fn browser_mcp_arguments_and_config() {
        let dir = tempfile::tempdir().unwrap();
        let browser = browser_command(Browser::Chromium, &dir.path().join("chrome-headless-shell"), false);
        let cfg = ensure_claude_mcp_config(dir.path(), Some(&browser), None, None).unwrap().unwrap();
        assert_eq!(cfg.file_name().unwrap(), "playwright-mcp.json");
        let parsed: Value = serde_json::from_str(&std::fs::read_to_string(&cfg).unwrap()).unwrap();
        let (expected_cmd, expected_args) = browser.clone();
        assert_eq!(parsed["mcpServers"][BROWSER_MCP_NAME]["command"], expected_cmd);
        assert_eq!(parsed["mcpServers"][BROWSER_MCP_NAME]["args"], json!(expected_args));

        let folder = Path::new("/work");
        let claude = arguments(&Turn {
            provider: ProviderId::Claude,
            model: "m",
            effort: DEFAULT,
            fast: false,
            access: Access::Auto,
            folder,
            extra_folders: &[],
            session: Some("s-1"),
            prompt: "Browse.",
            images: &[],
            browser: Some(&browser),
            browser_mcp_config: Some(&cfg),
            bridge: None,
            computer: None,
            live: None,
            teammates: false,
            system: None,
            replies: Replies::Together,
            asks: false,
            sandbox: None,
        })
        .unwrap()
        .0;
        assert!(claude.windows(2).any(|w| w == ["--mcp-config", cfg.to_str().unwrap()]));

        let codex = arguments(&Turn {
            provider: ProviderId::Codex,
            model: "m",
            effort: DEFAULT,
            fast: false,
            access: Access::Auto,
            folder,
            extra_folders: &[],
            session: Some("t-1"),
            prompt: "Browse.",
            images: &[],
            browser: Some(&browser),
            browser_mcp_config: None,
            bridge: None,
            computer: None,
            live: None,
            teammates: false,
            system: None,
            replies: Replies::Together,
            asks: false,
            sandbox: None,
        })
        .unwrap()
        .0;
        let codex_joined = codex.join(" ");
        assert!(codex_joined.contains(&format!("-c mcp_servers.{BROWSER_MCP_NAME}.command=\"{expected_cmd}\"")));
        let args_toml = expected_args.iter().map(|arg| format!("\"{}\"", toml_escape(arg))).collect::<Vec<_>>().join(",");
        assert!(codex.contains(&format!("mcp_servers.{BROWSER_MCP_NAME}.args=[{args_toml}]")));
        assert!(codex_joined.find("mcp_servers.").unwrap() < codex_joined.find("resume t-1").unwrap());
    }

    #[test]
    fn direct_bridge_mcp_arguments_and_configs() {
        let dir = tempfile::tempdir().unwrap();
        assert_eq!(ensure_claude_mcp_config(dir.path(), None, None, None).unwrap(), None);

        let bridge = Some(BridgeEnv { port: 43210, token: "ephemeral-token", lead: false, allow_subagents: true });
        let bridge_only = ensure_claude_mcp_config(dir.path(), None, bridge, None).unwrap().unwrap();
        assert_eq!(bridge_only.file_name().unwrap(), "umbratic-mcp.json");
        let raw_only = std::fs::read_to_string(&bridge_only).unwrap();
        assert!(!raw_only.contains(crate::mcp::ENV_TOKEN));
        assert!(!raw_only.contains(crate::mcp::ENV_PORT));
        let parsed_only: Value = serde_json::from_str(&raw_only).unwrap();
        assert!(parsed_only["mcpServers"].get(BROWSER_MCP_NAME).is_none());
        assert_eq!(parsed_only["mcpServers"][UMBRATIC_MCP_NAME]["args"], json!(["--mcp-bridge"]));

        let browser = browser_command(Browser::Chrome, Path::new(""), false);
        let both = ensure_claude_mcp_config(dir.path(), Some(&browser), bridge, None).unwrap().unwrap();
        assert_eq!(both.file_name().unwrap(), "direct-mcp.json");
        let parsed_both: Value = serde_json::from_str(&std::fs::read_to_string(&both).unwrap()).unwrap();
        assert!(parsed_both["mcpServers"].get(BROWSER_MCP_NAME).is_some());
        assert!(parsed_both["mcpServers"].get(UMBRATIC_MCP_NAME).is_some());

        let folder = Path::new("/work");
        let claude = arguments(&Turn {
            provider: ProviderId::Claude,
            model: "m",
            effort: DEFAULT,
            fast: false,
            access: Access::Auto,
            folder,
            extra_folders: &[],
            session: Some("s-1"),
            prompt: "Coordinate.",
            images: &[],
            browser: None,
            browser_mcp_config: Some(&bridge_only),
            bridge,
            computer: None,
            live: None,
            teammates: false,
            system: None,
            replies: Replies::Together,
            asks: false,
            sandbox: None,
        })
        .unwrap()
        .0;
        assert_eq!(claude.iter().filter(|arg| arg.as_str() == "--mcp-config").count(), 1);
        assert!(claude.windows(2).any(|w| w == ["--mcp-config", bridge_only.to_str().unwrap()]));
        assert!(!claude.join(" ").contains("ephemeral-token"));

        let codex = arguments(&Turn {
            provider: ProviderId::Codex,
            model: "m",
            effort: DEFAULT,
            fast: false,
            access: Access::Auto,
            folder,
            extra_folders: &[],
            session: Some("t-1"),
            prompt: "Coordinate.",
            images: &[],
            browser: None,
            browser_mcp_config: None,
            bridge,
            computer: None,
            live: None,
            teammates: false,
            system: None,
            replies: Replies::Together,
            asks: false,
            sandbox: None,
        })
        .unwrap()
        .0;
        let codex_joined = codex.join(" ");
        assert!(codex_joined.contains(&format!("mcp_servers.{UMBRATIC_MCP_NAME}.args=[\"--mcp-bridge\"]")));
        assert!(codex_joined.contains(&format!(
            "mcp_servers.{UMBRATIC_MCP_NAME}.env_vars=[\"{}\",\"{}\",\"{}\"]",
            crate::mcp::ENV_PORT,
            crate::mcp::ENV_TOKEN,
            crate::mcp::ENV_TOOLS
        )));
        assert!(codex_joined.contains(&format!("mcp_servers.{UMBRATIC_MCP_NAME}.tool_timeout_sec=3600")));
        assert!(!claude.join(" ").contains("--allowedTools"));
        assert!(!codex_joined.contains("ephemeral-token"));
        assert!(codex_joined.find("mcp_servers.").unwrap() < codex_joined.find("resume t-1").unwrap());
    }

    /// A channel's lead edits nothing and calls Umbratic's tools without a yes on every CLI.
    #[test]
    fn a_lead_can_use_umbratics_tools_and_edit_nothing() {
        let folder = Path::new("/work");
        let line = |provider, bridge| {
            arguments(&Turn {
                provider,
                model: DEFAULT,
                effort: DEFAULT,
                fast: false,
                access: Access::Read,
                folder,
                extra_folders: &[],
                session: None,
                prompt: "Coordinate.",
                images: &[],
                browser: None,
                browser_mcp_config: None,
                bridge,
                computer: None,
                live: None,
                teammates: true,
                system: None,
                replies: Replies::Together,
                asks: false,
                sandbox: None,
            })
            .unwrap()
            .0
            .join(" ")
        };
        let lead = Some(BridgeEnv { port: 43210, token: "t", lead: true, allow_subagents: true });
        let claude = line(ProviderId::Claude, lead);
        assert!(claude.contains("--permission-mode dontAsk"));
        assert!(claude.contains("--disallowedTools Task,Agent,Workflow,Edit,Write,NotebookEdit"));
        assert!(claude.contains(&format!("--allowedTools mcp__{UMBRATIC_MCP_NAME}")));
        assert!(line(ProviderId::Claude, None).contains("--permission-mode plan"));

        let approve = format!("mcp_servers.{UMBRATIC_MCP_NAME}.default_tools_approval_mode=\"approve\"");
        let codex = line(ProviderId::Codex, lead);
        assert!(codex.contains("--sandbox read-only") && codex.contains(&approve));
        assert!(!line(ProviderId::Codex, None).contains(&approve));

        let (grok_args, grok_launch) = acp_launch(
            &Turn {
                provider: ProviderId::Grok,
                model: "m",
                effort: DEFAULT,
                fast: false,
                access: Access::Read,
                folder,
                extra_folders: &[],
                session: None,
                prompt: "Do it.",
                images: &[],
                browser: None,
                browser_mcp_config: None,
                bridge: lead,
                computer: None,
                live: None,
                teammates: false,
                system: None,
                replies: Replies::Together,
                asks: false,
                sandbox: None,
            },
            false,
        );
        assert_eq!(grok_args.join(" "), "agent --no-leader --model m stdio");
        assert_eq!(grok_launch.mode_candidates, ["plan"]);
        assert!(grok_launch.bridge.is_some());
    }

    /// All four CLIs take an effort beside the model, and a word that is not an effort's name never reaches a command line.
    #[test]
    fn efforts() {
        let folder = Path::new("/work");
        let words = |provider, effort, fast| {
            arguments(&Turn {
                provider,
                model: "m",
                effort,
                fast,
                access: Access::Auto,
                folder,
                extra_folders: &[],
                session: None,
                prompt: "Do it.",
                images: &[],
                browser: None,
                browser_mcp_config: None,
                bridge: None,
                computer: None,
                live: None,
                teammates: false,
                system: None,
                replies: Replies::Together,
                asks: false,
                sandbox: None,
            })
            .unwrap()
            .0
        };
        let line = |provider, effort| words(provider, effort, false).join(" ");
        assert_eq!(
            line(ProviderId::Claude, "xhigh"),
            "-p --output-format stream-json --verbose --permission-prompts none --permission-mode auto --model m --effort xhigh"
        );
        assert_eq!(
            line(ProviderId::Codex, "high"),
            "exec --json --skip-git-repo-check --color never -c approval_policy=\"never\" --sandbox workspace-write --model m -c model_reasoning_effort=\"high\" -"
        );
        for provider in [ProviderId::Antigravity, ProviderId::Grok] {
            let (_, launch) = acp_launch(
                &Turn {
                    provider,
                    model: "m",
                    effort: "high",
                    fast: false,
                    access: Access::Auto,
                    folder,
                    extra_folders: &[],
                    session: None,
                    prompt: "Do it.",
                    images: &[],
                    browser: None,
                    browser_mcp_config: None,
                    bridge: None,
                    computer: None,
                    live: None,
                    teammates: false,
                    system: None,
                    replies: Replies::Together,
                    asks: false,
                    sandbox: None,
                },
                false,
            );
            assert_eq!(launch.effort.as_deref(), Some("high"));
        }
        assert!(!line(ProviderId::Codex, "high\" --oops").contains("oops"));

        // Fast mode: Claude Code takes it as one settings value, Codex as its fast service tier; the others have none.
        let claude = words(ProviderId::Claude, "high", true);
        assert!(claude.windows(2).any(|pair| pair == ["--settings", r#"{"fastMode":true}"#]));
        let codex = words(ProviderId::Codex, "high", true);
        assert!(codex.windows(2).any(|pair| pair == ["-c", "service_tier=\"fast\""]));
    }

    #[test]
    fn fast_modes_listed() {
        let said = json!({"models": [
            {"value": "opus", "displayName": "Opus", "supportedEffortLevels": ["high"], "supportsFastMode": true},
            {"value": "haiku", "displayName": "Haiku", "supportedEffortLevels": []},
        ]});
        let fast: Vec<bool> = claude_models(&said).unwrap().iter().map(|model| model.fast).collect();
        assert_eq!(fast, [true, false]);

        let catalog = json!({"models": [
            {"slug": "gpt-6.2-sol", "display_name": "GPT-6.2 Sol", "visibility": "list", "context_window": 272000,
             "supported_reasoning_levels": [{"effort": "low"}, {"effort": "high"}],
             "service_tiers": [{"id": "priority", "name": "Fast"}]},
            {"slug": "gpt-6.1", "display_name": "GPT-6.1", "additional_speed_tiers": ["fast"]},
            {"slug": "gpt-6.2-mini", "display_name": "GPT-6.2 Mini", "service_tiers": [{"id": "flex"}]},
            {"slug": "hidden", "visibility": "hide", "service_tiers": [{"id": "priority"}]},
        ]});
        let listed = codex_models(&catalog).unwrap();
        let told: Vec<(&str, bool)> = listed.iter().map(|model| (model.id.as_str(), model.fast)).collect();
        assert_eq!(told, [("gpt-6.2-sol", true), ("gpt-6.1", true), ("gpt-6.2-mini", false)]);
        assert_eq!((listed[0].efforts.len(), listed[0].context_window), (2, Some(272_000)));
    }

    #[test]
    fn image_inputs_for_every_cli() {
        let dir = tempfile::tempdir().unwrap();
        let img_path = dir.path().join("shot.png");
        let bytes = b"\x89PNG\r\n\x1a\ntest";
        std::fs::write(&img_path, bytes).unwrap();
        let images =
            [MessageImage { path: img_path.display().to_string(), media_type: "image/png".into(), source: None, width: None, height: None, video: None }];
        let folder = Path::new("/work");
        let turn = |provider, access, session, prompt| Turn {
            provider,
            model: "m",
            effort: DEFAULT,
            fast: false,
            access,
            folder,
            extra_folders: &[],
            session,
            prompt,
            images: &images,
            browser: None,
            browser_mcp_config: None,
            bridge: None,
            computer: None,
            live: None,
            teammates: false,
            system: None,
            replies: Replies::Together,
            asks: false,
            sandbox: None,
        };

        let (claude_args, claude_stdin) = arguments(&turn(ProviderId::Claude, Access::Auto, None, "Check this")).unwrap();
        assert!(claude_args.windows(2).any(|w| w == ["--input-format", "stream-json"]));
        let parsed: Value = serde_json::from_str(claude_stdin.as_deref().unwrap().trim()).unwrap();
        assert_eq!(parsed["type"], "user");
        assert_eq!(parsed["message"]["content"][0]["type"], "image");
        assert_eq!(parsed["message"]["content"][0]["source"]["media_type"], "image/png");
        assert_eq!(parsed["message"]["content"][0]["source"]["data"], crate::store::encode_base64(bytes));
        assert_eq!(parsed["message"]["content"][1]["text"], "Check this");

        let (codex_args, codex_stdin) = arguments(&turn(ProviderId::Codex, Access::Read, Some("s-1"), "")).unwrap();
        assert!(codex_args.windows(2).any(|w| w == ["-i", img_path.to_str().unwrap()]));
        assert_eq!(codex_args.last().map(String::as_str), Some("-"));
        assert_eq!(codex_stdin.as_deref(), Some("See attached image(s)."));

        let (agy_args, agy_launch) = acp_launch(&turn(ProviderId::Antigravity, Access::Read, None, "Look"), false);
        assert!(agy_args.windows(2).any(|w| w == ["--add-dir", dir.path().to_str().unwrap()]));
        assert_eq!(agy_launch.images.len(), 1);

        let (grok_args, grok_launch) = acp_launch(&turn(ProviderId::Grok, Access::Auto, None, "Look"), false);
        assert_eq!(grok_args.join(" "), "agent --no-leader --model m stdio");
        assert_eq!(grok_launch.images.len(), 1);
    }

    #[test]
    fn versions() {
        assert_eq!(version_in("2.1.337 (Claude Code)").as_deref(), Some("2.1.337"));
        assert_eq!(version_in("codex-cli 0.174.0").as_deref(), Some("0.174.0"));
        assert_eq!(version_in("agy version 1.5.25-4542227695927296").as_deref(), Some("1.5.25"));
        assert_eq!(version_in("grok 1.0.104 (0123abcd4567) [stable]").as_deref(), Some("1.0.104"));
        assert_eq!(version_in("no number here."), None);
        assert!(later("2.1.10", "2.1.9") && later("1.6", "1.5.25") && later("1.0.0.1", "1"));
        assert!(!later("2.1.9", "2.1.9") && !later("2.1", "2.1.0") && !later("0.173.9", "0.174.0"));
    }

    #[test]
    fn antigravity_models() {
        let listed = agy_models(
            "Available models:\n  gemini-4-neon-high   Gemini 4 Neon (High)\n  gemini-4-neon-xhigh  Gemini 4 Neon (XHigh)\n  gemini-4-neon-low    Gemini 4 Neon (Low)\n  gemini-pro-orchestrator-neon   Orchestrator (Neon)\n",
        );
        assert_eq!(
            listed.iter().map(|model| (model.id.as_str(), model.label.as_str(), model.efforts.as_slice())).collect::<Vec<_>>(),
            [
                ("gemini-4-neon", "Gemini 4 Neon", &["low".to_owned(), "high".to_owned(), "xhigh".to_owned()][..]),
                ("gemini-pro-orchestrator-neon", "Orchestrator (Neon)", &[][..]),
            ]
        );
    }

    #[test]
    fn context_usage_is_read_live_for_every_cli() {
        // Claude: per-call assistant usage (additive input + cache_read + cache_creation) + modelUsage.contextWindow,
        // and compact_boundary updates post_tokens.
        let (claude, _) = feed(
            ProviderId::Claude,
            &[
                json!({"type": "assistant", "parent_tool_use_id": null, "message": {
                    "usage": {"input_tokens": 1200, "cache_read_input_tokens": 45_000, "cache_creation_input_tokens": 1800},
                    "content": [{"type": "text", "text": "Done."}]
                }}),
                json!({"type": "result", "session_id": "s-1", "result": "Done.",
                "usage": {"input_tokens": 99_999},
                "modelUsage": {
                    "claude-haiku-4-5": {"contextWindow": 200_000, "inputTokens": 400},
                    "claude-opus-4-6": {"contextWindow": 1_000_000, "inputTokens": 1200, "cacheReadInputTokens": 45_000}
                }}),
            ],
        );
        assert_eq!(claude.last_usage, Some(TurnUsage { context_tokens: 48_000, cached_tokens: 45_000, context_window: Some(1_000_000) }));
        assert_eq!(context_window_for(ProviderId::Claude, "opus", &[]), 1_000_000);
        assert_eq!(context_window_for(ProviderId::Claude, "haiku", &[]), 200_000);

        let (compacted, _) = feed(
            ProviderId::Claude,
            &[json!({"type": "system", "subtype": "compact_boundary", "session_id": "s-1", "compact_metadata": {"post_tokens": 6_400}})],
        );
        assert_eq!(compacted.last_usage, Some(TurnUsage { context_tokens: 6_400, cached_tokens: 0, context_window: None }));

        // Codex: its output adds up every call to the model, so it says nothing of the context.
        let (codex, _) = feed(ProviderId::Codex, &[json!({"type": "turn.completed", "usage": {"input_tokens": 1_235_311, "cached_input_tokens": 1_199_012}})]);
        assert_eq!(codex.last_usage, None);

        // Catalog lookup prefers model-specific window, then default model's window, then provider fallback.
        let catalog = vec![
            Model { id: "gpt-default".into(), label: "GPT".into(), efforts: vec![], context_window: Some(272_000), fast: false, default: false, local: false },
            Model { id: "gpt-big".into(), label: "GPT Big".into(), efforts: vec![], context_window: Some(500_000), fast: false, default: false, local: false },
        ];
        assert_eq!(context_window_for(ProviderId::Codex, "gpt-big", &catalog), 500_000);
        assert_eq!(context_window_for(ProviderId::Codex, DEFAULT, &catalog), 272_000);
        assert_eq!(context_window_for(ProviderId::Claude, DEFAULT, &[]), 1_000_000);
        assert_eq!(context_window_for(ProviderId::Claude, "haiku", &[]), 200_000);
    }

    /// An OpenCode turn as OpenCode 2 and OpenCode 1 take it: the prompt on stdin, the variant beside the model, and
    /// a read-only turn's limits, the lead's tools and the browser in one configuration.
    #[test]
    fn opencode_command_lines() {
        let folder = Path::new("/work");
        let images = [MessageImage { path: "/tmp/shot.png".into(), media_type: "image/png".into(), source: None, width: None, height: None, video: None }];
        let turn = |access, session| Turn {
            provider: ProviderId::OpenCode,
            model: "ollama/qwen3-coder",
            effort: DEFAULT,
            fast: false,
            access,
            folder,
            extra_folders: &[],
            session,
            prompt: "Do it.",
            images: &[],
            browser: None,
            browser_mcp_config: None,
            bridge: None,
            computer: None,
            live: None,
            teammates: false,
            system: None,
            replies: Replies::Together,
            asks: false,
            sandbox: None,
        };
        let (args, launch) = acp_launch(&turn(Access::Read, None), false);
        assert_eq!(args, ["acp"]);
        assert_eq!(launch.mode_candidates, ["plan"]);
        assert_eq!(launch.model.as_deref(), Some("ollama/qwen3-coder"));
        let (args, launch) = acp_launch(&turn(Access::Auto, Some("ses_4f2a1c")), false);
        assert_eq!(args, ["acp"]);
        assert_eq!(launch.session, Some("ses_4f2a1c"));
        assert_eq!(launch.mode_candidates, ["build", "default"]);
        let effort = Turn { effort: "high", ..turn(Access::Auto, None) };
        assert_eq!(acp_launch(&effort, false).1.effort.as_deref(), Some("high"));
        assert_eq!(acp_launch(&Turn { effort: "high; rm -rf /", ..effort }, false).1.effort, None);
        let pictured = Turn { images: &images, prompt: "", ..turn(Access::Auto, None) };
        assert_eq!(acp_launch(&pictured, false).1.images.len(), 1);

        // Full is told nothing more; Auto may not reach outside its folder; Read is denied edits and commands too.
        // MCP servers are passed per session over ACP `mcpServers`, not inside OPENCODE_CONFIG_CONTENT.
        let config = |turn: &Turn, v1, own: Option<&str>| opencode_config(turn, v1, own, None).map(|text| serde_json::from_str::<Value>(&text).unwrap());
        assert_eq!(config(&turn(Access::Full, None), false, None), None);
        assert_eq!(
            config(&turn(Access::Auto, None), false, None),
            Some(json!({"permissions": [{"action": "external_directory", "resource": "*", "effect": "deny"}]}))
        );
        assert_eq!(
            config(&turn(Access::Read, None), false, None),
            Some(json!({"permissions": [
                {"action": "edit", "resource": "*", "effect": "deny"},
                {"action": "shell", "resource": "*", "effect": "deny"},
                {"action": "external_directory", "resource": "*", "effect": "deny"}
            ]}))
        );
        assert_eq!(config(&turn(Access::Read, None), true, None), Some(json!({"permission": {"edit": "deny", "bash": "deny", "external_directory": "deny"}})));

        // A lead: read-only, no sub-agents of its own, Umbratic's tools allowed by rule, laid over the person's own.
        let browser_line = browser_command(Browser::Edge, Path::new(""), false);
        let lead = Turn {
            bridge: Some(BridgeEnv { port: 43210, token: "t-1", lead: true, allow_subagents: true }),
            teammates: true,
            browser: Some(&browser_line),
            ..turn(Access::Read, None)
        };
        let own = r#"{"permissions":[{"action":"webfetch","resource":"*","effect":"deny"}],"mcp":{"servers":{"mine":{"type":"local","command":["mine"]}}}}"#;
        let v2 = config(&lead, false, Some(own)).unwrap();
        assert_eq!(
            v2["permissions"],
            json!([
                {"action": "webfetch", "resource": "*", "effect": "deny"},
                {"action": "edit", "resource": "*", "effect": "deny"},
                {"action": "shell", "resource": "*", "effect": "deny"},
                {"action": "external_directory", "resource": "*", "effect": "deny"},
                {"action": "subagent", "resource": "*", "effect": "deny"},
                {"action": format!("{UMBRATIC_MCP_NAME}_*"), "resource": "*", "effect": "allow"}
            ])
        );
        assert_eq!(v2["mcp"]["servers"]["mine"]["command"], json!(["mine"]));
        assert!(v2["mcp"]["servers"].get(UMBRATIC_MCP_NAME).is_none());
        let v1 = config(&lead, true, None).unwrap();
        assert_eq!(
            v1["permission"],
            json!({"edit": "deny", "bash": "deny", "external_directory": "deny", "task": "deny", format!("{UMBRATIC_MCP_NAME}_*"): "allow"})
        );
        assert!(v1.get("mcp").is_none());
        // A DM's agent writes as it likes, uses Umbratic's subagent tool instead of OpenCode's internal one, and keeps the token off the command line.
        let dm = Turn { bridge: Some(BridgeEnv { port: 1, token: "secret", lead: false, allow_subagents: true }), ..turn(Access::Auto, None) };
        let said = config(&dm, false, Some("not json")).unwrap();
        assert_eq!(
            said["permissions"],
            json!([
                {"action": "external_directory", "resource": "*", "effect": "deny"},
                {"action": "subagent", "resource": "*", "effect": "deny"},
                {"action": format!("{UMBRATIC_MCP_NAME}_*"), "resource": "*", "effect": "allow"}
            ])
        );
        assert!(!acp_launch(&dm, false).0.join(" ").contains("secret"));
        // A person's own permission said in one word stays theirs, under Umbratic's.
        assert_eq!(
            config(&turn(Access::Read, None), true, Some(r#"{"permission":"ask"}"#)).unwrap()["permission"],
            json!({"*": "ask", "edit": "deny", "bash": "deny", "external_directory": "deny"})
        );
    }

    #[test]
    fn opencode_limits_told_apart() {
        let now = 1_765_800_000;
        let limit = |error: &str| usage_limit(ProviderId::OpenCode, error, now);
        assert_eq!(limit("OpenCode could not finish its turn: Rate limited (provider.rate-limit). Try again in 121 seconds."), Some(Some(now + 121)));
        assert_eq!(limit("Out of credits (provider.quota)"), Some(None));
        assert_eq!(limit("Your 5-hour limit is used (provider.go-limit)"), Some(None));
        assert_eq!(limit("Budget reached (provider.budget-limit)"), Some(None));
        assert_eq!(limit("Too Many Requests (HTTP 429). Try again in 30 seconds."), Some(Some(now + 30)));
        assert_eq!(limit("Too Many Requests (HTTP 429)"), None);
        assert!(is_burst_rate_limit(ProviderId::OpenCode, "Too Many Requests (HTTP 429)"));
        for error in ["Model not found: nope/nope", "Bad key (provider.auth)", "Overloaded (provider.internal)", "Upstream (HTTP 500)"] {
            assert_eq!(limit(error), None, "{error}");
        }
        assert!(!tells_limits(ProviderId::OpenCode) && tells_limits(ProviderId::Grok));
    }

    #[test]
    fn opencode_versions_models_and_sign_in() {
        assert!(!opencode_v1_said("opencode v2.5.1\n"));
        assert!(!opencode_v1_said("\u{1b}[90mopencode v2.10.0\u{1b}[0m"));
        assert!(opencode_v1_said("1.19.6\n"));
        assert!(!opencode_v1_said(""));
        assert_eq!(version_in("opencode v2.5.1").as_deref(), Some("2.5.1"));

        // `auth list --format json`: providers with a connection that works.
        let said = r#"[
            {"id":"anthropic","name":"Anthropic","connections":[{"type":"credential","id":"crd_1","label":"work","method":"key"},{"type":"env","name":"ANTHROPIC_API_KEY"}]},
            {"id":"openai","name":"OpenAI","connections":[{"type":"credential","id":"crd_2","method":"oauth","status":{"status":"needs_auth","message":"Sign in again"}}]},
            {"id":"opencode","name":"OpenCode Zen","connections":[{"type":"credential","id":"crd_3","method":"key"}]},
            {"id":"empty","name":"Empty","connections":[]}
        ]"#;
        assert_eq!(opencode_connections(said), ["anthropic", "opencode"]);
        assert_eq!(opencode_connections("[]"), Vec::<String>::new());
        assert_eq!(opencode_connections("No authenticated integrations"), Vec::<String>::new());

        // `opencode models`: a model a line, its id split at the first `/` only.
        let listed = opencode_listed("anthropic/claude-sonnet-5-5\nopencode/big-pickle\nopenrouter/anthropic/claude-sonnet-5.5\n");
        let models: Vec<Model> = listed.iter().map(|(id, said)| opencode_model(id, said.as_ref())).collect();
        assert_eq!(
            models.iter().map(|model| model.id.as_str()).collect::<Vec<_>>(),
            ["anthropic/claude-sonnet-5-5", "opencode/big-pickle", "openrouter/anthropic/claude-sonnet-5.5"]
        );
        assert_eq!(
            models[2],
            Model {
                id: "openrouter/anthropic/claude-sonnet-5.5".into(),
                label: "openrouter/anthropic/claude-sonnet-5.5".into(),
                efforts: vec![],
                context_window: None,
                fast: false,
                default: false,
                local: false
            }
        );
        // OpenCode 1's `--verbose` says each model's variants and context under it.
        let verbose = "opencode/big-pickle\n{\n  \"id\": \"big-pickle\",\n  \"limit\": {\n    \"context\": 200000,\n    \"output\": 32000\n  },\n  \"variants\": {}\n}\nanthropic/claude-sonnet-5-5\n{\n  \"id\": \"claude-sonnet-5-5\",\n  \"limit\": {\n    \"context\": 1000000\n  },\n  \"variants\": {\n    \"max\": {},\n    \"high\": {},\n    \"weird value\": {}\n  }\n}\n";
        let models: Vec<Model> = opencode_listed(verbose).iter().map(|(id, said)| opencode_model(id, said.as_ref())).collect();
        assert_eq!(models.len(), 2);
        assert_eq!((models[0].context_window, models[0].efforts.len()), (Some(200_000), 0));
        assert_eq!((models[1].context_window, models[1].efforts.clone()), (Some(1_000_000), vec!["high".to_owned(), "max".to_owned()]));
        // OpenCode 2's server says them as a list.
        let told =
            json!({"id": "qwen3-coder", "providerID": "ollama", "variants": [{"id": "high"}, {"id": "low"}], "limit": {"context": 262144, "output": 8192}});
        assert_eq!(opencode_model("ollama/qwen3-coder", Some(&told)).efforts, ["low", "high"]);

        // The free models alone are no sign the person connected a provider of their own; another provider's model,
        // or a connected provider's own, is.
        let model = |id: &str| opencode_model(id, None);
        let free = [model("opencode/big-pickle"), model("opencode-go/kimi-k3")];
        assert!(!opencode_own(&free, &[]));
        assert!(!opencode_own(&free, &["github".to_owned()]));
        assert!(opencode_own(&free, &["opencode".to_owned()]));
        assert!(opencode_own(&[free[0].clone(), model("ollama/qwen3-coder")], &[]));
        assert!(!opencode_own(&[], &["anthropic".to_owned()]));

        // Built-in `opencode/*` and `opencode-go/*` models are hidden unless signed into that provider.
        let mixed = vec![model("mirai/qwen4"), model("opencode/big-pickle"), model("opencode/flint-40b-free"), model("opencode-go/kimi-k3")];
        let ids = |list: Vec<Model>| list.into_iter().map(|item| item.id).collect::<Vec<_>>();
        assert_eq!(ids(opencode_allowed(mixed.clone(), &[])), ["mirai/qwen4"]);
        assert_eq!(ids(opencode_allowed(mixed.clone(), &["github".to_owned()])), ["mirai/qwen4"]);
        assert_eq!(ids(opencode_allowed(mixed.clone(), &["opencode".to_owned()])), ["mirai/qwen4", "opencode/big-pickle", "opencode/flint-40b-free"]);
        assert_eq!(
            ids(opencode_allowed(mixed, &["opencode".to_owned(), "opencode-go".to_owned()])),
            ["mirai/qwen4", "opencode/big-pickle", "opencode/flint-40b-free", "opencode-go/kimi-k3"]
        );
    }

    #[test]
    fn computer_mcp_is_never_attached_in_read_access() {
        let dir = tempfile::tempdir().unwrap();
        let mcp_cfg = dir.path().join("computer-mcp.json");
        let computer = Some(ComputerEnv { port: 4321, token: "secret" });
        let make = |provider, access| Turn {
            provider,
            model: "m",
            effort: DEFAULT,
            fast: false,
            access,
            folder: dir.path(),
            extra_folders: &[],
            session: None,
            prompt: "hi",
            images: &[],
            browser: None,
            browser_mcp_config: Some(mcp_cfg.as_path()),
            bridge: None,
            computer,
            live: None,
            teammates: false,
            system: None,
            replies: Replies::Together,
            asks: true,
            sandbox: None,
        };

        let codex_read = arguments(&make(ProviderId::Codex, Access::Read)).unwrap().0.join(" ");
        assert!(!codex_read.contains(COMPUTER_MCP_NAME), "{codex_read}");
        let codex_auto = arguments(&make(ProviderId::Codex, Access::Auto)).unwrap().0.join(" ");
        assert!(codex_auto.contains(&format!("mcp_servers.{COMPUTER_MCP_NAME}.command=")), "{codex_auto}");

        let claude_read = arguments(&make(ProviderId::Claude, Access::Read)).unwrap().0.join(" ");
        assert!(!claude_read.contains(COMPUTER_MCP_NAME) && !claude_read.contains("--mcp-config"), "{claude_read}");
        let claude_auto = arguments(&make(ProviderId::Claude, Access::Auto)).unwrap().0.join(" ");
        assert!(claude_auto.contains(&format!("--allowedTools mcp__{COMPUTER_MCP_NAME}")), "{claude_auto}");
        assert!(claude_auto.contains("--mcp-config"), "{claude_auto}");
    }
}
