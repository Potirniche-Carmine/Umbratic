//! Permission questions (`Asked`), "Always allow" rules (`AllowRule`), and access decisions.
//!
//! Security-critical: rule keys, `answered_by_access`, and `may_show` are frozen.

use std::collections::HashMap;

use serde_json::{json, Map, Value};
use tokio::sync::{mpsc, oneshot};

use super::cli::{clip, cut, whole};
use super::run::{Turn, UMBRATIC_MCP_NAME};
use crate::model::{Access, AskApp, AskOption, AskQuestion};

/// Claude Code's tool that asks the person questions, answered with what they chose.
pub(crate) const ASK_USER_QUESTION: &str = "AskUserQuestion";
/// The most questions, and options to a question, that are shown; Claude Code asks at most four of each.
const MOST_ASKED: usize = 4;
/// The longest a person's answer to a question is passed on.
const ANSWER_CHARS: usize = 4000;

/// What an "Always allow" answer covers, computed by the engine from raw input, never from free-form text.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AllowRule {
    /// "app", "command", "file", or "tool".
    pub kind: String,
    /// Exact match key; never empty.
    pub key: String,
    /// Short name shown in Settings ("Calculator", "npm run build", "Write hello.txt", "add").
    pub name: String,
    /// Optional secondary text shown in Settings (command line for open-app-with-command, path for file, server for tool).
    pub detail: Option<String>,
    /// Optional app icon data URL.
    pub icon: Option<String>,
    /// Whether this rule is limited to the project it was allowed in (`false` for installed apps).
    pub project: bool,
}

impl AllowRule {
    /// Plain short name of what would be always allowed, for a tooltip (`Asking.always`).
    pub fn label(&self) -> String {
        match self.kind.as_str() {
            "command" => clip(self.detail.as_deref().unwrap_or(&self.name), 80),
            "tool" => match self.detail.as_deref().filter(|s| !s.is_empty()) {
                Some(server) => clip(&format!("{} from {server}", self.name), 80),
                None => clip(&self.name, 80),
            },
            _ => clip(&self.name, 80),
        }
    }
}

/// A CLI's question to the person whether it may use a tool, or Claude Code's own questions to choose answers to
/// (its `AskUserQuestion`). Its turn waits until it is answered; one left unanswered is over when its turn is.
pub struct Asked {
    /// What the CLI calls the question.
    pub id: String,
    /// The tool as the CLI names it to a person: "Write", "Bash".
    pub tool: String,
    /// What it would do with it, in a line: the file, the command. For questions, the first one.
    pub detail: String,
    /// The questions to choose answers to, when it asks the person rather than for a tool.
    pub questions: Option<Vec<AskQuestion>>,
    /// The app it would open, when that is what it asks.
    pub app: Option<AskApp>,
    /// What an "Always allow" answer would cover, or `None` when Always is not offered.
    pub always: Option<AllowRule>,
    to: Answers,
}

/// Where a question's answer goes.
enum Answers {
    /// To Claude Code, which reads it as a line, with what the tool was given handed back as it is.
    Claude { input: Value, to: mpsc::WeakUnboundedSender<String> },
    /// To the hook that asked for its CLI (`ask.rs`).
    Hook(oneshot::Sender<bool>),
}

pub(crate) fn text_of(value: &Value) -> Option<String> {
    value.as_str().map(str::to_owned).filter(|text| !text.is_empty())
}

pub(crate) fn file_name(path: &Value) -> String {
    let path = path.as_str().unwrap_or_default();
    path.rsplit(['/', '\\']).next().unwrap_or(path).to_owned()
}

/// What a tool this program does not know was given: the one thing it got, or all of it as its CLI wrote it.
pub(crate) fn given(input: &Value) -> Option<String> {
    let fields = input.as_object().filter(|fields| !fields.is_empty())?;
    match fields.values().collect::<Vec<_>>().as_slice() {
        [Value::String(only)] => Some(only.clone()),
        _ => Some(input.to_string()),
    }
}

/// The whole of what one of Claude Code's tools was given: the path, the search, the task.
pub(crate) fn claude_given(name: &str, input: &Value) -> Option<String> {
    let key = match name {
        "Read" | "Edit" | "Write" | "MultiEdit" => "file_path",
        "NotebookEdit" => "notebook_path",
        "Grep" | "Glob" => "pattern",
        "WebSearch" => "query",
        "WebFetch" => "url",
        "Task" | "Agent" => "prompt",
        _ => return given(input),
    };
    text_of(&input[key])
}

pub(crate) fn claude_tool(name: &str, input: &Value) -> String {
    match name {
        "Bash" | "PowerShell" => {
            text_of(&input["description"]).unwrap_or_else(|| format!("Running {}", clip(input["command"].as_str().unwrap_or_default(), 60)))
        }
        "Read" => format!("Reading {}", file_name(&input["file_path"])),
        "Edit" | "Write" | "MultiEdit" => format!("Editing {}", file_name(&input["file_path"])),
        "NotebookEdit" => format!("Editing {}", file_name(&input["notebook_path"])),
        "Grep" | "Glob" => "Searching the folder".to_owned(),
        "WebSearch" | "WebFetch" => "Searching the web".to_owned(),
        "Task" | "Agent" => text_of(&input["description"]).unwrap_or_else(|| "Working with a sub-agent".to_owned()),
        _ => format!("Using {name}"),
    }
}

/// A question as it is shown to the person: its text cut, which an answer names it by.
fn shown_question(question: &str) -> String {
    cut(question, 1000)
}

/// The questions of an `AskUserQuestion`, as they are shown: no more than are asked of a person at once, each
/// with its text, a short header, and the options to choose from (without their previews).
fn ask_questions(input: &Value) -> Vec<AskQuestion> {
    let Some(questions) = input["questions"].as_array() else { return Vec::new() };
    questions
        .iter()
        .filter_map(|question| {
            let text = shown_question(question["question"].as_str()?);
            let options = question["options"]
                .as_array()
                .map(Vec::as_slice)
                .unwrap_or_default()
                .iter()
                .filter_map(|option| {
                    let label = cut(option["label"].as_str()?, 200);
                    let description = cut(option["description"].as_str().unwrap_or_default(), 1000);
                    (!label.is_empty()).then_some(AskOption { label, description })
                })
                .take(MOST_ASKED)
                .collect();
            let header = clip(question["header"].as_str().unwrap_or_default(), 30);
            (!text.is_empty()).then(|| AskQuestion { question: text, header, options, multi_select: question["multiSelect"].as_bool().unwrap_or(false) })
        })
        .take(MOST_ASKED)
        .collect()
}

/// The person's answers as Claude Code reads them: by the full text of each question it asked, which an answer
/// names as it was shown; answers to no question it asked are left out.
fn chosen(input: &Value, answers: &HashMap<String, String>) -> Map<String, Value> {
    let mut chosen = Map::new();
    for question in input["questions"].as_array().into_iter().flatten().filter_map(|q| q["question"].as_str()) {
        let answer = answers.get(question).or_else(|| answers.get(&shown_question(question)));
        if let Some(answer) = answer.map(String::as_str).map(str::trim).filter(|a| !a.is_empty()) {
            chosen.insert(question.to_owned(), Value::String(answer.chars().take(ANSWER_CHARS).collect()));
        }
    }
    chosen
}

fn parse_mcp_name(name: &str) -> Option<(&str, &str)> {
    let (server, tool) = name.strip_prefix("mcp__")?.split_once("__")?;
    (!server.trim().is_empty() && !tool.trim().is_empty()).then_some((server, tool))
}

fn mcp_rule(provider: &str, server: &str, tool: &str) -> Option<AllowRule> {
    let (server, tool) = (server.trim(), tool.trim());
    if server.is_empty() || tool.is_empty() {
        return None;
    }
    Some(AllowRule {
        kind: "tool".to_owned(),
        key: format!("{provider}\0{server}\0{tool}"),
        name: tool.to_owned(),
        detail: Some(server.to_owned()),
        icon: None,
        project: true,
    })
}

fn command_rule(raw_command: &str, shown_detail: &str, input: &Value, extra_args: Option<&[Value]>) -> Option<AllowRule> {
    if raw_command.trim().is_empty() {
        return None;
    }
    let expected_shown = match extra_args.filter(|args| !args.is_empty()) {
        Some(args) => whole(&format!("{} {}", raw_command.trim(), Value::Array(args.to_vec()))),
        None => whole(raw_command),
    };
    if shown_detail != expected_shown {
        return None;
    }
    let mut key = raw_command.to_owned();
    if let Some(args) = extra_args.filter(|args| !args.is_empty()) {
        key.push_str("\0args=");
        key.push_str(&Value::Array(args.to_vec()).to_string());
    }
    for cwd_key in ["cwd", "Cwd", "working_directory", "workingDirectory", "workdir"] {
        if let Some(cwd) = input[cwd_key].as_str().filter(|s| !s.trim().is_empty()) {
            key.push_str("\0cwd=");
            key.push_str(cwd);
            break;
        }
    }
    let unsandboxed =
        ["dangerouslyDisableSandbox", "BypassSandbox", "bypassSandbox", "bypass_sandbox", "with_escalated_permissions", "withEscalatedPermissions"]
            .iter()
            .any(|flag| input[*flag].as_bool() == Some(true));
    if unsandboxed {
        key.push_str("\0unsandboxed=1");
    }
    for perm_key in ["sandbox_permissions", "sandboxPermissions"] {
        if let Some(perm) = input[perm_key].as_str().filter(|s| !s.trim().is_empty()) {
            key.push_str("\0sandbox=");
            key.push_str(perm);
            break;
        }
    }
    Some(AllowRule { kind: "command".to_owned(), key, name: expected_shown, detail: None, icon: None, project: true })
}

fn file_rule(raw_tool: &str, display_tool: &str, raw_path: &str, shown_detail: &str) -> Option<AllowRule> {
    if raw_tool.trim().is_empty() || raw_path.trim().is_empty() || shown_detail != whole(raw_path) {
        return None;
    }
    let short = raw_path.rsplit(['/', '\\']).next().filter(|s| !s.is_empty()).unwrap_or(raw_path);
    let label_tool = if display_tool.trim().is_empty() { raw_tool } else { display_tool };
    Some(AllowRule {
        kind: "file".to_owned(),
        key: format!("{raw_tool}\0{raw_path}"),
        name: format!("{label_tool} {short}"),
        detail: Some(raw_path.to_owned()),
        icon: None,
        project: true,
    })
}

/// Computes the "Always allow" rule for an ACP permission prompt from its raw fields, never from free-form titles.
pub(crate) fn acp_allow_rule(
    provider_name: &str,
    (name, kind): (&str, &str),
    raw_input: &Value,
    locations: &[String],
    (display_tool, shown_detail): (&str, &str),
) -> Option<AllowRule> {
    let provider = match provider_name {
        "Antigravity" => "antigravity",
        "Grok Build" | "Grok" => "grok",
        "OpenCode" => "opencode",
        other => other,
    };
    if name == "call_mcp_tool" {
        let obj = raw_input.as_object()?;
        let server = obj.get("ServerName").or_else(|| obj.get("serverName")).and_then(Value::as_str)?;
        let tool = obj.get("ToolName").or_else(|| obj.get("toolName")).and_then(Value::as_str)?;
        return mcp_rule(provider, server, tool);
    }
    if let Some((server, tool)) = parse_mcp_name(name) {
        return mcp_rule(provider, server, tool);
    }
    // A command is shown before any file it names, with the arguments a CLI gives apart from it.
    if kind == "execute" {
        let raw_cmd = ["command", "CommandLine", "cmd"].iter().find_map(|k| raw_input[*k].as_str().filter(|s| !s.trim().is_empty()))?;
        return command_rule(raw_cmd, shown_detail, raw_input, raw_input["args"].as_array().map(Vec::as_slice));
    }
    if matches!(kind, "read" | "edit" | "delete" | "move") {
        let raw_tool = if !name.trim().is_empty() { name.trim() } else { kind };
        let path = match locations {
            [only] => Some(only.as_str()),
            [] => ["path", "file_path", "filePath", "target_file", "AbsolutePath", "TargetFile", "Path"]
                .iter()
                .find_map(|k| raw_input[*k].as_str().filter(|s| !s.trim().is_empty())),
            _ => None,
        }?;
        return file_rule(raw_tool, display_tool, path, shown_detail);
    }
    None
}

impl Asked {
    /// Claude Code's question, as it writes it to the host that answers for the person.
    pub(crate) fn read(event: &Value, to: mpsc::WeakUnboundedSender<String>) -> Option<Asked> {
        let request = &event["request"];
        if request["subtype"] != "can_use_tool" {
            return None;
        }
        let name = request["tool_name"].as_str()?;
        let input = request["input"].clone();
        let questions = Some(ask_questions(&input)).filter(|q| name == ASK_USER_QUESTION && !q.is_empty());
        if let Some(questions) = questions {
            return Some(Asked {
                id: event["request_id"].as_str()?.to_owned(),
                tool: name.to_owned(),
                detail: clip(&questions[0].question, 300),
                questions: Some(questions),
                app: None,
                always: None,
                to: Answers::Claude { input, to },
            });
        }
        let detail = match name {
            "Bash" | "PowerShell" => text_of(&input["command"]),
            _ => claude_given(name, &input),
        };
        let shown_detail = whole(&detail.or_else(|| text_of(&request["description"])).unwrap_or_default());
        let always = match name {
            "AskUserQuestion" | "ExitPlanMode" | "apply_patch" => None,
            "Bash" | "PowerShell" => input["command"].as_str().and_then(|cmd| command_rule(cmd, &shown_detail, &input, None)),
            "Read" | "Edit" | "Write" | "MultiEdit" => input["file_path"].as_str().and_then(|path| file_rule(name, name, path, &shown_detail)),
            "NotebookEdit" => input["notebook_path"].as_str().and_then(|path| file_rule(name, name, path, &shown_detail)),
            _ => parse_mcp_name(name).and_then(|(server, tool)| mcp_rule("claude", server, tool)),
        };
        Some(Asked {
            id: event["request_id"].as_str()?.to_owned(),
            tool: text_of(&request["display_name"]).unwrap_or_else(|| name.to_owned()),
            detail: shown_detail,
            questions: None,
            app: None,
            always,
            to: Answers::Claude { input, to },
        })
    }

    /// Codex's question, as it writes it to its `PermissionRequest` hook: a command, or a tool with what Codex
    /// would ask a person about it.
    pub(crate) fn by_codex(event: &Value, to: oneshot::Sender<bool>) -> Option<Asked> {
        let tool = event["tool_name"].as_str()?;
        let input = &event["tool_input"];
        // Only a shell command or a patch is all of what is run; any other tool is shown everything it was given.
        let command = text_of(&input["command"]).filter(|_| tool == "Bash" || tool == "apply_patch");
        let shown_detail = whole(&command.or_else(|| given(input)).unwrap_or_default());
        let always = match tool {
            "Bash" => input["command"].as_str().and_then(|cmd| command_rule(cmd, &shown_detail, input, None)),
            "apply_patch" => None,
            _ => parse_mcp_name(tool).and_then(|(server, name)| mcp_rule("codex", server, name)),
        };
        // Codex gives its questions no name of their own.
        Some(Asked { id: crate::link::fresh_token(), tool: tool.to_owned(), detail: shown_detail, questions: None, app: None, always, to: Answers::Hook(to) })
    }

    /// An ACP CLI's permission question (`session/request_permission`): answered over the ACP stream.
    pub(crate) fn by_acp(id: String, tool: String, detail: String, always: Option<AllowRule>, to: oneshot::Sender<bool>) -> Asked {
        Asked { id, tool, detail, questions: None, app: None, always, to: Answers::Hook(to) }
    }

    /// Host-enforced approval for opening an app, or using an open one, via `umbratic_computer` in `Access::Auto`.
    pub(crate) fn by_computer(id: String, (tool, detail): (&str, String), app: AskApp, always: Option<AllowRule>, to: oneshot::Sender<bool>) -> Asked {
        Asked { id, tool: tool.to_owned(), detail, questions: None, app: Some(app), always, to: Answers::Hook(to) }
    }

    /// Tells the CLI the person's answer: to questions, what they chose for each, by its text; without any, or not
    /// allowed, the questions are dismissed. False when its turn is over.
    pub fn answer(self, allow: bool, answers: Option<&HashMap<String, String>>) -> bool {
        match self.to {
            Answers::Claude { input, to } => {
                let said = if self.questions.is_some() {
                    match answers.filter(|_| allow).map(|a| chosen(&input, a)).filter(|c| !c.is_empty()) {
                        Some(chosen) => json!({"behavior": "allow", "updatedInput": {"questions": input["questions"], "answers": chosen}}),
                        None => json!({"behavior": "deny", "message": "The person dismissed the question."}),
                    }
                } else if allow {
                    json!({"behavior": "allow", "updatedInput": input})
                } else {
                    json!({"behavior": "deny", "message": "The person did not allow it."})
                };
                let line = json!({"type": "control_response", "response": {"subtype": "success", "request_id": self.id, "response": said}});
                to.upgrade().is_some_and(|to| to.send(format!("{line}\n")).is_ok())
            }
            Answers::Hook(to) => to.send(allow).is_ok(),
        }
    }
}

/// Whether a turn's CLI asks the person before it uses a tool that needs a yes, instead of going without it: Claude
/// Code and Codex on Auto, where the engine shows the question (`Turn::asks`). On Read nothing that needs a yes is
/// done, and Full access asks nothing.
pub(crate) fn asks_person(turn: &Turn) -> bool {
    turn.asks && turn.access == Access::Auto
}

/// Whether Claude Code asks its host, Umbratic, on its own stream: on any access where the engine shows what is
/// asked, for its questions to the person (`AskUserQuestion`) reach the person whatever the access.
pub(crate) fn claude_asks_host(turn: &Turn) -> bool {
    turn.asks
}

/// The answer a turn's access gives by itself to what Claude Code asks, which the person is then not shown: on
/// Full every tool is allowed, on Read none; on Auto, and for questions to the person, the person answers.
pub(crate) fn answered_by_access(access: Access, asked: &Asked) -> Option<bool> {
    match access {
        _ if asked.questions.is_some() => None,
        Access::Auto => None,
        Access::Full => Some(true),
        Access::Read => Some(false),
    }
}

/// Whether what a Claude Code or Grok Build tool gives back may hold a picture, so its step waits for it: a file read
/// of a picture, or a tool of an MCP server ("mcp__server__tool", "server__tool") other than Umbratic's own, whose
/// tools can take a long while.
pub(crate) fn may_show(name: &str, path: Option<&str>, read: bool) -> bool {
    let server = name.strip_prefix("mcp__").unwrap_or(name).split_once("__").map(|(server, _)| server);
    (read && path.is_some_and(super::events::picture_path)) || server.is_some_and(|s| !s.is_empty() && s != UMBRATIC_MCP_NAME)
}
