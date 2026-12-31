//! One typed `Event` enum, edge wire parsers for Claude & Codex, and one `Progress` state machine shared with ACP.

use std::collections::{HashMap, HashSet, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use serde::de::DeserializeOwned;
use serde::{Deserialize, Deserializer};
use serde_json::Value;

use super::cli::{clip, hands_out_work, named_act};
use super::limits::claude_limits;
use super::rules::{claude_given, claude_tool, may_show, text_of, Asked, ASK_USER_QUESTION};
use crate::model::{Limit, ProviderId, StepAct, StepKind, DEFAULT};

pub(crate) fn null_default<'de, D: Deserializer<'de>, T: Default + DeserializeOwned>(d: D) -> Result<T, D::Error> {
    Ok(Option::<T>::deserialize(d)?.unwrap_or_default())
}

/// Token and prompt-cache counts reported by a CLI during or at the end of a turn.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct TurnUsage {
    /// Total input tokens filling the context window on the latest model call (including cached tokens).
    pub context_tokens: u64,
    /// Input tokens served from the provider's prompt cache on the latest model call.
    pub cached_tokens: u64,
    /// Model context window capacity when reported by the CLI (e.g. Claude/Grok `modelUsage.*.contextWindow`).
    pub context_window: Option<u64>,
}

/// What a turn says while it runs.
pub enum Heard {
    /// A few words on what the agent is doing.
    Doing(String),
    /// One or more things the agent did, batched for its log.
    Did(Vec<Did>),
    /// How much of the account's usage limits is used.
    Limits(Vec<Limit>),
    /// Live context window and cache-hit token usage reported during or after a model call.
    Usage(TurnUsage),
    /// Live tokens-per-second speed reported incrementally for a local model turn.
    Speed(f64),
    /// An answer of a turn that goes on after it (`Turn::apart`), or what the agent wrote just before it handed out or
    /// collected work (`hands_out_work`) or asked the person its questions: told as it was given, and no part of the
    /// reply.
    Said(String),
    /// The CLI asks the person whether it may use a tool, or a question of its own, and waits for the answer
    /// (`Turn::asks`).
    Asks(Asked),
    /// The CLI asks that no longer: the question of this id is over, unanswered.
    Unasked(String),
    /// The CLI created or resumed this session id, reported as soon as it is known so interrupting mid-turn can resume it.
    Session(String),
    /// Live streaming response text as the model writes (empty string clears the live preview).
    Stream(String),
}

/// One thing an agent did in a turn: something it wrote on the way, a tool it used, what a command printed.
#[derive(Clone, Debug, PartialEq)]
pub struct Did {
    pub kind: StepKind,
    pub body: String,
    pub detail: Option<String>,
    /// The id its CLI gave a tool call that started a sub-agent of the CLI's own or a command in the background.
    pub call: Option<String>,
    /// The `call` that started the CLI's own sub-agent this was done by.
    pub within: Option<String>,
    /// On a tool: what kind of thing it did.
    pub act: Option<StepAct>,
    /// On a tool: the pictures it looked at, which the store keeps a copy of with the step.
    pub seen: Vec<Seen>,
}

impl Did {
    /// Something the agent wrote, as a step of its own: what a turn told by itself (`Heard::Said`) where it is not shown
    /// as a message.
    pub fn wrote(body: String) -> Did {
        Did { kind: StepKind::Text, body, detail: None, call: None, within: None, act: None, seen: Vec::new() }
    }

    /// Whether this is something the agent wrote that its `answer` says too. A long one is kept cut short, with an
    /// ellipsis for the rest: it is the answer's when the answer has what was kept. An ellipsis the agent wrote
    /// itself is part of what it wrote.
    fn said_in(&self, answer: &str) -> bool {
        if self.within.is_some() || self.kind != StepKind::Text {
            return false;
        }
        let body = if self.body.chars().count() > TEXT_STEP_CAP { self.body.strip_suffix('…').unwrap_or(&self.body) } else { &self.body };
        answer.contains(body)
    }
}

/// A picture a tool looked at, as its CLI told it: the bytes its result held, or the file it read.
#[derive(Clone, Debug, PartialEq)]
pub enum Seen {
    Bytes { data: Vec<u8>, media_type: String },
    File(PathBuf),
}

/// At most this many pictures of one turn's steps are kept.
pub const STEP_PICTURES: usize = 8;
/// A picture larger than this is not kept with its step.
pub const STEP_PICTURE_BYTES: usize = 4 << 20;
/// The most of a command's output that is kept: its end, where the result is.
pub(crate) const OUTPUT: usize = 4000;
/// The most that is kept of what a tool was given.
const DETAIL: usize = 2000;
/// The most of an intermediate text step kept in the activity log (prevents megabyte commentary dumps from bloating SQLite).
pub(crate) const TEXT_STEP_CAP: usize = 8000;

/// Whether a path names a picture, by its extension.
pub(crate) fn picture_path(path: &str) -> bool {
    let ext = Path::new(path).extension().and_then(|e| e.to_str()).unwrap_or_default();
    matches!(ext.to_ascii_lowercase().as_str(), "png" | "jpg" | "jpeg" | "gif" | "webp")
}

/// The pictures in what a tool gave back, in each shape the CLIs write one: Claude Code's (`source.data`), MCP's
/// (`data` and `mimeType`), Grok Build's (that, inside a `content` block) and OpenCode's (a `data:` URL as `uri` or
/// `url`). One larger than `STEP_PICTURE_BYTES` is left out unread.
pub(crate) fn pictures_in(result: &Value) -> Vec<Seen> {
    let blocks: Vec<&Value> = match result {
        Value::Array(b) => b.iter().collect(),
        Value::Object(_) => vec![result],
        Value::Null | Value::Bool(_) | Value::Number(_) | Value::String(_) => return Vec::new(),
    };
    blocks
        .into_iter()
        .filter_map(|raw| {
            let b = if raw["type"] == "content" { &raw["content"] } else { raw };
            let (data, media) = match b["type"].as_str()? {
                "image" => (
                    b["source"]["data"].as_str().or(b["data"].as_str())?,
                    b["source"]["media_type"].as_str().or(b["mimeType"].as_str()).or(b["media_type"].as_str())?,
                ),
                "file" => b["uri"].as_str().or(b["url"].as_str())?.strip_prefix("data:")?.split_once(";base64,").map(|(m, d)| (d, m))?,
                _ => return None,
            };
            (media.starts_with("image/") && data.len() <= STEP_PICTURE_BYTES / 3 * 4 + 4)
                .then(|| crate::store::decode_base64(data).ok().map(|data| Seen::Bytes { data, media_type: media.to_owned() }))?
        })
        .collect()
}

pub(crate) fn u64_of(value: &Value, keys: &[&str]) -> u64 {
    keys.iter().find_map(|k| value[*k].as_u64()).unwrap_or(0)
}

/// Extracts context size (`input + cache_read + cache_creation`) and cache-read tokens from an Anthropic/Grok usage block.
pub(crate) fn additive_usage(usage: &Value) -> Option<(u64, u64)> {
    let input = u64_of(usage, &["input_tokens", "inputTokens"]);
    let cached = u64_of(usage, &["cache_read_input_tokens", "cacheReadInputTokens", "cache_read_tokens"]);
    let create = u64_of(usage, &["cache_creation_input_tokens", "cacheCreationInputTokens"]);
    let total = input + cached + create;
    (total > 0).then_some((total, cached))
}

#[derive(Deserialize)]
struct ModelUsageEntry {
    #[serde(default, rename = "contextWindow")]
    context_window: Option<u64>,
    #[serde(default, alias = "inputTokens", alias = "input_tokens", deserialize_with = "null_default")]
    input: u64,
    #[serde(default, alias = "cacheReadInputTokens", alias = "cache_read_input_tokens", deserialize_with = "null_default")]
    cache_read: u64,
    #[serde(default, alias = "cacheCreationInputTokens", alias = "cache_creation_input_tokens", deserialize_with = "null_default")]
    cache_create: u64,
}

/// Reads the primary model's `contextWindow` from a `modelUsage` object (Claude Code & Grok Build).
/// When a CLI also invoked a smaller helper/sub-agent model (e.g. Haiku alongside Opus), matches `model_hint`
/// first and otherwise picks the entry that consumed the most input tokens (not whichever key sorts first alphabetically).
fn model_usage_window(map: &HashMap<String, ModelUsageEntry>, hint: &str) -> Option<u64> {
    let entries: Vec<(&str, u64, u64)> =
        map.iter().filter_map(|(n, e)| Some((n.as_str(), e.context_window.filter(|&w| w > 0)?, e.input + e.cache_read + e.cache_create))).collect();
    let hint = hint.trim().to_ascii_lowercase();
    let pick = |filter_hint: bool| {
        entries.iter().filter(|(n, _, _)| !filter_hint || n.to_ascii_lowercase().contains(&hint)).max_by_key(|(_, w, t)| (*t, *w)).map(|(_, w, _)| *w)
    };
    (!hint.is_empty() && hint != DEFAULT).then(|| pick(true)).flatten().or_else(|| pick(false))
}

// ---------------------------------------------------------------------------
// State enums & Progress
// ---------------------------------------------------------------------------

/// Where a task of a to-do list is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Doing {
    Pending,
    Started,
    Done,
}

impl Doing {
    pub(crate) fn of(status: &str) -> Doing {
        match status {
            "in_progress" | "in-progress" | "inProgress" | "active" => Doing::Started,
            "completed" | "done" | "complete" | "cancelled" => Doing::Done,
            _ => Doing::Pending,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ApartKind {
    Command,
    SubAgent,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum BgKind {
    Bash,
    Agent,
    Other,
}

impl BgKind {
    pub(crate) fn of(kind: &str) -> Self {
        match kind {
            "local_bash" => Self::Bash,
            "local_agent" => Self::Agent,
            _ => Self::Other,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct BackgroundTask {
    pub id: String,
    pub kind: BgKind,
    pub description: String,
}

#[derive(Default)]
pub(crate) enum StatusState {
    #[default]
    None,
    Pending(String),
    Told(String),
}

#[derive(Default)]
pub(crate) enum PreToolBuffer {
    #[default]
    None,
    Holding {
        text: String,
        steps: Vec<Did>,
    },
}

/// An agent's to-do list as its CLI's session has told it so far.
#[derive(Clone, Default)]
pub(crate) struct Tasks {
    /// Each list told whole (Claude Code's `TodoWrite`, Codex's plan, OpenCode's `todowrite`), by the sub-agent call it
    /// is of ("" for the agent's own): each task's title and where it is.
    pub lists: Vec<(String, Vec<(String, Doing)>)>,
    /// The titles of tasks added one by one (Claude Code's `TaskCreate`), by the number its CLI gave each.
    pub titled: Vec<(String, String)>,
    /// The tasks being added, by the id of the call adding them, until the CLI says the number it gave each.
    pub adding: Vec<(String, String)>,
}

/// The to-do lists of the sessions run lately, by session, so a turn that continues one knows its list.
static TASK_LISTS: Mutex<VecDeque<(String, Tasks)>> = Mutex::new(VecDeque::new());
/// How many sessions' to-do lists are kept.
const TASK_SESSIONS: usize = 64;
/// How many tasks added one by one keep their title, the newest.
const TASKS_KEPT: usize = 200;

pub(crate) fn remembered_tasks(session: Option<&str>) -> Tasks {
    let Some(session) = session else { return Tasks::default() };
    TASK_LISTS.lock().unwrap_or_else(|p| p.into_inner()).iter().find(|(id, _)| id == session).map(|(_, t)| t.clone()).unwrap_or_default()
}

pub(crate) fn remember_tasks(session: Option<&str>, tasks: Tasks) {
    let Some(session) = session else { return };
    if tasks.lists.is_empty() && tasks.titled.is_empty() {
        return;
    }
    let mut kept = TASK_LISTS.lock().unwrap_or_else(|p| p.into_inner());
    kept.retain(|(id, _)| id != session);
    kept.push_back((session.to_owned(), tasks));
    while kept.len() > TASK_SESSIONS {
        kept.pop_front();
    }
}

/// A task's title as a list or a call gives it: its first line, a few words long at most.
pub(crate) fn task_title(item: &Value) -> Option<String> {
    ["content", "subject", "text", "title", "step", "description"].iter().find_map(|k| text_of(&item[*k])).map(|t| clip(&t, 80))
}

/// A to-do list a tool was given whole, as its `todos`: each task's title and where it is. None for a tool given none.
pub(crate) fn todos(input: &Value) -> Option<Vec<(String, Doing)>> {
    let list = input["todos"].as_array()?;
    Some(list.iter().filter_map(|item| Some((task_title(item)?, Doing::of(item["status"].as_str().unwrap_or_default())))).collect())
}

// ---------------------------------------------------------------------------
// Shared Event enum (consumed by Progress for Claude, Codex, and ACP)
// ---------------------------------------------------------------------------

pub(crate) enum ToolMode {
    Plain,
    Command,
    BackgroundCommand { desc: String, track_bg: bool },
    SubAgent,
    WaitPicture,
}

pub(crate) enum Event {
    Session(String),
    Limits(Vec<Limit>),
    Usage {
        tokens: u64,
        cached: u64,
        window: Option<u64>,
        fallback: bool,
    },
    Window(u64),
    Idle(bool),
    Thinking,
    Doing(String),
    /// Streamed text chunk (ACP): flushes held pre-tool commentary once post-tool text arrives.
    StreamChunk(String),
    /// Complete text block (Claude assistant text, or Codex completed agent_message).
    Text {
        text: String,
        within: Option<String>,
        set_reply: bool,
    },
    /// Tool call starting (Claude tool_use, ACP tool_call).
    ToolStart {
        id: Option<String>,
        doing: String,
        detail: Option<String>,
        act: StepAct,
        within: Option<String>,
        mode: ToolMode,
        hands_work: bool,
        asks_user: bool,
        raw_command: bool,
        dedup_and_hold: bool,
    },
    /// Tool result / completion (Claude tool_result, ACP tool_call_update).
    ToolResult {
        id: String,
        output: String,
        pictures: Vec<Seen>,
        failed: bool,
        within: Option<String>,
    },
    /// One-shot completed tool (Codex item.completed).
    ToolDone {
        doing: String,
        detail: Option<String>,
        act: StepAct,
        raw_command: bool,
        output: Option<String>,
        pictures: Vec<Seen>,
        hands_work: bool,
    },
    TaskList {
        of: String,
        items: Vec<(String, Doing)>,
        doing: Option<String>,
    },
    TaskCreate {
        call_id: String,
        title: String,
        within: Option<String>,
    },
    TaskUpdate {
        id: String,
        subject: Option<String>,
        status: Option<StepAct>,
        within: Option<String>,
    },
    BackgroundTasks(Vec<BackgroundTask>),
    TaskEnded {
        call_id: String,
        status: String,
        summary: Option<String>,
        printed: Option<String>,
        remove_bg: bool,
    },
    Answer {
        text: String,
        error: Option<String>,
    },
    Error(String),
}

/// What a turn has said so far.
#[derive(Default)]
pub(crate) struct Progress {
    pub session: Option<String>,
    pub text: Option<String>,
    /// Each answer of the turn that is not told yet, in order: more than one for a CLI that answers and works on.
    pub answers: Vec<String>,
    pub error: Option<String>,
    /// The agent used a tool since it last wrote, so what it writes next starts its answer over.
    pub paused: bool,
    /// What the CLI just said of the account's limits.
    pub limits: Option<Vec<Limit>>,
    /// Latest per-call token and cache usage to emit to the caller.
    pub usage: Option<TurnUsage>,
    /// Last seen context window size and latest known token count within this turn.
    pub last_usage: Option<TurnUsage>,
    /// What the agent did that is not told yet.
    pub did: Vec<Did>,
    /// The commands whose output is still to come, by the id their CLI gave the call.
    pub commands: HashSet<String>,
    /// The tool calls already in `did`, for a CLI that says a call more than once.
    pub logged: HashSet<String>,
    /// The steps of tool calls whose result may hold a picture (`may_show`), by the id their CLI gave the call: each
    /// goes in `did` once its result has come.
    pub looking: Vec<(String, Did)>,
    /// How many pictures this turn's steps have kept, up to `STEP_PICTURES`.
    pub pictures: usize,
    /// Grok Build / ACP pre-tool commentary plus any tool steps after it, held until post-tool text confirms it is not the reply.
    pub pre_tool: PreToolBuffer,
    /// The folder the turn works in. A path inside it is told from there.
    pub folder: PathBuf,
    /// Requested model alias or id for this turn, used to match the main seat inside multi-model `modelUsage` maps.
    pub model: String,
    /// The agent's to-do list as its session last told it, for what a change to it added, started or completed.
    pub tasks: Tasks,
    /// The tool calls whose work goes on apart from the call, until their CLI says it ended: a sub-agent of the CLI's
    /// own, or a command left in the background (`true`).
    pub apart: HashMap<String, ApartKind>,
    /// What runs in the background now, as the CLI says: each one's id, kind (`local_bash`, `local_agent`) and
    /// description.
    pub background: Vec<BackgroundTask>,
    /// The agent's own last word was what it wrote, or its answer: until it does something more, it only waits for
    /// what runs in the background.
    pub idle: bool,
    /// What the agent wrote to the person just before it first handed out or collected work in this turn
    /// (`hands_work`), or asked `AskUserQuestion`, until it is told (`Heard::Said`); then `Told` keeps it so the reply
    /// does not say it again.
    pub status_state: StatusState,
}

impl Progress {
    pub(crate) fn wrote(&mut self, text: &str) {
        let trimmed = text.trim();
        if trimmed.is_empty() {
            return;
        }
        let body = match trimmed.char_indices().nth(TEXT_STEP_CAP) {
            Some((end, _)) => format!("{}…", &trimmed[..end]),
            None => trimmed.to_owned(),
        };
        self.did.push(Did::wrote(body));
    }

    /// A tool the agent used: `doing` is the few words shown as it works, `given` the whole of what the tool got, with
    /// a path in the turn's folder told from the folder, and `act` what kind of thing it did.
    fn used(&mut self, doing: &str, given: Option<String>, act: StepAct, raw_command: bool) {
        let given = if raw_command {
            given
        } else {
            given.map(|g| {
                g.lines()
                    .map(|line| match Path::new(line).strip_prefix(&self.folder) {
                        Ok(inside) if !inside.as_os_str().is_empty() => inside.display().to_string(),
                        _ => line.to_owned(),
                    })
                    .collect::<Vec<_>>()
                    .join("\n")
            })
        };
        let given = given.as_deref().unwrap_or_default();
        let detail = (!given.is_empty() && !doing.ends_with(given)).then(|| match given.char_indices().nth(DETAIL) {
            Some((end, _)) => format!("{}…", &given[..end]),
            None => given.to_owned(),
        });
        self.did.push(Did { kind: StepKind::Tool, body: doing.to_owned(), detail, call: None, within: None, act: Some(act), seen: Vec::new() });
    }

    pub(crate) fn printed(&mut self, output: &str) {
        let output = output.trim_end();
        if output.trim().is_empty() {
            return;
        }
        let body = match output.char_indices().rev().nth(OUTPUT) {
            Some((before, letter)) => format!("…{}", &output[before + letter.len_utf8()..]),
            None => output.to_owned(),
        };
        self.did.push(Did { kind: StepKind::Output, body, detail: None, call: None, within: None, act: None, seen: Vec::new() });
    }

    /// A task the agent added to its to-do list, started or completed, as a line of its own: "Added task Fix the login".
    fn task(&mut self, act: StepAct, title: &str) {
        let verb = match act {
            StepAct::TaskAdded => "Added task",
            StepAct::TaskStarted => "Started task",
            StepAct::TaskCompleted
            | StepAct::Read
            | StepAct::Edit
            | StepAct::Run
            | StepAct::Search
            | StepAct::Web
            | StepAct::Agent
            | StepAct::AgentDone
            | StepAct::Other => "Completed task",
        };
        self.did.push(Did { kind: StepKind::Tool, body: format!("{verb} {title}"), detail: None, call: None, within: None, act: Some(act), seen: Vec::new() });
    }

    /// A to-do list told whole, for the agent or for the sub-agent call `of` ("" for the agent's own): against the list
    /// as it was last told, the tasks it adds, then those it completes, then those it starts. A list that changes
    /// nothing goes in no line.
    fn listed(&mut self, of: &str, list: Vec<(String, Doing)>) {
        let at = self.tasks.lists.iter().position(|(key, _)| key == of);
        let before = at.map(|at| std::mem::take(&mut self.tasks.lists[at].1)).unwrap_or_default();
        let (mut added, mut completed, mut started) = (Vec::new(), Vec::new(), Vec::new());
        for (title, doing) in &list {
            let then = before.iter().find(|(was, _)| was == title).map(|(_, d)| *d);
            if then.is_none() {
                added.push(title.clone());
            }
            if then.unwrap_or(Doing::Pending) != *doing {
                match doing {
                    Doing::Done => completed.push(title.clone()),
                    Doing::Started => started.push(title.clone()),
                    Doing::Pending => {}
                }
            }
        }
        for (act, titles) in [(StepAct::TaskAdded, added), (StepAct::TaskCompleted, completed), (StepAct::TaskStarted, started)] {
            for title in titles {
                self.task(act, &title);
            }
        }
        match at {
            Some(at) => self.tasks.lists[at].1 = list,
            None => self.tasks.lists.push((of.to_owned(), list)),
        }
    }

    /// What Claude Code said back to the call that added a task: the number it gave the task, by which later changes
    /// to it name it.
    fn task_numbered(&mut self, call: &str, said: &str) {
        let Some(at) = self.tasks.adding.iter().position(|(id, _)| id == call) else { return };
        let (_, title) = self.tasks.adding.remove(at);
        let number: String = said.split("Task #").nth(1).unwrap_or_default().chars().take_while(char::is_ascii_digit).collect();
        if !number.is_empty() {
            self.tasks.titled.retain(|(kept, _)| *kept != number);
            self.tasks.titled.push((number, title));
            let over = self.tasks.titled.len().saturating_sub(TASKS_KEPT);
            self.tasks.titled.drain(..over);
        }
    }

    /// The pictures the step `at` in `did` looked at, as many as the turn has room for.
    fn saw(&mut self, at: usize, pictures: Vec<Seen>) {
        let room = STEP_PICTURES.saturating_sub(self.pictures);
        let Some(step) = self.did.get_mut(at) else { return };
        let before = step.seen.len();
        step.seen.extend(pictures.into_iter().take(room));
        self.pictures += step.seen.len() - before;
    }

    fn looked_seen(&mut self, id: &str, pictures: Vec<Seen>) -> bool {
        let Some(at) = self.looking.iter().position(|(call, _)| call == id) else { return false };
        let (_, step) = self.looking.remove(at);
        self.did.push(step);
        self.saw(self.did.len() - 1, pictures);
        true
    }

    fn tag_within_and_hold(&mut self, from: usize, within: Option<&str>) {
        if let Some(within) = within {
            for did in &mut self.did[from..] {
                did.within = Some(within.to_owned());
            }
        }
        if let PreToolBuffer::Holding { steps, .. } = &mut self.pre_tool {
            steps.extend(self.did.drain(from..));
        }
    }

    fn take_status(&mut self, only_first: bool) {
        let blocked = if only_first { !matches!(self.status_state, StatusState::None) } else { matches!(self.status_state, StatusState::Pending(_)) };
        if blocked {
            return;
        }
        if only_first {
            if let PreToolBuffer::Holding { text, steps } = std::mem::take(&mut self.pre_tool) {
                self.status_state = StatusState::Pending(text);
                self.did.extend(steps);
                self.text = None;
                return;
            }
        }
        if self.did.last().is_some_and(|did| did.kind == StepKind::Text && did.within.is_none()) {
            if let Some(did) = self.did.pop() {
                self.status_state = StatusState::Pending(did.body);
            }
        }
    }

    /// The status to tell now, if there is one, kept as told.
    pub(crate) fn status(&mut self) -> Option<String> {
        if !matches!(self.status_state, StatusState::Pending(_)) {
            return None;
        }
        let StatusState::Pending(status) = std::mem::replace(&mut self.status_state, StatusState::None) else { return None };
        self.status_state = StatusState::Told(status.clone());
        Some(status)
    }

    pub(crate) fn status_was_told(&self) -> bool {
        matches!(self.status_state, StatusState::Told(_))
    }

    /// The reply, less what the status already told: a CLI may give the words it wrote before its last tool as its
    /// answer too.
    pub(crate) fn untold(&self, reply: &str) -> bool {
        match &self.status_state {
            StatusState::Told(told) => told.trim() != reply.trim(),
            StatusState::None | StatusState::Pending(_) => true,
        }
    }

    fn flush_pre_tool(&mut self, keep_text: bool) {
        if let PreToolBuffer::Holding { text, steps } = std::mem::take(&mut self.pre_tool) {
            if keep_text {
                self.wrote(&text);
            }
            self.did.extend(steps);
        }
    }

    /// The answers to tell by themselves now (`Turn::apart`). The newest is kept for the reply, unless the CLI
    /// `reads_on` after it: then it is told too, and the reply is whatever it answers next, or nothing.
    pub(crate) fn apart(&mut self, reads_on: bool) -> Vec<String> {
        let upto = self.answers.len().saturating_sub(usize::from(!reads_on));
        let drained: Vec<String> = self.answers.drain(..upto).collect();
        drained.into_iter().filter(|a| self.untold(a)).collect()
    }

    /// The steps to tell now. What the agent wrote last is kept back: it may be its answer, which is told as the reply.
    pub(crate) fn ready(&mut self) -> Vec<Did> {
        let kept = self.did.iter().rev().take_while(|did| did.kind == StepKind::Text).count();
        self.did.drain(..self.did.len() - kept).collect()
    }

    /// What is left to tell when the turn has ended: what the agent wrote last, unless its answer says it. A turn
    /// that failed has no answer, so all of it is told.
    pub(crate) fn rest(&mut self) -> Vec<Did> {
        self.flush_pre_tool(self.error.is_some());
        self.did.extend(self.looking.drain(..).map(|(_, step)| step));
        let answer = self.text.as_deref().filter(|_| self.error.is_none()).unwrap_or_default();
        std::mem::take(&mut self.did).into_iter().filter(|did| !did.said_in(answer)).collect()
    }

    /// What the agent waits for, in a few words, while all it does is wait for what runs in the background.
    pub(crate) fn waiting(&self) -> Option<String> {
        (self.idle && !self.background.is_empty()).then(|| waiting_for(&self.background))
    }

    pub(crate) fn record_usage(&mut self, context_tokens: u64, cached_tokens: u64, context_window: Option<u64>) {
        let window = context_window.filter(|&n| n > 0).or(self.last_usage.and_then(|u| u.context_window));
        let next = TurnUsage { context_tokens, cached_tokens: cached_tokens.min(context_tokens), context_window: window };
        (self.last_usage, self.usage) = (Some(next), Some(next));
    }

    pub(crate) fn record_window(&mut self, window: u64) {
        if window == 0 {
            return;
        }
        let mut next = self.last_usage.unwrap_or_default();
        if next.context_window != Some(window) {
            next.context_window = Some(window);
            (self.last_usage, self.usage) = (Some(next), Some(next));
        }
    }

    /// ONE state machine consuming `Event` for Claude, Codex, and ACP.
    pub(crate) fn apply(&mut self, event: Event) -> Option<String> {
        match event {
            Event::Session(id) => {
                self.session = Some(id);
                None
            }
            Event::Limits(limits) => {
                self.limits = Some(limits);
                None
            }
            Event::Usage { tokens, cached, window, fallback } => {
                // Only fall back to `result.usage` when no per-call `assistant` usage arrived (since `result.usage`
                // sums across tool calls within a turn).
                if !fallback || self.last_usage.is_none_or(|u| u.context_tokens == 0) {
                    self.record_usage(tokens, cached, window);
                }
                None
            }
            Event::Window(w) => {
                self.record_window(w);
                None
            }
            Event::Idle(idle) => {
                self.idle = idle;
                None
            }
            Event::Thinking => {
                self.idle = false;
                Some("Thinking".to_owned())
            }
            Event::Doing(d) => Some(d),
            Event::StreamChunk(piece) => {
                if self.paused {
                    if piece.trim().is_empty() {
                        return None;
                    }
                    self.flush_pre_tool(true);
                    (self.text, self.paused) = (None, false);
                }
                self.text.get_or_insert_default().push_str(&piece);
                self.idle = false;
                Some("Writing".to_owned())
            }
            Event::Text { text, within, set_reply } => {
                if set_reply && !text.is_empty() {
                    self.text = Some(text.clone());
                }
                let from = self.did.len();
                self.wrote(&text);
                self.tag_within_and_hold(from, within.as_deref());
                Some("Writing".to_owned())
            }
            Event::ToolStart { id, doing, detail, act, within, mode, hands_work, asks_user, raw_command, dedup_and_hold } => {
                if dedup_and_hold {
                    self.idle = false;
                    self.paused = true;
                    if let Some(id) = id.as_deref().filter(|s| !s.is_empty()) {
                        if !self.logged.insert(id.to_owned()) {
                            return Some(doing);
                        }
                    }
                    // Hold pre-tool text beside the tool calls after it until post-tool text proves it is not the reply.
                    if let Some(text) = self.text.as_deref().filter(|_| matches!(self.pre_tool, PreToolBuffer::None)) {
                        let trimmed = text.trim();
                        if !trimmed.is_empty() {
                            self.pre_tool = PreToolBuffer::Holding { text: trimmed.to_owned(), steps: Vec::new() };
                        }
                    }
                }
                if within.is_none() && hands_work {
                    self.take_status(true);
                }
                if within.is_none() && asks_user {
                    self.take_status(false);
                }
                let from = self.did.len();
                self.used(&doing, detail, act, raw_command);
                match (mode, id.filter(|s| !s.is_empty())) {
                    (ToolMode::Command, Some(id)) => {
                        self.commands.insert(id);
                    }
                    (ToolMode::BackgroundCommand { desc, track_bg }, Some(id)) => {
                        if let Some(started) = self.did.last_mut() {
                            started.call = Some(id.clone());
                        }
                        self.apart.insert(id.clone(), ApartKind::Command);
                        if track_bg {
                            self.commands.insert(id.clone());
                            self.background.push(BackgroundTask { id, kind: BgKind::Bash, description: desc });
                        }
                    }
                    (ToolMode::SubAgent, Some(id)) => {
                        if let Some(started) = self.did.last_mut() {
                            started.call = Some(id.clone());
                        }
                        self.apart.insert(id, ApartKind::SubAgent);
                    }
                    (ToolMode::WaitPicture, Some(id)) => {
                        if let Some(step) = self.did.pop() {
                            self.looking.push((id, step));
                        }
                    }
                    (ToolMode::Plain | ToolMode::Command | ToolMode::BackgroundCommand { .. } | ToolMode::SubAgent | ToolMode::WaitPicture, _) => {}
                }
                self.tag_within_and_hold(from, within.as_deref());
                Some(doing)
            }
            Event::ToolResult { id, output, pictures, failed, within } => {
                if failed && self.apart.remove(&id).is_some() {
                    self.background.retain(|b| b.id != id);
                }
                let from = self.did.len();
                if self.commands.remove(&id) {
                    self.printed(&output);
                } else if !self.looked_seen(&id, pictures) {
                    if failed {
                        self.printed(&output);
                    } else if !self.tasks.adding.is_empty() {
                        self.task_numbered(&id, &output);
                    }
                }
                self.tag_within_and_hold(from, within.as_deref());
                None
            }
            Event::ToolDone { doing, detail, act, raw_command, output, pictures, hands_work } => {
                if hands_work {
                    self.take_status(true);
                }
                self.used(&doing, detail, act, raw_command);
                if !pictures.is_empty() {
                    self.saw(self.did.len() - 1, pictures);
                }
                if let Some(out) = output {
                    self.printed(&out);
                }
                Some(doing)
            }
            Event::TaskList { of, items, doing } => {
                let from = self.did.len();
                self.listed(&of, items);
                self.tag_within_and_hold(from, (!of.is_empty()).then_some(of.as_str()));
                doing
            }
            Event::TaskCreate { call_id, title, within } => {
                let from = self.did.len();
                self.task(StepAct::TaskAdded, &title);
                if !call_id.is_empty() {
                    self.tasks.adding.push((call_id, title));
                }
                self.tag_within_and_hold(from, within.as_deref());
                None
            }
            Event::TaskUpdate { id, subject, status, within } => {
                if let Some(title) = subject.filter(|_| !id.is_empty()) {
                    self.tasks.titled.retain(|(n, _)| *n != id);
                    self.tasks.titled.push((id.clone(), clip(&title, 80)));
                }
                if let Some(act) = status {
                    let from = self.did.len();
                    let title = self.tasks.titled.iter().find(|(n, _)| *n == id).map(|(_, t)| t.clone()).unwrap_or_else(|| format!("#{id}"));
                    self.task(act, &title);
                    self.tag_within_and_hold(from, within.as_deref());
                }
                None
            }
            Event::BackgroundTasks(tasks) => {
                self.background = tasks;
                self.idle.then(|| self.waiting().unwrap_or_else(|| "Working".to_owned()))
            }
            Event::TaskEnded { call_id, status, summary, printed, remove_bg } => {
                if remove_bg {
                    self.background.retain(|b| b.id != call_id);
                }
                let Some(kind) = self.apart.remove(&call_id) else { return None };
                let from = self.did.len();
                match kind {
                    ApartKind::Command => {
                        if let Some(p) = printed {
                            self.printed(&p);
                        }
                    }
                    ApartKind::SubAgent => {
                        if let Some(s) = summary {
                            self.wrote(&s);
                        }
                    }
                }
                let label = match (kind, status.as_str()) {
                    (ApartKind::Command, "completed") => "Command finished",
                    (ApartKind::Command, "failed") => "Command failed",
                    (ApartKind::Command, _) => "Command stopped",
                    (ApartKind::SubAgent, "completed") => "Sub-agent finished",
                    (ApartKind::SubAgent, "failed") => "Sub-agent failed",
                    (ApartKind::SubAgent, _) => "Sub-agent stopped",
                };
                self.used(label, None, StepAct::AgentDone, true);
                self.tag_within_and_hold(from, Some(&call_id));
                remove_bg.then(|| self.idle.then(|| self.waiting().unwrap_or_else(|| "Working".to_owned()))).flatten()
            }
            Event::Answer { text, error } => {
                if let Some(err) = error {
                    self.error = Some(err);
                } else {
                    self.did.retain(|did| !did.said_in(&text));
                    if !text.trim().is_empty() {
                        self.answers.push(text.trim().to_owned());
                    }
                    self.text = Some(match self.text.take().filter(|b| !b.trim().is_empty()) {
                        Some(before) => format!("{before}\n\n{text}"),
                        None => text,
                    });
                }
                self.idle = true;
                self.waiting()
            }
            Event::Error(msg) => {
                self.error = Some(msg);
                None
            }
        }
    }
}

/// What a turn waits for, from what runs in the background (`Progress::background`): one command by what it was
/// called, else how many commands, sub-agents or other things.
pub(crate) fn waiting_for(background: &[BackgroundTask]) -> String {
    let commands = background.iter().filter(|b| b.kind == BgKind::Bash).count();
    let agents = background.iter().filter(|b| b.kind == BgKind::Agent).count();
    let counted = |count: usize, one: &str| if count == 1 { format!("a {one}") } else { format!("{count} {one}s") };
    match (commands, agents, background.len() - commands - agents) {
        (1, 0, 0) => match background[0].description.trim() {
            "" => "Waiting for a background command".to_owned(),
            called => format!("Waiting for: {}", clip(called, 80)),
        },
        (_, 0, 0) => format!("Waiting for {}", counted(commands, "background command")),
        (0, _, 0) => format!("Waiting for {}", counted(agents, "sub-agent")),
        (_, _, 0) => format!("Waiting for {} and {}", counted(commands, "background command"), counted(agents, "sub-agent")),
        _ => format!("Waiting for {}", counted(background.len(), "background task")),
    }
}

/// The end of a file a CLI wrote a command's output to, as much as a step keeps of it (`OUTPUT`). None when there is
/// no such file.
fn read_end(path: &Path) -> Option<String> {
    use std::io::{Read, Seek, SeekFrom};
    let mut file = std::fs::File::open(path).ok()?;
    let length = file.metadata().ok()?.len();
    file.seek(SeekFrom::Start(length.saturating_sub(4 * OUTPUT as u64))).ok()?;
    let mut bytes = Vec::new();
    file.read_to_end(&mut bytes).ok()?;
    Some(String::from_utf8_lossy(&bytes).into_owned())
}

// ---------------------------------------------------------------------------
// Claude & Codex edge wire enums -> Event
// ---------------------------------------------------------------------------

#[derive(Deserialize)]
#[serde(tag = "type")]
enum ClaudeWire {
    #[serde(rename = "system")]
    System {
        #[serde(default)]
        session_id: Option<String>,
        #[serde(default)]
        subtype: Option<String>,
        #[serde(default)]
        compact_metadata: Option<ClaudeCompactMeta>,
        #[serde(default, rename = "postTokens")]
        post_tokens: Option<u64>,
        #[serde(default)]
        tool_use_id: Option<String>,
        #[serde(default)]
        status: Option<String>,
        #[serde(default)]
        summary: Option<String>,
        #[serde(default, deserialize_with = "null_default")]
        summary_is_report: bool,
        #[serde(default)]
        output_file: Option<String>,
        #[serde(default, deserialize_with = "null_default")]
        tasks: Vec<ClaudeBgTask>,
    },
    #[serde(rename = "assistant")]
    Assistant {
        #[serde(default)]
        parent_tool_use_id: Option<String>,
        #[serde(default)]
        message: Option<ClaudeAssistantMsg>,
    },
    #[serde(rename = "user")]
    User {
        #[serde(default)]
        parent_tool_use_id: Option<String>,
        #[serde(default)]
        message: Option<ClaudeUserMsg>,
    },
    #[serde(rename = "rate_limit_event")]
    RateLimitEvent {
        #[serde(default)]
        rate_limit_info: Value,
    },
    #[serde(rename = "result")]
    Result {
        #[serde(default)]
        session_id: Option<String>,
        #[serde(default)]
        subtype: Option<String>,
        #[serde(default, deserialize_with = "null_default")]
        is_error: bool,
        #[serde(default)]
        result: Option<String>,
        #[serde(default)]
        usage: Value,
        #[serde(default, rename = "modelUsage", deserialize_with = "null_default")]
        model_usage: HashMap<String, ModelUsageEntry>,
    },
    #[serde(other)]
    Unknown,
}

#[derive(Deserialize)]
struct ClaudeCompactMeta {
    #[serde(default, alias = "postTokens")]
    post_tokens: Option<u64>,
}

#[derive(Deserialize)]
struct ClaudeBgTask {
    #[serde(default, deserialize_with = "null_default")]
    task_id: String,
    #[serde(default, deserialize_with = "null_default")]
    task_type: String,
    #[serde(default, deserialize_with = "null_default")]
    description: String,
}

#[derive(Deserialize)]
struct ClaudeAssistantMsg {
    #[serde(default)]
    usage: Value,
    #[serde(default, deserialize_with = "null_default")]
    content: Vec<ClaudeBlock>,
}

#[derive(Deserialize)]
#[serde(tag = "type")]
enum ClaudeBlock {
    #[serde(rename = "tool_use")]
    ToolUse {
        #[serde(default)]
        id: Option<String>,
        #[serde(default, deserialize_with = "null_default")]
        name: String,
        #[serde(default)]
        input: Value,
    },
    #[serde(rename = "thinking")]
    Thinking,
    #[serde(rename = "text")]
    Text {
        #[serde(default, deserialize_with = "null_default")]
        text: String,
    },
    #[serde(other)]
    Unknown,
}

#[derive(Deserialize)]
struct ClaudeUserMsg {
    #[serde(default, deserialize_with = "null_default")]
    content: Vec<ClaudeUserBlock>,
}

#[derive(Deserialize)]
struct ClaudeUserBlock {
    #[serde(default, rename = "type")]
    kind: Option<String>,
    #[serde(default)]
    tool_use_id: Option<String>,
    #[serde(default)]
    content: Value,
}

fn claude_events(wire: ClaudeWire, model_hint: &str) -> (Vec<Event>, bool, bool) {
    let mut out = Vec::new();
    let (mut is_assistant, mut is_subagent) = (false, false);
    match wire {
        ClaudeWire::System { session_id, subtype, compact_metadata, post_tokens, tool_use_id, status, summary, summary_is_report, output_file, tasks } => {
            if let Some(sid) = session_id.filter(|s| !s.is_empty()) {
                out.push(Event::Session(sid));
            }
            match subtype.as_deref() {
                Some("compact_boundary") => {
                    if let Some(tokens) = compact_metadata.and_then(|m| m.post_tokens).or(post_tokens) {
                        out.push(Event::Usage { tokens, cached: 0, window: None, fallback: false });
                    }
                }
                // A sub-agent of its own or a command it left in the background has ended. A foreground command is
                // told this way too, and is over with its call.
                Some("task_notification") => {
                    if let Some(call_id) = tool_use_id.filter(|s| !s.is_empty()) {
                        out.push(Event::TaskEnded {
                            call_id,
                            status: status.unwrap_or_default(),
                            summary: summary.filter(|_| !summary_is_report),
                            // A command's output is in the file it names.
                            printed: output_file.filter(|p| !p.is_empty()).and_then(|p| read_end(Path::new(&p))),
                            remove_bg: false,
                        });
                    }
                }
                // What runs in the background now, the whole of it. Once the agent only waits, it waits for that.
                Some("background_tasks_changed") => {
                    out.push(Event::BackgroundTasks(
                        tasks.into_iter().map(|t| BackgroundTask { id: t.task_id, kind: BgKind::of(&t.task_type), description: t.description }).collect(),
                    ));
                }
                // A turn of its own starts: for what ended in the background, or what the person wrote meanwhile.
                Some("init") => out.push(Event::Idle(false)),
                // The agent thinks: it is at work again.
                Some("thinking_tokens") => out.push(Event::Thinking),
                _ => {}
            }
        }
        ClaudeWire::Assistant { parent_tool_use_id, message } => {
            // What a sub-agent of the CLI's own does goes in the log under the tool call that started it; its
            // usage is not this agent's.
            let within = parent_tool_use_id.filter(|s| !s.is_empty());
            (is_assistant, is_subagent) = (true, within.is_some());
            let Some(msg) = message else { return (out, false, false) };
            if within.is_none() {
                if let Some((tokens, cached)) = additive_usage(&msg.usage) {
                    out.push(Event::Usage { tokens, cached, window: None, fallback: false });
                }
            }
            for block in msg.content {
                match block {
                    ClaudeBlock::Thinking => out.push(Event::Thinking),
                    ClaudeBlock::Text { text } => out.push(Event::Text { text, within: within.clone(), set_reply: false }),
                    ClaudeBlock::ToolUse { id, name, input } => {
                        let id = id.filter(|s| !s.is_empty());
                        let (hands_work, asks_user) = (hands_out_work(&name), name == ASK_USER_QUESTION);
                        let doing = claude_tool(&name, &input);
                        match name.as_str() {
                            "Bash" | "PowerShell" => out.push(Event::ToolStart {
                                id,
                                doing,
                                detail: Some(input["command"].as_str().unwrap_or_default().to_owned()),
                                act: StepAct::Run,
                                within: within.clone(),
                                // A command left in the background answers at once that it was started; what it
                                // printed comes when it ends, under its call.
                                mode: if input["run_in_background"].as_bool() == Some(true) {
                                    ToolMode::BackgroundCommand { desc: String::new(), track_bg: false }
                                } else {
                                    ToolMode::Command
                                },
                                hands_work,
                                asks_user,
                                raw_command: true,
                                dedup_and_hold: false,
                            }),
                            "TodoWrite" => out.push(Event::TaskList {
                                of: within.clone().unwrap_or_default(),
                                items: todos(&input).unwrap_or_default(),
                                doing: Some(doing),
                            }),
                            "TaskCreate" => {
                                if let Some(title) = task_title(&input) {
                                    out.push(Event::TaskCreate { call_id: id.unwrap_or_default(), title, within: within.clone() });
                                }
                                out.push(Event::Doing(doing));
                            }
                            "TaskUpdate" => {
                                let tid = text_of(&input["taskId"]).or_else(|| input["taskId"].as_i64().map(|n| n.to_string())).unwrap_or_default();
                                let status = match input["status"].as_str() {
                                    Some("in_progress") => Some(StepAct::TaskStarted),
                                    Some("completed") => Some(StepAct::TaskCompleted),
                                    _ => None,
                                };
                                out.push(Event::TaskUpdate { id: tid, subject: text_of(&input["subject"]), status, within: within.clone() });
                                out.push(Event::Doing(doing));
                            }
                            _ => {
                                let mode = if matches!(name.as_str(), "Task" | "Agent") {
                                    ToolMode::SubAgent
                                } else if may_show(&name, input["file_path"].as_str(), name == "Read") {
                                    ToolMode::WaitPicture
                                } else {
                                    ToolMode::Plain
                                };
                                out.push(Event::ToolStart {
                                    id,
                                    doing,
                                    detail: claude_given(&name, &input),
                                    act: named_act(&name).unwrap_or(StepAct::Other),
                                    within: within.clone(),
                                    mode,
                                    hands_work,
                                    asks_user,
                                    raw_command: false,
                                    dedup_and_hold: false,
                                });
                            }
                        }
                    }
                    ClaudeBlock::Unknown => {}
                }
            }
        }
        // What its tools gave back. A command's output is kept, the number a task added was given, and the
        // pictures a tool looked at; the text of a file read or a search is not.
        ClaudeWire::User { parent_tool_use_id, message } => {
            let within = parent_tool_use_id.filter(|s| !s.is_empty());
            for b in message.into_iter().flat_map(|m| m.content) {
                if b.kind.as_deref() != Some("tool_result") {
                    continue;
                }
                let Some(id) = b.tool_use_id else { continue };
                let output = match &b.content {
                    Value::String(s) => s.clone(),
                    Value::Array(parts) => parts.iter().filter_map(|p| p["text"].as_str()).collect::<Vec<_>>().join("\n"),
                    Value::Null | Value::Bool(_) | Value::Number(_) | Value::Object(_) => String::new(),
                };
                out.push(Event::ToolResult { id, output, pictures: pictures_in(&b.content), failed: false, within: within.clone() });
            }
        }
        ClaudeWire::RateLimitEvent { rate_limit_info } => {
            if let Some(limits) = claude_limits(&rate_limit_info) {
                out.push(Event::Limits(limits));
            }
        }
        ClaudeWire::Result { session_id, subtype, is_error, result, usage, model_usage } => {
            if let Some(sid) = session_id.filter(|s| !s.is_empty()) {
                out.push(Event::Session(sid));
            }
            let window = model_usage_window(&model_usage, model_hint);
            if let Some(w) = window {
                out.push(Event::Window(w));
            }
            if let Some((tokens, cached)) = additive_usage(&usage) {
                out.push(Event::Usage { tokens, cached, window, fallback: true });
            }
            let error =
                is_error.then(|| result.as_deref().filter(|s| !s.is_empty()).or(subtype.as_deref()).unwrap_or_default().to_owned()).filter(|s| !s.is_empty());
            out.push(Event::Answer { text: result.unwrap_or_default(), error });
        }
        ClaudeWire::Unknown => {}
    }
    (out, is_assistant, is_subagent)
}

#[derive(Deserialize)]
#[serde(tag = "type")]
enum CodexWire {
    #[serde(rename = "thread.started")]
    ThreadStarted {
        #[serde(default)]
        thread_id: Option<String>,
    },
    #[serde(rename = "item.started")]
    ItemStarted { item: CodexItem },
    #[serde(rename = "item.updated")]
    ItemUpdated { item: CodexItem },
    #[serde(rename = "item.completed")]
    ItemCompleted { item: CodexItem },
    #[serde(rename = "turn.failed")]
    TurnFailed {
        #[serde(default)]
        error: Option<CodexErrObj>,
    },
    #[serde(rename = "error")]
    Error {
        #[serde(default)]
        message: Option<String>,
    },
    #[serde(other)]
    Unknown,
}

#[derive(Deserialize)]
struct CodexErrObj {
    #[serde(default)]
    message: Option<String>,
}

#[derive(Deserialize)]
#[serde(tag = "type")]
enum CodexItem {
    #[serde(rename = "agent_message")]
    AgentMessage {
        #[serde(default, deserialize_with = "null_default")]
        text: String,
    },
    #[serde(rename = "reasoning")]
    Reasoning,
    #[serde(rename = "todo_list")]
    TodoList {
        #[serde(default, deserialize_with = "null_default")]
        items: Vec<Value>,
    },
    #[serde(rename = "command_execution")]
    CommandExecution {
        #[serde(default, deserialize_with = "null_default")]
        command: String,
        #[serde(default, deserialize_with = "null_default")]
        aggregated_output: String,
    },
    #[serde(rename = "file_change")]
    FileChange {
        #[serde(default, deserialize_with = "null_default")]
        changes: Vec<CodexChange>,
    },
    #[serde(rename = "web_search")]
    WebSearch {
        #[serde(default)]
        query: Option<String>,
    },
    #[serde(rename = "mcp_tool_call")]
    McpToolCall {
        #[serde(default)]
        tool: Option<String>,
        #[serde(default)]
        result: Value,
    },
    #[serde(other)]
    Unknown,
}

#[derive(Deserialize)]
struct CodexChange {
    #[serde(default)]
    path: Option<String>,
}

fn codex_events(wire: CodexWire) -> Vec<Event> {
    let from_item = |item: CodexItem, done: bool| match item {
        CodexItem::AgentMessage { text } => {
            if done {
                Some(Event::Text { text, within: None, set_reply: true })
            } else {
                Some(Event::Doing("Writing".to_owned()))
            }
        }
        CodexItem::Reasoning => Some(Event::Thinking),
        CodexItem::TodoList { items } => {
            let mut on = false;
            let list = items
                .iter()
                .filter_map(|t| {
                    let title = task_title(t)?;
                    let d = if t["completed"].as_bool() == Some(true) {
                        Doing::Done
                    } else if !on {
                        on = true;
                        Doing::Started
                    } else {
                        Doing::Pending
                    };
                    Some((title, d))
                })
                .collect();
            Some(Event::TaskList { of: String::new(), items: list, doing: Some("Planning".to_owned()) })
        }
        CodexItem::CommandExecution { command, aggregated_output } => {
            let doing = format!("Running {}", clip(&command, 60));
            if done {
                Some(Event::ToolDone {
                    doing,
                    detail: Some(command),
                    act: StepAct::Run,
                    raw_command: true,
                    output: Some(aggregated_output),
                    pictures: Vec::new(),
                    hands_work: false,
                })
            } else {
                Some(Event::Doing(doing))
            }
        }
        CodexItem::FileChange { changes } => {
            let paths: Vec<String> = changes.into_iter().filter_map(|c| c.path).collect();
            if done {
                Some(Event::ToolDone {
                    doing: "Editing files".to_owned(),
                    detail: (!paths.is_empty()).then(|| paths.join("\n")),
                    act: StepAct::Edit,
                    raw_command: false,
                    output: None,
                    pictures: Vec::new(),
                    hands_work: false,
                })
            } else {
                Some(Event::Doing("Editing files".to_owned()))
            }
        }
        CodexItem::WebSearch { query } => {
            if done {
                Some(Event::ToolDone {
                    doing: "Searching the web".to_owned(),
                    detail: query.filter(|q| !q.is_empty()),
                    act: StepAct::Web,
                    raw_command: false,
                    output: None,
                    pictures: Vec::new(),
                    hands_work: false,
                })
            } else {
                Some(Event::Doing("Searching the web".to_owned()))
            }
        }
        CodexItem::McpToolCall { tool, result } => {
            let name = tool.as_deref().unwrap_or("a tool");
            let doing = format!("Using {name}");
            if done {
                Some(Event::ToolDone {
                    doing,
                    detail: None,
                    act: StepAct::Other,
                    raw_command: false,
                    output: None,
                    // An MCP tool's result can hold pictures, as a browser's screenshot does.
                    pictures: pictures_in(&result["content"]),
                    hands_work: hands_out_work(name),
                })
            } else {
                Some(Event::Doing(doing))
            }
        }
        CodexItem::Unknown => None,
    };
    match wire {
        CodexWire::ThreadStarted { thread_id } => thread_id.filter(|s| !s.is_empty()).map(Event::Session).into_iter().collect(),
        // An item is said as it starts and again as it ends: it goes in the log once, when it has ended.
        CodexWire::ItemStarted { item } | CodexWire::ItemUpdated { item } => from_item(item, false).into_iter().collect(),
        CodexWire::ItemCompleted { item } => from_item(item, true).into_iter().collect(),
        CodexWire::TurnFailed { error } => {
            vec![Event::Error(error.and_then(|e| e.message).filter(|m| !m.is_empty()).unwrap_or_else(|| "The turn failed.".to_owned()))]
        }
        CodexWire::Error { message } => vec![Event::Error(message.filter(|m| !m.is_empty()).unwrap_or_else(|| "The turn failed.".to_owned()))],
        CodexWire::Unknown => Vec::new(),
    }
}

/// Reads one line of a CLI's event stream. Returns a few words on what the agent is doing, when the line says, and
/// adds what it did to `progress`.
pub(crate) fn read(provider: ProviderId, event: &Value, progress: &mut Progress) -> Option<String> {
    let (events, is_assistant, is_subagent) = match provider {
        ProviderId::Claude => claude_events(serde_json::from_value(event.clone()).ok()?, &progress.model),
        ProviderId::Codex => (codex_events(serde_json::from_value(event.clone()).ok()?), false, false),
        ProviderId::Antigravity | ProviderId::Grok | ProviderId::OpenCode => return None,
    };
    let mut doing = None;
    for ev in events {
        if let Some(d) = progress.apply(ev) {
            doing = Some(d);
        }
    }
    if is_assistant {
        // Once the agent only waits, what a sub-agent of its own does is that sub-agent's. Its own words are
        // whole when they come: after them, it waits for what it left in the background, if anything.
        if is_subagent {
            return doing.filter(|_| progress.waiting().is_none());
        }
        if let Some(d) = &doing {
            progress.idle = d == "Writing";
        }
        return progress.waiting().or(doing);
    }
    doing
}

// ---------------------------------------------------------------------------
// Codex rollout usage
// ---------------------------------------------------------------------------

/// The file Codex keeps a session in: `sessions/<year>/<month>/<day>/rollout-<when>-<session>.jsonl` in its folder.
pub(crate) fn codex_rollout(sessions: &Path, session: &str) -> Option<PathBuf> {
    fn find(folder: &Path, ending: &str, depth: u8) -> Option<PathBuf> {
        let mut entries: Vec<PathBuf> = std::fs::read_dir(folder).ok()?.flatten().map(|e| e.path()).collect();
        // The newest day first: a session is most often one of today's.
        entries.sort_unstable_by(|a, b| b.cmp(a));
        if depth == 0 {
            return entries.into_iter().find(|p| p.file_name().is_some_and(|n| n.to_string_lossy().ends_with(ending)));
        }
        entries.iter().find_map(|p| find(p, ending, depth - 1))
    }
    find(sessions, &format!("-{session}.jsonl"), 3)
}

/// Where Codex keeps its sessions.
pub(crate) fn codex_sessions() -> PathBuf {
    std::env::var_os("CODEX_HOME").map(PathBuf::from).unwrap_or_else(|| super::run::home().join(".codex")).join("sessions")
}

#[derive(Deserialize)]
struct CodexRolloutEvent {
    payload: CodexRolloutPayload,
}

#[derive(Deserialize)]
struct CodexRolloutPayload {
    #[serde(rename = "type")]
    kind: Option<String>,
    info: Option<CodexTokenInfo>,
}

#[derive(Deserialize)]
struct CodexTokenInfo {
    last_token_usage: Option<CodexLastTokens>,
    model_context_window: Option<u64>,
}

#[derive(Deserialize, Default)]
struct CodexLastTokens {
    #[serde(default, deserialize_with = "null_default")]
    input_tokens: u64,
    #[serde(default, deserialize_with = "null_default")]
    total_tokens: u64,
    #[serde(default, deserialize_with = "null_default")]
    cached_input_tokens: u64,
}

/// What a Codex session's context holds, from the newest count in its file. `turn.completed` on its output only adds
/// up every call to the model the session has made, which soon is many times the window.
pub(crate) fn codex_usage(rollout: &Path) -> Option<TurnUsage> {
    use std::io::{Read, Seek, SeekFrom};
    // The count follows each call to the model, so it is near the end, after what the newest tools printed at most.
    const TAIL: u64 = 1024 * 1024;
    let mut file = std::fs::File::open(rollout).ok()?;
    let length = file.metadata().ok()?.len();
    file.seek(SeekFrom::Start(length.saturating_sub(TAIL))).ok()?;
    let mut tail = Vec::new();
    file.take(TAIL).read_to_end(&mut tail).ok()?;
    String::from_utf8_lossy(&tail).lines().rev().filter(|l| l.contains("\"token_count\"")).find_map(|line| {
        let p: CodexRolloutEvent = serde_json::from_str(line).ok()?;
        if p.payload.kind.as_deref() != Some("token_count") {
            return None;
        }
        let info = p.payload.info?;
        let last = info.last_token_usage?;
        // `input_tokens` includes the cached ones. After compacting, Codex tells only a total.
        let tokens = if last.input_tokens > 0 { last.input_tokens } else { last.total_tokens };
        (tokens > 0).then(|| TurnUsage {
            context_tokens: tokens,
            cached_tokens: last.cached_input_tokens.min(tokens),
            context_window: info.model_context_window.filter(|&n| n > 0),
        })
    })
}
