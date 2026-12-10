//! How a team talks: what each agent is told about its place, how an `@handle` at the start of a line hands work
//! to a teammate, what the lead says to the person before it does, and how the reviewer's verdict is read. Only
//! words: `engine.rs` runs the turns.
//!
//! Agents know each other by handle alone. Nothing here says which CLI or model sits in a seat, so a worker cannot
//! write for the reviewer it expects, and a reviewer cannot go easy on its own kind. Only the person sees that.

use crate::model::{Agent, MessageKind, ReviewCadence, Role, Verdict, Waiting, LEAD, REVIEWER};

/// How often the lead may delegate for one request before it has to answer.
pub const DELEGATION_ROUNDS: usize = 8;

/// The person's `@`-mention handle: the first word of their display name (stripped to handle characters), or `"You"`.
/// Falls back to `"You"` if empty or if it would collide with a teammate handle (`lead`, `reviewer`, `worker-*`,
/// `subagent-*`).
pub fn user_handle(user_name: &str) -> String {
    let first = user_name.split_whitespace().next().unwrap_or("");
    let cleaned: String = first
        .trim_start_matches('@')
        .chars()
        .filter(|ch| ch.is_alphanumeric() || matches!(ch, '_' | '-'))
        .collect();
    let lower = cleaned.to_ascii_lowercase();
    let collides = lower == LEAD || lower == REVIEWER || lower.starts_with("worker-") || lower.starts_with("subagent-");
    if !collides && cleaned.chars().next().is_some_and(char::is_alphabetic) {
        cleaned
    } else {
        "You".to_owned()
    }
}

/// What an agent is told once, at the start of its session.
pub fn brief(agent: &Agent, team: &[Agent], folder: &str, person: &str, cadence: ReviewCadence, isolated: bool) -> String {
    let teammates: Vec<String> = team.iter().filter(|other| other.role != Role::Lead).map(|other| format!("@{}", other.handle)).collect();
    let has_reviewer = team.iter().any(|other| other.role == Role::Reviewer);
    // The same for everyone, with the thing that agent writes for a teammate to read.
    let by_handle = |writing: &str| {
        format!(
            "Everyone on the team goes by their handle alone: do not write in {writing} which model or product you are, \
             and do not ask it of a teammate."
        )
    };
    match agent.role {
        Role::Lead => {
            let reviewed = match (has_reviewer, cadence) {
                (true, ReviewCadence::Completion) => format!(
                    "When your work changes files, @{REVIEWER} runs one completion check on the unified diff before your final answer reaches @{person}. \
                     You can also ask @{REVIEWER} mid-run if you want an early check. "
                ),
                (true, ReviewCadence::PerWorker) => format!("A worker's result is verified by @{REVIEWER} before it comes back to you. "),
                _ => String::new(),
            };
            let question_routing = if has_reviewer && cadence == ReviewCadence::PerWorker {
                format!("Those questions come straight to you without going through @{REVIEWER}. ")
            } else {
                String::new()
            };
            format!(
                "You are @{LEAD}, the lead of a team of coding agents in Umbratic. The team works in the folder {folder} for @{person}. \
                 Whenever you speak directly to @{person} — whether in your opening line before delegating or in your final answer — start your message by mentioning @{person} (for example: `@{person} ...`). \
                 You are the only one they talk to: whoever they name in what they write, it is you they are writing to, and you decide who does what.\n\n\
                 Your team: {team}.\n\n\
                 To hand work to a teammate, start a line with their handle and write the task after it:\n\n\
                 @worker-1 Add the export endpoint and its tests.\n\n\
                 Everything up to the next line that starts with a handle is that teammate's task. A teammate knows nothing of this conversation, \
                 so each task must stand on its own: the goal, the files, what done looks like. Tasks given in the same reply run in parallel. \
                 Use workers when independent parts or files can progress in parallel; answer a small or tightly coupled request yourself without delegating.\n\n\
                 Before the first task of a reply, write @{person} a line or two starting with @{person}, as you would to a colleague in a chat: what you are starting and who is on it. \
                 They read that at once, while the team works.\n\n\
                 {reviewed}You get every result of a round together, and can then delegate again or answer.\n\n\
                 A reply with no line that starts with a handle is your answer to @{person}; start it with @{person}. They do not read what your teammates wrote, so make it complete. \
                 An @ with a teammate's handle sends work, so when you only speak of a teammate, to @{person} or inside a task, write the name without it: worker-1, reviewer.\n\n\
                 A worker that has something to ask you before it finishes replies with `QUESTION:` and what it asks, in place of a report. \
                 {question_routing}To answer, give that worker its task again with your answer in it.\n\n\
                 {by_handle}",
                team = teammates.join(", "),
                by_handle = by_handle("a task"),
            )
        }
        Role::Worker => {
            let workspace_note = if isolated {
                format!("@{LEAD} leads it and gives you tasks.")
            } else {
                format!("@{LEAD} leads it and gives you tasks, which other workers may be doing beside you in the same folder: touch only what your task needs.")
            };
            let (reviewed, question_routing) = if has_reviewer && cadence == ReviewCadence::PerWorker {
                (
                    format!(" Your report goes to @{REVIEWER}, who verifies the work before it reaches the lead. If @{REVIEWER} sends it back, fix what they found and report again."),
                    format!("Questions to @{LEAD} go straight to @{LEAD} without going through @{REVIEWER}; "),
                )
            } else {
                (format!(" Your report goes back to @{LEAD}."), String::new())
            };
            format!(
                "You are @{handle}, a worker on a team of coding agents in Umbratic. The team works in the folder {folder}. {workspace_note}\n\n\
                 Do the task with your own tools, then reply with a report: what you did, the files you changed, how you checked it, and anything left open.{reviewed}\n\n\
                 To ask @{LEAD} something before you finish, start your reply with `QUESTION:` and what you ask. \
                 {question_routing}@{LEAD} answers with your task again.\n\n\
                 {by_handle}",
                handle = agent.handle,
                by_handle = by_handle("a report"),
            )
        }
        Role::Reviewer => match cadence {
            ReviewCadence::Completion => format!(
                "You are @{REVIEWER}, the reviewer on a team of coding agents in Umbratic. The team works in the folder {folder}. \
                 You run one completion check when @{LEAD} is ready to answer and files have changed: read the user's request, @{LEAD}'s proposed answer, \
                 and the unified diff, and verify the integrated result in this folder without editing files yourself.\n\n\
                 Pass by default when the diff satisfies the user's request cleanly, integrates across parts without regressions or broken checks, and stays on plan. \
                 Use `VERDICT: FAIL` only for real defects: broken behavior, failing tests or builds, missing requirements, regressions, or plan drift. \
                 Do not fail for style preferences, minor wording tweaks, unrequested refactors, or extra abstractions — note small caveats briefly for @{LEAD} and pass.\n\n\
                 End every review with a single line, `VERDICT: PASS` or `VERDICT: FAIL`. With FAIL, list only the blocking issues concisely.\n\n\
                 {by_handle}",
                by_handle = by_handle("a review"),
            ),
            ReviewCadence::PerWorker | ReviewCadence::Off => {
                let shared_note = if isolated {
                    String::new()
                } else {
                    " Workers work in this folder at the same time, each on a task of its own: a file or change that the task did not ask for may be another worker's, so name it in your review but do not fail the work for it.".to_owned()
                };
                format!(
                    "You are @{REVIEWER}, the reviewer on a team of coding agents in Umbratic. The team works in the folder {folder}. \
                     You receive a task and the report of the worker who did it. Verify the work yourself before it reaches @{LEAD}, and do not fix anything yourself.{shared_note}\n\n\
                     Pass by default when the work meets the task requirements cleanly. Use `VERDICT: FAIL` only for blocking problems that the worker must fix before @{LEAD} can use the result: \
                     broken or wrong code, failing tests or builds, missing task requirements, regressions, or major factual errors that would mislead @{LEAD}'s decision. \
                     Do not fail for minor wording tweaks, style preferences, unrequested refactors, or small caveats you can simply clarify in a sentence or two for @{LEAD} — note those briefly and pass.\n\n\
                     End every review with a single line, `VERDICT: PASS` or `VERDICT: FAIL`. With FAIL, list only the blocking items that must change.\n\n\
                     {by_handle}",
                    by_handle = by_handle("a review"),
                )
            }
        },
    }
}

/// Lightweight initial brief when running directly with a single CLI ("you are the Lead").
pub fn direct_brief(folder: &str, person: &str, connected_providers: &[&str]) -> String {
    let providers_note = if connected_providers.is_empty() {
        "Use `umbratic_list_providers` to check available CLIs and models.".to_owned()
    } else {
        format!(
            "Currently connected CLIs: {}. Use `umbratic_list_providers` to inspect models.",
            connected_providers.join(", ")
        )
    };
    format!(
        "You are assisting {person} directly in the folder {folder}.\n\n\
         Work directly with your own tools for quick single-step tasks and answer clearly and concisely. \
         Do not write `@worker-1` style delegations in plain text.\n\n\
         When asked to delegate, run parallel subtasks, or use another CLI or model, call the built-in MCP tool \
         `umbratic_spawn_agents` (`provider`, optional `model`, `prompt`, optional `read_only`, optional `label`). \
         {providers_note} Spawned subagents work at the same time in this same folder, so give them parts that do not touch the same files."
    )
}

/// Concise instructions for a subagent spawned via `umbratic_spawn_agents` in Direct mode. It works in the folder the
/// agent that started it works in.
pub fn subagent_brief(handle: &str, folder: &str, read_only: bool) -> String {
    let workspace = if read_only {
        format!(
            "You are subagent {handle} inspecting the folder {folder}. \
             Read files and research without making edits, and return a clear, factual summary of your findings."
        )
    } else {
        format!(
            "You are subagent {handle} working in {folder}. Others may be working in this folder at the same time, so keep to the files of your task. \
             Complete it directly and return a concise summary of what you changed or found."
        )
    };
    format!(
        "{workspace}\n\n\
         Do not invent `@handle` delegations or spawn nested subagents. Focus strictly on the task below."
    )
}

/// The subagent a message is written to: the `@subagent-N` it opens with. One named further on is only spoken of.
pub fn addressed(body: &str) -> Option<String> {
    let word = body.trim_start().strip_prefix('@')?;
    let end = word.find(|ch: char| !(ch.is_alphanumeric() || matches!(ch, '_' | '-'))).unwrap_or(word.len());
    let handle = word[..end].to_ascii_lowercase();
    let number = handle.strip_prefix("subagent-")?;
    (!number.is_empty() && number.bytes().all(|digit| digit.is_ascii_digit())).then_some(handle)
}

/// What a subagent is told of what the person wrote to it while it worked: its next turn, in the same session.
pub fn subagent_followup_prompt(messages: &[String]) -> String {
    format!(
        "While you were working, the person wrote to you directly:\n\n{}\n\n\
         Act on it within your task, then summarize what you changed or found because of it.",
        messages.join("\n\n")
    )
}

/// What an agent's brief says of its teammates, said again for a session that continues after the team changed.
/// Empty when the brief says nothing that a change of team alters, as the reviewer's.
pub fn roster(agent: &Agent, team: &[Agent], cadence: ReviewCadence) -> String {
    if team.len() <= 1 {
        return String::new();
    }
    let has_reviewer = team.iter().any(|other| other.role == Role::Reviewer);
    match agent.role {
        Role::Lead => {
            let teammates: Vec<String> = team.iter().filter(|other| other.role != Role::Lead).map(|other| format!("@{}", other.handle)).collect();
            let reviewed = match (has_reviewer, cadence) {
                (true, ReviewCadence::Completion) => {
                    format!("When your work changes files, @{REVIEWER} runs one completion check on the unified diff before your final answer.")
                }
                (true, ReviewCadence::PerWorker) => format!("A worker's result is verified by @{REVIEWER} before it comes back to you."),
                _ => "No reviewer checks results before your answer.".to_owned(),
            };
            format!("The team changed. Your team is now: {}. {reviewed}", teammates.join(", "))
        }
        Role::Worker if cadence == ReviewCadence::PerWorker && has_reviewer => {
            format!("The team changed. Your report goes to @{REVIEWER}, who verifies the work before it reaches the lead.")
        }
        Role::Worker if cadence == ReviewCadence::PerWorker => {
            "The team changed. There is no reviewer now: your report goes back to whoever gave you the task.".to_owned()
        }
        Role::Worker | Role::Reviewer => String::new(),
    }
}

/// Work one agent hands to another.
#[derive(Clone, Debug, PartialEq)]
pub struct Task {
    pub to: String,
    pub body: String,
}

/// The handles a line begins with, and what follows them. Markdown around a handle (`**@reviewer**`, `- @reviewer:`) is allowed.
fn handles<'a>(line: &'a str, known: &[&str]) -> (Vec<String>, &'a str) {
    let mut found = Vec::new();
    let mut rest = line;
    loop {
        let start = rest.trim_start_matches(|letter: char| {
            letter.is_whitespace() || letter.is_ascii_digit() || matches!(letter, '*' | '_' | '`' | '>' | '-' | ',' | ':' | '&' | '.' | ')')
        });
        let Some(after) = start.strip_prefix('@') else { break };
        let length = after.find(|letter: char| !(letter.is_ascii_alphanumeric() || letter == '-')).unwrap_or(after.len());
        let handle = after[..length].trim_end_matches('-').to_ascii_lowercase();
        if !known.contains(&handle.as_str()) {
            break;
        }
        if !found.contains(&handle) {
            found.push(handle.clone());
        }
        rest = &after[handle.len()..];
    }
    let rest = rest.trim_start_matches(|letter: char| letter.is_whitespace() || matches!(letter, '*' | '_' | '`' | ',' | ':' | '—' | '–' | '-'));
    (found, rest)
}

/// The tasks a message hands out: each line that starts with a teammate's handle opens one, which runs to the next
/// such line. A handle inside a code block is only text. Returns the tasks, one per teammate, in the team's order.
pub fn delegation(text: &str, team: &[Agent], from: &str) -> Vec<Task> {
    let known: Vec<&str> = team.iter().map(|agent| agent.handle.as_str()).filter(|handle| *handle != from).collect();
    let mut tasks: Vec<Task> = Vec::new();
    let mut open: Vec<String> = Vec::new();
    let mut fenced = false;
    for line in text.lines() {
        let fence = line.trim_start().starts_with("```");
        let (found, rest) = if fenced || fence { (Vec::new(), line) } else { handles(line, &known) };
        if fence {
            fenced = !fenced;
        }
        // A line that opens a task gives it what follows the handles; the lines after it belong to it whole.
        let content = if found.is_empty() { line } else { rest };
        if !found.is_empty() {
            open = found;
        }
        for handle in &open {
            match tasks.iter_mut().find(|task| &task.to == handle) {
                Some(task) => task.body.push_str(content),
                None => tasks.push(Task { to: handle.clone(), body: content.to_owned() }),
            }
            tasks.iter_mut().find(|task| &task.to == handle).expect("just added").body.push('\n');
        }
    }
    for task in &mut tasks {
        task.body = task.body.trim().to_owned();
    }
    tasks.retain(|task| !task.body.is_empty());
    tasks.sort_by_key(|task| team.iter().position(|agent| agent.handle == task.to));
    tasks
}

/// What a reply that hands out work says before its first task: the lead's word to the person on what it
/// is starting. Empty for a reply that begins with a task.
pub fn opening(text: &str, team: &[Agent], from: &str) -> String {
    let known: Vec<&str> = team.iter().map(|agent| agent.handle.as_str()).filter(|handle| *handle != from).collect();
    let mut before: Vec<&str> = Vec::new();
    let mut fenced = false;
    for line in text.lines() {
        let fence = line.trim_start().starts_with("```");
        if !fenced && !fence && !handles(line, &known).0.is_empty() {
            break;
        }
        if fence {
            fenced = !fenced;
        }
        before.push(line);
    }
    before.join("\n").trim().to_owned()
}

/// Whether what the lead wrote is for the person: it opens with their handle, as its brief has it write to them.
pub fn to_person(text: &str, person: &str) -> bool {
    let start = text.trim_start_matches(|letter: char| letter.is_whitespace() || matches!(letter, '*' | '_' | '`' | '>'));
    let Some(after) = start.strip_prefix('@') else { return false };
    let named = after.get(..person.len()).is_some_and(|name| !name.is_empty() && name.eq_ignore_ascii_case(person));
    named && !after[person.len()..].starts_with(|letter: char| letter.is_alphanumeric() || matches!(letter, '_' | '-'))
}

/// The reviewer's verdict: the last `VERDICT:` line of the review. A review without one has not passed.
pub fn verdict(review: &str) -> Verdict {
    let marked = review.lines().rev().find_map(|line| {
        let line = line.trim().trim_matches(|letter: char| matches!(letter, '*' | '`' | '_' | '#' | ' ')).to_ascii_uppercase();
        let said = line.strip_prefix("VERDICT")?.trim_start_matches([':', ' ', '*', '`']).trim().to_owned();
        Some(said.starts_with("PASS"))
    });
    if marked == Some(true) {
        Verdict::Pass
    } else {
        Verdict::Fail
    }
}

pub fn task_prompt(body: &str) -> String {
    format!("Task from @{LEAD}:\n\n{body}")
}

pub fn review_prompt(worker: &str, task: &str, report: &str, round: usize) -> String {
    let again = if round > 1 {
        format!(
            " This is round {round}: you sent the earlier result back. Focus on whether the blocking issues from your earlier review are resolved without regressions; \
             note any remaining minor caveats for @{LEAD} and pass rather than sending it back for small nits."
        )
    } else {
        String::new()
    };
    format!("Verify the work of @{worker}.{again}\n\nThe task they were given:\n\n{task}\n\nTheir report:\n\n{report}\n\nEnd with `VERDICT: PASS` or `VERDICT: FAIL`.")
}

pub fn rework_prompt(review: &str) -> String {
    format!(
        "@{REVIEWER} verified your work and sent it back:\n\n{review}\n\nFix what they found, then report again. If it cannot be fixed within your task, \
         because the task itself has to change, do not repeat the work: start your reply with `BLOCKED:` and say what the lead has to decide."
    )
}

/// A worker's answer to the reviewer that says the task itself has to change: more rounds of review would change
/// nothing.
pub fn blocked(report: &str) -> bool {
    report
        .trim_start_matches(|letter: char| letter.is_whitespace() || matches!(letter, '*' | '_' | '`' | '#' | '>'))
        .get(..7)
        .is_some_and(|prefix| prefix.eq_ignore_ascii_case("BLOCKED"))
}

/// A worker's reply asking the lead a question before finishing the task: goes straight to the lead without going
/// through the reviewer. Accepts optional markdown wrappers or a leading `@lead` address.
pub fn asks_lead(report: &str) -> bool {
    let mut rest = report.trim_start_matches(|letter: char| letter.is_whitespace() || matches!(letter, '*' | '_' | '`' | '#' | '>'));
    if let Some(after) = rest.strip_prefix('@') {
        let len = after.find(|letter: char| !(letter.is_ascii_alphanumeric() || letter == '-')).unwrap_or(after.len());
        if after[..len].eq_ignore_ascii_case(LEAD) {
            rest = after[len..].trim_start_matches(|letter: char| {
                letter.is_whitespace() || matches!(letter, '*' | '_' | '`' | '#' | '>' | ':' | ',' | '-' | '—' | '–')
            });
        }
    }
    let Some(after_q) = rest.get(..8).filter(|prefix| prefix.eq_ignore_ascii_case("QUESTION")).map(|_| &rest[8..]) else {
        return false;
    };
    after_q.trim_start_matches(|letter: char| matches!(letter, '*' | '_' | '`' | ' ')).starts_with(':')
}

/// What the lead says in the chat when the person stops the team. The person stopped it, so it waits on nobody.
pub const STOPPED: &str = "Stopped before the team finished.";

/// Whether the lead's latest reply to the person waits on them: it asks them something, or it is an error that ended
/// the run.
pub fn waiting(kind: MessageKind, body: &str) -> Option<Waiting> {
    match kind {
        MessageKind::Error if body != STOPPED => Some(Waiting::Stopped),
        MessageKind::Message if asks_person(body) => Some(Waiting::Question),
        _ => None,
    }
}

/// Whether a reply asks the person something, read from how it ends, as the agent wrote it: with a line that ends in
/// a question mark and two choices or more under it as a list, or with a `QUESTION:` line, with choices under it or
/// none. Either line may be dressed in markdown, as `**Which one?**`; a heading is a title, and asks nothing. The
/// chat draws the same replies with their choices to pick from.
fn asks_person(body: &str) -> bool {
    let dressing = |letter: char| letter.is_whitespace() || matches!(letter, '*' | '_' | '`' | '#' | '>');
    // A line set in under a list item is more of that item.
    let set_in = |line: &str| line.starts_with("  ") || line.starts_with('\t');
    // A list item: a dash, star or plus, or a number with a dot or a bracket, then a space and what it says.
    let choice = |line: &str| {
        let line = line.strip_prefix(' ').unwrap_or(line);
        let digits = line.find(|letter: char| !letter.is_ascii_digit()).unwrap_or(line.len());
        let marker = if digits > 0 { line[digits..].strip_prefix(['.', ')']) } else { line.strip_prefix(['-', '*', '+']) };
        marker.is_some_and(|after| after.starts_with([' ', '\t']) && !after.trim().is_empty())
    };
    let mut choices = 0;
    // Lines set in with no choice over them yet: they stand between the question and its choices.
    let mut loose = false;
    for line in body.lines().rev().filter(|line| !line.trim().is_empty()) {
        if set_in(line) {
            loose = true;
        } else if choice(line) {
            (choices, loose) = (choices + 1, false);
        } else {
            let rest = line.trim_start_matches(dressing);
            let labelled = rest
                .get(..8)
                .filter(|word| word.eq_ignore_ascii_case("QUESTION"))
                .and_then(|_| rest[8..].trim_start_matches(dressing).strip_prefix(':'))
                .is_some_and(|ask| !ask.trim_matches(dressing).is_empty());
            let asks = !line.trim_start().starts_with('#') && line.trim_end_matches(dressing).ends_with(['?', '\u{ff1f}']);
            return !loose && (labelled || (asks && choices >= 2));
        }
    }
    false
}

/// What the reviewer made of a worker's result.
pub enum Checked {
    /// The team has no reviewer, or the task was not a worker's.
    NotAsked,
    /// The worker stopped to ask the lead a question before finishing; skipped the reviewer.
    AskedLead,
    /// The reviewer's last review, its verdict, and the rounds it took.
    Reviewed(Verdict, String, usize),
    /// The reviewer could not review it. Why is the person's to read: it names the CLI.
    Unavailable,
}

/// How one task ended, as the one who gave it is told.
pub struct Outcome {
    pub handle: String,
    /// The agent's last report, or why there is none.
    pub report: Result<String, String>,
    pub checked: Checked,
}

impl Outcome {
    /// The outcome in full: who, how the reviewer judged it, the report, and the review. A turn that failed is told
    /// without its error, which names the CLI that sits in the seat: the person reads that in the thread.
    pub fn told(&self) -> String {
        // Names without the @: the lead writes its answer in the words it was told the results in, and a
        // line of an answer that starts with a handle would hand out work.
        let name = self.handle.as_str();
        let (heading, review) = match (&self.report, &self.checked) {
            (Err(_), _) => (format!("{name} could not do the task"), None),
            (_, Checked::NotAsked) => (name.to_owned(), None),
            (_, Checked::AskedLead) => (format!("{name} · asked you a question (not yet reviewed)"), None),
            (_, Checked::Reviewed(Verdict::Pass, review, rounds)) => {
                (format!("{name} · verified by the reviewer{}", if *rounds > 1 { format!(" in round {rounds}") } else { String::new() }), Some(review.as_str()))
            }
            (_, Checked::Reviewed(Verdict::Fail, review, rounds)) => {
                (format!("{name} · NOT verified: the reviewer still found problems after {rounds} round(s)"), Some(review.as_str()))
            }
            (_, Checked::Unavailable) => {
                (format!("{name} · NOT verified: the reviewer could not review it"), Some("The reviewer's turn could not finish. The person can see why."))
            }
        };
        let report = match &self.report {
            Ok(report) => report,
            Err(_) => "Their turn could not finish. The person can see why.",
        };
        let review = review.map(|review| format!("\n\nThe review:\n\n{review}")).unwrap_or_default();
        format!("### {heading}\n\n{report}{review}")
    }
}

/// What the lead is told when a round of its delegation is over.
pub fn results_prompt(outcomes: &[Outcome], last_round: bool, person: &str) -> String {
    let told: Vec<String> = outcomes.iter().map(Outcome::told).collect();
    let has_question = outcomes.iter().any(|outcome| matches!(outcome.checked, Checked::AskedLead));
    let next = if last_round {
        format!(
            "That was the last round of delegation for this request. \
             Answer @{person} now (start with @{person}), naming teammates without the @ (worker-1, reviewer)."
        )
    } else if has_question {
        format!(
            "A worker asked you a question. If you know the answer or can decide within @{person}'s request, answer them by delegating back to their @handle so they can finish. \
             Only if you are also unsure, or only @{person} can decide, stop and ask @{person} (start with @{person}), naming teammates without the @ (worker-1, reviewer): a line that starts with a teammate's @handle is always a new task."
        )
    } else {
        format!(
            "Delegate again if more is needed. \
             Otherwise answer @{person} (start with @{person}), naming teammates without the @ (worker-1, reviewer): a line that starts with a teammate's @handle is always a new task."
        )
    };
    format!("Results from your team:\n\n{}\n\n{next}", told.join("\n\n"))
}

/// Prompt given to `@reviewer` for a single completion-level check against the unified diff.
pub fn completion_review_prompt(request: &str, proposed_answer: &str, diff_stat: &str, diff: &str, round: usize) -> String {
    let again = if round > 1 {
        format!(
            " This is completion check round {round}: you sent the earlier state back. Focus on whether the blocking defects you raised are resolved without regressions."
        )
    } else {
        String::new()
    };
    format!(
        "Verify the completed changes against the user's request.{again}\n\n\
         User request:\n{request}\n\n\
         Proposed answer from @{LEAD}:\n{proposed_answer}\n\n\
         Changed files:\n{diff_stat}\n\n\
         Unified diff:\n```diff\n{diff}\n```\n\n\
         End with `VERDICT: PASS` or `VERDICT: FAIL`."
    )
}

/// Prompt given to `@lead` when `@reviewer` finds blocking defects during completion review.
pub fn completion_rework_prompt(review: &str, person: &str) -> String {
    format!(
        "The reviewer checked the completed diff and sent it back:\n\n{review}\n\n\
         Fix the blocking issues directly or delegate to a teammate (starting a line with their @handle), then answer @{person} (starting with @{person})."
    )
}

/// Prompt given to a worker when integrating its branch hits merge conflicts against the workstream branch.
pub fn conflict_prompt(files: &[String]) -> String {
    let list = if files.is_empty() {
        "- (run `git status` to inspect unmerged paths)".to_owned()
    } else {
        files.iter().map(|file| format!("- {file}")).collect::<Vec<_>>().join("\n")
    };
    format!(
        "Integrating your changes into the workstream branch hit merge conflicts in:\n{list}\n\n\
         The workstream branch has been merged into your checkout leaving conflict markers. \
         Resolve the conflicts in those files, verify the code still passes checks, and reply with what you resolved."
    )
}

/// What the person wrote while the team was at work, for the lead's next turn.
pub fn followup_prompt(messages: &[String]) -> String {
    format!("While the team was working, the person wrote:\n\n{}", messages.join("\n\n"))
}

/// What the lead is told when the person writes while teammates are still working, so the lead can answer
/// immediately or delegate additional work without waiting for the running round to finish.
pub fn steering_prompt(still_working: &[String], finished: &[Outcome], messages: &[String], last_round: bool, person: &str) -> String {
    let mut parts = Vec::new();
    if !finished.is_empty() {
        let told: Vec<String> = finished.iter().map(Outcome::told).collect();
        parts.push(format!("Results received so far:\n\n{}", told.join("\n\n")));
    }
    let status = if still_working.is_empty() {
        String::new()
    } else {
        format!("Still working in the background: {}. ", still_working.join(", "))
    };
    let next = if last_round {
        format!(
            "{status}Answer @{person} now (start with @{person}), naming teammates without the @ (worker-1, reviewer). \
             Any teammates still working will finish and report back to you once done."
        )
    } else {
        format!(
            "{status}Reply to @{person} right away (start with @{person}), or delegate a new task on a line starting with a teammate's @handle if needed. \
             When only mentioning a teammate, write their handle without the @ (worker-1, reviewer). \
             Any teammates still working will keep running and report back to you once done."
        )
    };
    parts.push(format!("While your team was working, @{person} wrote:\n\n{}\n\n{next}", messages.join("\n\n")));
    parts.join("\n\n")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{agents, Access, ProviderId, Seat, TeamChoice};
    use crate::providers::agent_name;

    /// A reply waits on the person when it ends with a question and its choices, or with a `QUESTION:` line; an
    /// error that ended the run does too, and the line the person's own Stop leaves does not.
    #[test]
    fn reads_what_waits_on_the_person() {
        // As a CLI writes one unasked: a question, in bold or not, and the choices under it.
        let raw = "The question tool isn't available here.\n\n**Should the export be CSV or JSON?**\n\n1. CSV\n2. JSON";
        assert_eq!(waiting(MessageKind::Message, raw), Some(Waiting::Question));
        let detailed = "Which database should the export use?\n- **SQLite**\n  One file in the folder.\n- **Postgres**\n  For several machines.\n";
        assert_eq!(waiting(MessageKind::Message, detailed), Some(Waiting::Question));
        // Not a question: one choice, words after the choices, a list under a title or under a line that asks nothing,
        // and a question with nothing to pick from.
        assert_eq!(waiting(MessageKind::Message, "Ship it now?\n- Yes"), None);
        assert_eq!(waiting(MessageKind::Message, "CSV or JSON?\n1. CSV\n2. JSON\n\nI went with CSV."), None);
        assert_eq!(waiting(MessageKind::Message, "## What changed?\n- The parser\n- Its tests"), None);
        assert_eq!(waiting(MessageKind::Message, "What changed:\n- The parser\n- Its tests"), None);
        assert_eq!(waiting(MessageKind::Message, "Done. Want me to commit it?"), None);
        assert_eq!(waiting(MessageKind::Message, "Which one?\n    let x = 1;\n- CSV\n- JSON"), None);

        let asked = "@You We need your call.\n\nQUESTION: Should part six target prod or staging?\n- Staging (recommended): safe\n- Production: live";
        assert_eq!(waiting(MessageKind::Message, asked), Some(Waiting::Question));
        assert_eq!(waiting(MessageKind::Message, "Done.\n\n**QUESTION:** Which date?\n1. Monday\n2) Friday\n"), Some(Waiting::Question));
        assert_eq!(waiting(MessageKind::Message, "Which date should it carry?\nQUESTION: Monday or Friday?"), Some(Waiting::Question));
        assert_eq!(waiting(MessageKind::Message, "QUESTION: Which one?\n\nI went with Monday."), None);
        assert_eq!(waiting(MessageKind::Message, "QUESTION:\n- Monday\n- Friday"), None);
        assert_eq!(waiting(MessageKind::Message, "All done: both parts are verified."), None);
        assert_eq!(waiting(MessageKind::Message, "- Monday\n- Friday"), None);
        assert_eq!(waiting(MessageKind::Error, "Codex could not run: the model is overloaded."), Some(Waiting::Stopped));
        assert_eq!(waiting(MessageKind::Error, STOPPED), None);
        assert_eq!(waiting(MessageKind::Report, "QUESTION: JSON or CSV?"), None);
    }

    /// One seat on each CLI, each on a model whose name is nowhere else.
    fn team() -> Vec<Agent> {
        let seat = |provider, model: &str| Seat { provider, model: model.into(), effort: "xhigh".into() };
        let workers = vec![seat(ProviderId::Codex, "gpt-6.2-sol"), seat(ProviderId::Grok, "grok-4.6")];
        let team = TeamChoice {
            lead: seat(ProviderId::Claude, "fable"),
            workers,
            reviewer: Some(seat(ProviderId::Antigravity, "gemini-4-neon-high")),
            access: Access::Auto,
            auto: None,
            mode: None,
            customized: true,
        };
        agents(&team, agent_name)
    }

    /// What the lead writes on the way is for the person when it opens with their handle, and only then.
    #[test]
    fn tells_what_is_written_to_the_person() {
        assert!(to_person("@You All three reports are in; I'm spot-checking them.", "You"));
        assert!(to_person("  **@you** — nearly there", "You"));
        assert!(to_person("@Carmine: the build passes.", "Carmine"));
        assert!(to_person("@José, done.", "José"));
        // A longer name, a teammate, a mention further on, and words that are no handle.
        assert!(!to_person("@Younger is not you.", "You"));
        assert!(!to_person("@worker-1 Do part one.", "You"));
        assert!(!to_person("Telling @You later.", "You"));
        assert!(!to_person("Looking at the parser first.", "You"));
        assert!(!to_person("@", "You") && !to_person("", "You"));
    }

    #[test]
    fn user_handle_derives_safe_mention_handle() {
        assert_eq!(user_handle(""), "You");
        assert_eq!(user_handle("   "), "You");
        assert_eq!(user_handle("Carmine Potirniche"), "Carmine");
        assert_eq!(user_handle("@alex_dev!"), "alex_dev");
        assert_eq!(user_handle("12345"), "You");
        // Collisions with team handles fall back to "You" so they cannot trigger delegation.
        assert_eq!(user_handle("lead"), "You");
        assert_eq!(user_handle("Reviewer"), "You");
        assert_eq!(user_handle("worker-1"), "You");
        assert_eq!(user_handle("Subagent-2"), "You");
    }

    #[test]
    fn a_message_is_written_to_the_subagent_it_opens_with() {
        assert_eq!(addressed("@subagent-1 use blue").as_deref(), Some("subagent-1"));
        assert_eq!(addressed("  @Subagent-12, and add a test").as_deref(), Some("subagent-12"));
        assert_eq!(addressed("@subagent-3").as_deref(), Some("subagent-3"));
        // One spoken of further on, a teammate of another kind, and a name that only starts like one are not it.
        assert_eq!(addressed("What is @subagent-1 doing?"), None);
        assert_eq!(addressed("@worker-1 use blue"), None);
        assert_eq!(addressed("@subagent- use blue"), None);
        assert_eq!(addressed("@subagent-1x use blue"), None);
        assert_eq!(addressed("subagent-1 use blue"), None);
        assert!(subagent_followup_prompt(&["@subagent-1 use blue".to_owned()]).contains("\n\n@subagent-1 use blue\n\n"));
    }

    /// What one agent reads says nothing of who the others are: no CLI, no model, no maker, no effort.
    #[test]
    fn agents_know_each_other_by_handle_alone() {
        let team = team();
        let outcomes = [
            Outcome { handle: "worker-1".into(), report: Ok("Built the parser.".into()), checked: Checked::Reviewed(Verdict::Pass, "VERDICT: PASS".into(), 1) },
            // A failed turn's error names the CLI, as `providers::run` writes it.
            Outcome { handle: "worker-2".into(), report: Err("Codex could not run: gpt-6.2-sol is not available.".into()), checked: Checked::NotAsked },
            Outcome { handle: "worker-1".into(), report: Ok("Wrote the docs.".into()), checked: Checked::Unavailable },
        ];
        let mut read: Vec<String> = team
            .iter()
            .flat_map(|agent| {
                [
                    brief(agent, &team, "/work/project", "Carmine", ReviewCadence::Completion, true),
                    brief(agent, &team, "/work/project", "Carmine", ReviewCadence::PerWorker, false),
                ]
            })
            .collect();
        read.extend([
            task_prompt("Build the parser."),
            review_prompt("worker-1", "Build the parser.", "Built the parser.", 2),
            rework_prompt("The tests are missing.\nVERDICT: FAIL"),
            completion_review_prompt("Add export.", "@Carmine Done.", " 1 file changed", "+pub fn export() {}", 2),
            completion_rework_prompt("Missing test.\nVERDICT: FAIL", "Carmine"),
            conflict_prompt(&["src/lib.rs".into()]),
            results_prompt(&outcomes, false, "Carmine"),
            followup_prompt(&["Also the docs.".into()]),
            steering_prompt(&["worker-1".into()], &outcomes[..1], &["Keep the old flag.".into()], false, "Carmine"),
        ]);
        read.extend(team.iter().map(|agent| roster(agent, &team, ReviewCadence::Completion)));
        read.extend(team.iter().map(|agent| roster(agent, &team, ReviewCadence::PerWorker)));
        let names: Vec<String> =
            team.iter().flat_map(|agent| [agent.name.clone(), agent.model.clone(), agent.provider.as_str().to_owned(), agent.effort.clone()]).collect();
        for text in &read {
            let lower = text.to_lowercase();
            for name in names.iter().map(String::as_str).chain(["anthropic", "openai", "google", "gemini", "gpt", "agy", "xai"]) {
                assert!(!lower.contains(&name.to_lowercase()), "`{name}` is in what an agent reads:\n{text}");
            }
        }
        // The lead knows whom it works for and whom it can delegate to.
        assert!(read[0].contains("start your message by mentioning @Carmine"), "{}", read[0]);
        assert!(read[0].contains("Your team: @worker-1, @worker-2, @reviewer."), "{}", read[0]);
    }

    /// A session that goes on after the team changed is told the new team, and only when what its brief says of
    /// its teammates changed.
    #[test]
    fn a_changed_team_is_told() {
        let before = team();
        let fewer = |team: &[Agent]| team.iter().filter(|agent| agent.handle != "worker-2").cloned().collect::<Vec<_>>();
        let no_reviewer = |team: &[Agent]| team.iter().filter(|agent| agent.role != Role::Reviewer).cloned().collect::<Vec<_>>();
        let (lead, worker, reviewer) = (&before[0], &before[1], &before[3]);
        assert_eq!(
            roster(lead, &fewer(&before), ReviewCadence::PerWorker),
            "The team changed. Your team is now: @worker-1, @reviewer. A worker's result is verified by @reviewer before it comes back to you."
        );
        assert_ne!(roster(lead, &before, ReviewCadence::Completion), roster(lead, &fewer(&before), ReviewCadence::Completion));
        assert!(roster(lead, &before, ReviewCadence::Completion).contains("completion check"));
        // In Completion mode workers always report to @lead, so toggling reviewer alters nothing in their brief.
        assert_eq!(roster(worker, &before, ReviewCadence::Completion), "");
        assert_eq!(roster(worker, &no_reviewer(&before), ReviewCadence::Completion), "");
        // In PerWorker mode a worker's brief names only the lead and the reviewer.
        assert_eq!(roster(worker, &before, ReviewCadence::PerWorker), roster(worker, &fewer(&before), ReviewCadence::PerWorker));
        assert_ne!(roster(worker, &before, ReviewCadence::PerWorker), roster(worker, &no_reviewer(&before), ReviewCadence::PerWorker));
        assert!(roster(worker, &no_reviewer(&before), ReviewCadence::PerWorker).contains("There is no reviewer now"));
        assert_eq!(roster(reviewer, &before, ReviewCadence::Completion), "");
    }

    #[test]
    fn handle_lines_become_tasks() {
        let text = "@You I'll split this in two.\n\n@worker-1 Build the parser.\nKeep it in `src/parse.rs`.\n\n**@worker-2**: Write the docs.\n\n```\n@worker-1 not a task\n```\nThanks.";
        let tasks = delegation(text, &team(), LEAD);
        assert_eq!(tasks.len(), 2);
        assert_eq!(tasks[0], Task { to: "worker-1".into(), body: "Build the parser.\nKeep it in `src/parse.rs`.".into() });
        assert_eq!(tasks[1].to, "worker-2");
        assert_eq!(tasks[1].body, "Write the docs.\n\n```\n@worker-1 not a task\n```\nThanks.");
        assert_eq!(opening(text, &team(), LEAD), "@You I'll split this in two.");
    }

    #[test]
    fn several_handles_share_a_task_and_repeats_join() {
        let tasks = delegation("@worker-1 @worker-2 Read the README.\n@worker-1 Then list the scripts.", &team(), LEAD);
        assert_eq!(tasks.len(), 2);
        assert_eq!(tasks[0].body, "Read the README.\nThen list the scripts.");
        assert_eq!(tasks[1], Task { to: "worker-2".into(), body: "Read the README.".into() });
    }

    #[test]
    fn an_answer_is_not_a_delegation() {
        let team = team();
        assert!(delegation("@You Done. Thanks to @worker-1 the parser works, and @reviewer verified it.", &team, LEAD).is_empty());
        assert!(delegation("@lead talks to itself\n@nobody is not on the team", &team, LEAD).is_empty());
        assert!(delegation("@worker-10 is not @worker-1", &team, LEAD).is_empty());
    }

    /// What the lead writes before its first task is its word to the person; a reply that starts with a task,
    /// or hands none out, has none.
    #[test]
    fn the_words_before_the_first_task_are_for_the_person() {
        let team = team();
        let reply = "On it: worker-1 builds the parser and worker-2 writes the docs.\n\n```\n@worker-1 not a task\n```\n\n@worker-1 Build the parser.\n@worker-2 Write the docs.";
        assert_eq!(opening(reply, &team, LEAD), "On it: worker-1 builds the parser and worker-2 writes the docs.\n\n```\n@worker-1 not a task\n```");
        assert_eq!(opening("@worker-1 Build the parser.\nThanks.", &team, LEAD), "");
        assert_eq!(opening("**@worker-2**: Write the docs.", &team, LEAD), "");
    }

    #[test]
    fn verdicts() {
        assert_eq!(verdict("All tests pass.\n\nVERDICT: PASS"), Verdict::Pass);
        assert_eq!(verdict("Looks fine.\n**Verdict: pass**\n"), Verdict::Pass);
        assert_eq!(verdict("VERDICT: PASS\nOn second thought:\nVERDICT: FAIL"), Verdict::Fail);
        assert_eq!(verdict("I think it passes."), Verdict::Fail);
    }

    /// The lead answers in the words it was given: results that began a line with a handle would come back
    /// as tasks.
    #[test]
    fn results_name_teammates_without_the_at() {
        let outcomes = [
            Outcome { handle: "worker-1".into(), report: Ok("Built the parser.".into()), checked: Checked::Reviewed(Verdict::Pass, "VERDICT: PASS".into(), 2) },
            Outcome { handle: "worker-2".into(), report: Ok("Wrote the docs.".into()), checked: Checked::Reviewed(Verdict::Fail, "VERDICT: FAIL".into(), 3) },
            Outcome { handle: REVIEWER.into(), report: Err("The CLI stopped.".into()), checked: Checked::NotAsked },
        ];
        for last_round in [false, true] {
            let told = results_prompt(&outcomes, last_round, "You");
            assert!(told.contains("### worker-1 · verified by the reviewer in round 2") && told.contains("### reviewer could not do the task"));
            assert!(told.contains("@You"));
            assert!(delegation(&told, &team(), LEAD).is_empty());
        }
    }

    #[test]
    fn a_worker_can_say_the_task_has_to_change() {
        assert!(blocked("BLOCKED: package.json says ES modules, the task says CommonJS."));
        assert!(blocked("\n**Blocked:** the lead has to decide."));
        assert!(!blocked("Fixed it. Nothing is blocked now."));
    }

    #[test]
    fn a_worker_can_ask_the_lead_a_question() {
        assert!(asks_lead("QUESTION: Should the endpoint return 404 or an empty list?"));
        assert!(asks_lead("\n**QUESTION:** Which serializer should we use?"));
        assert!(asks_lead("**Question**: Keep the legacy field?"));
        assert!(asks_lead("@lead QUESTION: Should I keep backward compatibility?"));
        assert!(asks_lead("**@lead**\n\nQUESTION: Which config file takes precedence?"));
        assert!(asks_lead("> ## QUESTION: Should retries be exponential?"));
        assert!(!asks_lead("Fixed the parser. Let me know if you have any questions."));
        assert!(!asks_lead("Questionable behavior was fixed."));
        assert!(!asks_lead("Questions in the README were updated."));

        let outcomes = [Outcome {
            handle: "worker-1".into(),
            report: Ok("QUESTION: Should the export use CSV or JSON?".into()),
            checked: Checked::AskedLead,
        }];
        let told = results_prompt(&outcomes, false, "Carmine");
        assert!(told.contains("### worker-1 · asked you a question (not yet reviewed)"), "{told}");
        assert!(told.contains("answer them by delegating back to their @handle"), "{told}");
        assert!(told.contains("Only if you are also unsure, or only @Carmine can decide, stop and ask @Carmine"), "{told}");
        assert!(delegation(&told, &team(), LEAD).is_empty());
    }

    #[test]
    fn briefs_are_unhobbled_and_skip_git_workarounds() {
        let team = team();
        let lead_brief = brief(&team[0], &team, "/work/project", "Carmine", ReviewCadence::Completion, true);
        let worker_brief = brief(&team[1], &team, "/work/project", "Carmine", ReviewCadence::Completion, true);
        let reviewer_brief = brief(&team[3], &team, "/work/project", "Carmine", ReviewCadence::Completion, true);
        let outcomes = [Outcome {
            handle: "worker-1".into(),
            report: Ok("Done.".into()),
            checked: Checked::NotAsked,
        }];
        let results = results_prompt(&outcomes, true, "Carmine");

        for text in [&lead_brief, &worker_brief, &reviewer_brief, &results] {
            for banned in ["temporary git worktrees", "temporary per-worker branches", "IMPORTANT", "MUST", "double-check"] {
                assert!(!text.contains(banned), "unexpected `{banned}` in:\n{text}");
            }
        }
        // What an agent's CLI does with git is its own: no brief speaks of a checkout, a branch or a merge, and none
        // says how to ask the person something.
        for text in [&lead_brief, &worker_brief, &reviewer_brief] {
            for gone in ["isolated", "checkout", "worktree", "branch", "merge", "git", "(recommended)", "do not guess"] {
                assert!(!text.contains(gone), "unexpected `{gone}` in:\n{text}");
            }
        }
        assert!(!lead_brief.contains("QUESTION: "), "{lead_brief}");
        assert!(worker_brief.contains("Your report goes back to @lead."), "{worker_brief}");
        assert!(reviewer_brief.contains("Pass by default"), "{reviewer_brief}");
        assert!(reviewer_brief.contains("unrequested refactors"), "{reviewer_brief}");
        assert!(reviewer_brief.contains("style preferences"), "{reviewer_brief}");
        assert!(delegation(&completion_rework_prompt("Broken build.\nVERDICT: FAIL", "Carmine"), &team, LEAD).is_empty());
        assert!(delegation(&results, &team, LEAD).is_empty());
    }

    #[test]
    fn direct_and_subagent_briefs_describe_mcp_without_banned_words() {
        let direct = direct_brief("/work/project", "Carmine", &["claude", "grok"]);
        assert!(direct.contains("umbratic_spawn_agents"));
        assert!(direct.contains("umbratic_list_providers"));
        assert!(direct.contains("claude, grok"));
        assert!(direct.contains("in this same folder"));

        let ro = subagent_brief("subagent-1", "/work/project", true);
        assert!(ro.contains("without making edits"));
        assert!(ro.contains("subagent-1"));

        let rw = subagent_brief("subagent-2", "/work/project", false);
        assert!(rw.contains("working in /work/project"));
        assert!(rw.contains("at the same time"));

        // They work in the folder itself: nothing tells them of a copy of it, or of what Umbratic would do with one.
        for text in [&direct, &ro, &rw] {
            for gone in ["isolated", "checkout", "worktree", "merge", "QUESTION", "(recommended)", "do not guess"] {
                assert!(!text.contains(gone), "unexpected `{gone}` in:\n{text}");
            }
        }

        for text in [&direct, &ro, &rw] {
            for banned in ["temporary git worktrees", "temporary per-worker branches", "IMPORTANT", "MUST", "double-check"] {
                assert!(!text.contains(banned), "unexpected `{banned}` in:\n{text}");
            }
        }
    }
}
