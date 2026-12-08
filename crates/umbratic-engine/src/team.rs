//! How a team talks: what each agent is told about its place, how an `@handle` at the start of a line hands work
//! to a teammate, what the lead says to the person before it does, and how the reviewer's verdict is read. Only
//! words: `engine.rs` runs the turns.
//!
//! Agents know each other by handle alone. Nothing here says which CLI or model sits in a seat, so a worker cannot
//! write for the reviewer it expects, and a reviewer cannot go easy on its own kind. Only the person sees that.

use crate::model::{Agent, MessageKind, Role, Verdict, Waiting, LEAD, REVIEWER};

/// How often the lead may delegate for one request before it has to answer.
pub const DELEGATION_ROUNDS: usize = 8;

/// The person's `@`-mention handle: the first word of their display name (stripped to handle characters), or `"You"`.
/// Falls back to `"You"` if empty or if it would collide with a teammate handle (`lead`, `reviewer`, `worker-*`).
pub fn user_handle(user_name: &str) -> String {
    let first = user_name.split_whitespace().next().unwrap_or("");
    let cleaned: String = first
        .trim_start_matches('@')
        .chars()
        .filter(|ch| ch.is_alphanumeric() || matches!(ch, '_' | '-'))
        .collect();
    let lower = cleaned.to_ascii_lowercase();
    let collides = lower == LEAD || lower == REVIEWER || lower.starts_with("worker-");
    if !collides && cleaned.chars().next().is_some_and(char::is_alphabetic) {
        cleaned
    } else {
        "You".to_owned()
    }
}

/// What an agent is told once, at the start of its session.
pub fn brief(agent: &Agent, team: &[Agent], folder: &str, person: &str) -> String {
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
        Role::Lead => format!(
            "You are @{LEAD}, the lead of a team of coding agents in Umbratic. The team works in the folder {folder} for @{person}. \
             Whenever you speak directly to @{person} — whether in your opening line before delegating or in your final answer — start your message by mentioning @{person} (for example: `@{person} ...`). \
             You are the only one they talk to: whoever they name in what they write, it is you they are writing to, and you decide who does what.\n\n\
             Your team: {team}.\n\n\
             To hand work to a teammate, start a line with their handle and write the task after it:\n\n\
             @worker-1 Add the export endpoint and its tests.\n\n\
             Everything up to the next line that starts with a handle is that teammate's task. A teammate knows nothing of this conversation, \
             so each task must stand on its own: the goal, the files, what done looks like. Tasks given in the same reply run at the same time, \
             so do not give two teammates the same files.\n\n\
             Before the first task of a reply, write @{person} a line or two starting with @{person}, as you would to a colleague in a chat: what you are starting and who is on it. \
             They read that at once, while the team works.\n\n\
             {reviewed}You get every result of a round together, and can then delegate again or answer.\n\n\
             A reply with no line that starts with a handle is your answer to @{person}; start it with @{person}. They do not read what your teammates wrote, so make it complete. \
             An @ with a teammate's handle sends work, so when you only speak of a teammate, to @{person} or inside a task, write the name without it: worker-1, reviewer. \
             Answer a small request yourself, without delegating.\n\n\
             After the reviewer accepts the workers' changes and before giving your final answer, keep the repository clean: always remove any temporary git worktrees \
             and delete temporary per-worker branches once their work is integrated. If the completed work lives on a branch and @{person} has not already said whether \
             to merge it into the main branch or leave it on a branch, end your final answer with a `QUESTION:` asking where they want it — list concrete choices \
             (such as keeping the branch or merging into main) with your recommended option first marked `(recommended)`.\n\n\
             Workers will stop and ask you a question (starting with `QUESTION:`) whenever they are unsure or face a decision they should not make alone. \
             {question_routing}If you know the answer or can make the call within @{person}'s request, answer the worker yourself by delegating back to them with your decision. \
             Only if you are also unsure, or only @{person} can decide, stop and prompt @{person} directly (starting with @{person}).\n\n\
             When only @{person} can decide something, do not guess: ask them as your answer. Say first, in a short paragraph, what you found \
             and why the decision is theirs. If there are choices, end the reply with a line that starts with `QUESTION:` and the choices under it \
             as a list, the one you recommend first and marked so, each with what choosing it means after a colon:\n\n\
             QUESTION: Which database should the export use?\n\
             - SQLite (recommended): one file in the folder, nothing to install\n\
             - Postgres: for when several machines have to share the data\n\n\
             They pick one or write back in their own words.\n\n\
             {by_handle}",
            team = teammates.join(", "),
            reviewed = if has_reviewer { "A worker's result is verified by @reviewer before it comes back to you. " } else { "" },
            question_routing = if has_reviewer { "Those questions come straight to you without going through @reviewer. " } else { "" },
            by_handle = by_handle("a task"),
        ),
        Role::Worker => format!(
            "You are @{handle}, a worker on a team of coding agents in Umbratic. The team works in the folder {folder}. \
             @{LEAD} leads it and gives you tasks, which other workers may be doing beside you in the same folder: touch only what your task needs.\n\n\
             Do the task with your own tools, then reply with a report: what you did, the files you changed, how you checked it, and anything left open. \
             If you create a temporary git worktree or branch for your task, include its exact path and branch name in your report so @{LEAD} can integrate the changes and remove the worktree afterward. \
             {reviewed}\n\n\
             Whenever you are unsure about something, the task is ambiguous, or you face a decision you should not make on your own, do not guess: \
             stop and ask @{LEAD} directly by starting your reply with `QUESTION:` followed by what you need decided and any options or context. \
             {question_routing}@{LEAD} will answer you (or ask the person if @{LEAD} is also unsure) and follow up with your next step.\n\n\
             {by_handle}",
            handle = agent.handle,
            reviewed = if has_reviewer { "Your report goes to @reviewer, who verifies the work before it reaches the lead. If @reviewer sends it back, fix what they found and report again." } else { "Your report goes back to whoever gave you the task." },
            question_routing = if has_reviewer { "Questions to @lead go straight to @lead without going through @reviewer; " } else { "" },
            by_handle = by_handle("a report"),
        ),
        Role::Reviewer => format!(
            "You are @{REVIEWER}, the reviewer on a team of coding agents in Umbratic. The team works in the folder {folder}. \
             You receive a task and the report of the worker who did it. Verify the work yourself before it reaches @{LEAD}, and do not fix anything yourself. \
             Match your verification to the task: for code changes, read the diff and run the relevant checks or tests; for read-only research, audits, or plans \
             where no files changed, verify the key claims against the code directly and do not run test suites or builds unless the task asked for them. \
             Workers work in this folder at the same time, each on a task of its own: a file or change that the task did not ask for may be \
             another worker's, so name it in your review but do not fail the work for it.\n\n\
             @{LEAD} always reads your review, including when you pass. Use `VERDICT: FAIL` only for blocking problems that the worker must fix before @{LEAD} can use the result: \
             broken or wrong code, failing tests or builds, missing task requirements, regressions, or major factual errors that would mislead @{LEAD}'s decision. \
             Do not fail for minor wording tweaks, style preferences, small caveats, or secondary details you can simply clarify in a sentence or two for @{LEAD} — \
             note those briefly and end with `VERDICT: PASS`.\n\n\
             End every review with exactly one line, `VERDICT: PASS` or `VERDICT: FAIL`. With FAIL, list only the blocking items that must change: your review goes back to the worker.\n\n\
             {by_handle}",
            by_handle = by_handle("a review"),
        ),
    }
}

/// What an agent's brief says of its teammates, said again for a session that continues after the team changed.
/// Empty when the brief says nothing that a change of team alters, as the reviewer's.
pub fn roster(agent: &Agent, team: &[Agent]) -> String {
    let has_reviewer = team.iter().any(|other| other.role == Role::Reviewer);
    match agent.role {
        Role::Lead => {
            let teammates: Vec<String> = team.iter().filter(|other| other.role != Role::Lead).map(|other| format!("@{}", other.handle)).collect();
            let reviewed = if has_reviewer {
                "A worker's result is verified by @reviewer before it comes back to you."
            } else {
                "No one verifies a worker's result before it comes back to you."
            };
            format!("The team changed. Your team is now: {}. {reviewed}", teammates.join(", "))
        }
        Role::Worker if has_reviewer => "The team changed. Your report goes to @reviewer, who verifies the work before it reaches the lead.".to_owned(),
        Role::Worker => "The team changed. There is no reviewer now: your report goes back to whoever gave you the task.".to_owned(),
        Role::Reviewer => String::new(),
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

/// Whether the lead's latest reply to the person waits on them: it ends with a `QUESTION:` line, the choices under it
/// as a list, or it is an error that ended the run. The line may be dressed in markdown, as `**QUESTION:**`.
pub fn waiting(kind: MessageKind, body: &str) -> Option<Waiting> {
    match kind {
        MessageKind::Error if body != STOPPED => Some(Waiting::Stopped),
        MessageKind::Message => {
            let dressing = |letter: char| letter.is_whitespace() || matches!(letter, '*' | '_' | '`' | '#' | '>');
            // A list item: a dash, star or plus, or a number with a dot or a bracket, then a space.
            let choice = |line: &str| {
                let line = line.trim_start();
                let digits = line.find(|letter: char| !letter.is_ascii_digit()).unwrap_or(line.len());
                let marker = if digits > 0 { line[digits..].strip_prefix(['.', ')']) } else { line.strip_prefix(['-', '*', '+']) };
                marker.is_some_and(|after| after.starts_with(char::is_whitespace))
            };
            let last = body.lines().rev().find(|line| !line.trim().is_empty() && !choice(line))?;
            let rest = last.trim_start_matches(dressing);
            let asked = rest.get(..8).filter(|word| word.eq_ignore_ascii_case("QUESTION")).map(|_| rest[8..].trim_start_matches(dressing))?;
            asked.strip_prefix(':').filter(|ask| !ask.trim_matches(dressing).is_empty()).map(|_| Waiting::Question)
        }
        _ => None,
    }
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
            "That was the last round of delegation for this request. Before answering, remove any temporary git worktrees and integrated per-worker branches so the repository stays clean; \
             if the work is on a branch and @{person} has not said where they want it, end with a `QUESTION:` offering concrete branch or merge choices with your recommendation first. \
             Answer @{person} now (start with @{person}), naming teammates without the @ (worker-1, reviewer)."
        )
    } else if has_question {
        format!(
            "A worker asked you a question. If you know the answer or can decide within @{person}'s request, answer them by delegating back to their @handle so they can finish. \
             Only if you are also unsure, or only @{person} can decide, stop and ask @{person} (start with @{person}), naming teammates without the @ (worker-1, reviewer): a line that starts with a teammate's @handle is always a new task."
        )
    } else {
        format!(
            "Delegate again if more is needed. Before giving your final answer, remove any temporary git worktrees and integrated per-worker branches so the repository stays clean; \
             if the work is on a branch and @{person} has not said whether to merge or keep it there, end with a `QUESTION:` offering choices with your recommendation first. \
             Otherwise answer @{person} (start with @{person}), naming teammates without the @ (worker-1, reviewer): a line that starts with a teammate's @handle is always a new task."
        )
    };
    format!("Results from your team:\n\n{}\n\n{next}", told.join("\n\n"))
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

    /// A reply waits on the person when its last line, the choices under it aside, asks them; an error that ended
    /// the run does too, and the line the person's own Stop leaves does not.
    #[test]
    fn reads_what_waits_on_the_person() {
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
            customized: true,
        };
        agents(&team, agent_name)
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
        let mut read: Vec<String> = team.iter().map(|agent| brief(agent, &team, "/work/project", "Carmine")).collect();
        read.extend([
            task_prompt("Build the parser."),
            review_prompt("worker-1", "Build the parser.", "Built the parser.", 2),
            rework_prompt("The tests are missing.\nVERDICT: FAIL"),
            results_prompt(&outcomes, false, "Carmine"),
            followup_prompt(&["Also the docs.".into()]),
            steering_prompt(&["worker-1".into()], &outcomes[..1], &["Keep the old flag.".into()], false, "Carmine"),
        ]);
        read.extend(team.iter().map(|agent| roster(agent, &team)));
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
            roster(lead, &fewer(&before)),
            "The team changed. Your team is now: @worker-1, @reviewer. A worker's result is verified by @reviewer before it comes back to you."
        );
        assert_ne!(roster(lead, &before), roster(lead, &fewer(&before)));
        // A worker's brief names only the lead and the reviewer.
        assert_eq!(roster(worker, &before), roster(worker, &fewer(&before)));
        assert_ne!(roster(worker, &before), roster(worker, &no_reviewer(&before)));
        assert!(roster(worker, &no_reviewer(&before)).contains("There is no reviewer now"));
        assert_eq!(roster(reviewer, &before), "");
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
    fn briefs_and_results_instruct_git_worktree_cleanup_and_branch_question() {
        let team = team();
        let lead_brief = brief(&team[0], &team, "/work/project", "Carmine");
        assert!(lead_brief.contains("temporary git worktrees"), "{lead_brief}");
        assert!(lead_brief.contains("temporary per-worker branches"), "{lead_brief}");
        assert!(lead_brief.contains("QUESTION:"), "{lead_brief}");
        assert!(lead_brief.contains("(recommended)"), "{lead_brief}");

        let worker_brief = brief(&team[1], &team, "/work/project", "Carmine");
        assert!(worker_brief.contains("temporary git worktree or branch"), "{worker_brief}");
        assert!(worker_brief.contains("exact path and branch name"), "{worker_brief}");

        let outcomes = [Outcome {
            handle: "worker-1".into(),
            report: Ok("Done on branch tmp-worker-1.".into()),
            checked: Checked::Reviewed(Verdict::Pass, "VERDICT: PASS".into(), 1),
        }];
        let told = results_prompt(&outcomes, false, "Carmine");
        assert!(told.contains("temporary git worktrees"), "{told}");
        assert!(told.contains("QUESTION:"), "{told}");
        assert!(delegation(&told, &team, LEAD).is_empty());
    }
}
