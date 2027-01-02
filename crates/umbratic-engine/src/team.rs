//! How a team talks: what each agent is told about its place, how what reaches the lead is worded, and how the
//! reviewer's verdict is read. Only words: `engine.rs` runs the turns.
//!
//! A channel's lead is its front desk: it answers the person, and starts tasks for workers with the tools Umbratic
//! gives it. Agents know each other by handle alone. Nothing here says which CLI or model sits in a seat, so a worker
//! cannot write for the reviewer it expects, and a reviewer cannot go easy on its own kind. Only the person sees that.

use crate::model::{Agent, BigJobs, MessageKind, Role, SkillText, UmbraticSkill, Verdict, Waiting, LEAD, REVIEWER};

/// What the lead replies, alone, when nothing it was told needs the person: it is not shown.
pub const NOTHING: &str = "NOTHING";

/// What a lead's reply says to the person: all of it but its lines of only `NOTHING` (outside code blocks), which are
/// not shown, wherever in the reply they fall.
pub fn spoken(reply: &str) -> String {
    let mut out: Vec<&str> = Vec::new();
    let mut fenced = false;
    for line in reply.trim().lines() {
        let bare = line.trim();
        if bare.starts_with("```") || bare.starts_with("~~~") {
            fenced = !fenced;
        }
        if !fenced && bare.trim_matches(['*', '`', '_', '.']) == NOTHING {
            continue;
        }
        // One blank line between paragraphs, even where a `NOTHING` stood between two.
        if bare.is_empty() && !fenced && out.last().is_none_or(|last| last.trim().is_empty()) {
            continue;
        }
        out.push(line);
    }
    while out.last().is_some_and(|last| last.trim().is_empty()) {
        out.pop();
    }
    out.join("\n")
}

/// How an agent that writes to the person is told to offer their next message (`suggestion`).
pub const SUGGEST: &str = "End every reply that finishes what the person asked with one more line, by itself: `<suggested-reply>…</suggested-reply>`, \
     holding the message they would most likely send you next, in their words and their language, at most ten words: the natural next step (`Run the tests`, `Do it for me`), \
     or their yes to what you offered (`Yes, do that`). Nearly every reply has one: leave the line out only when nothing sensible follows. Never thanks, praise or a question of yours, \
     and never what cannot be taken back, such as deleting, pushing or releasing. They do not see the line in your reply but as grey text in their message box, \
     where Enter sends it: say nothing about it.";

const SUGGESTED: &str = "<suggested-reply>";
const SUGGESTED_END: &str = "</suggested-reply>";
/// The longest suggestion that is offered, in characters: one that is read at a glance before Enter sends it.
const SUGGESTED_MOST: usize = 80;

/// A reply without its suggested next message (`SUGGEST`), and that message if it can be offered. One in a code block is
/// part of the reply.
pub fn suggestion(reply: &str) -> (String, Option<String>) {
    if !reply.contains(SUGGESTED) {
        return (reply.to_owned(), None);
    }
    let mut out: Vec<&str> = Vec::new();
    let mut offered = None;
    let mut fenced = false;
    let mut lines = reply.lines();
    while let Some(line) = lines.next() {
        let bare = line.trim();
        if bare.starts_with("```") || bare.starts_with("~~~") {
            fenced = !fenced;
        }
        let at = line.rfind(SUGGESTED).filter(|at| !fenced && (bare.ends_with(SUGGESTED_END) || line[..*at].trim().is_empty()));
        let Some(at) = at else {
            out.push(line);
            continue;
        };
        if !line[..at].trim().is_empty() {
            out.push(line[..at].trim_end());
        }
        let mut said = line[at + SUGGESTED.len()..].to_owned();
        // One written over several lines goes with all of them.
        while !said.contains(SUGGESTED_END) {
            let Some(more) = lines.next() else { break };
            said.push('\n');
            said.push_str(more);
        }
        offered = said.split_once(SUGGESTED_END).and_then(|(said, _)| offerable(said));
    }
    (out.join("\n").trim_end().to_owned(), offered)
}

/// A suggestion as it is offered, or None for one that is not: empty, too long to read at a glance, of several lines or
/// with characters that do not show, or a command of the CLI's.
fn offerable(said: &str) -> Option<String> {
    let said = said.trim().trim_matches(['"', '`', '“', '”']).trim();
    let hidden = |ch: char| {
        ch.is_control() || matches!(ch, '\u{200B}'..='\u{200F}' | '\u{202A}'..='\u{202E}' | '\u{2060}'..='\u{2069}' | '\u{FEFF}' | '\u{E0000}'..='\u{E007F}')
    };
    let shown = !said.is_empty() && said.chars().count() <= SUGGESTED_MOST && !said.contains(hidden);
    (shown && !said.starts_with(['/', '!'])).then(|| said.to_owned())
}

/// A reply as it is being written, up to where its suggestion begins.
pub fn before_suggestion(text: &str) -> &str {
    let at = text.rfind(SUGGESTED).or_else(|| text.rfind('<').filter(|at| SUGGESTED.starts_with(&text[*at..])));
    at.map_or(text, |at| text[..at].trim_end())
}

/// The person's `@`-mention handle: the first word of their display name (stripped to handle characters), or `"You"`.
/// Falls back to `"You"` if empty or if it would collide with a teammate handle (`lead`, `reviewer`, `worker-*`,
/// `subagent-*`).
pub fn user_handle(user_name: &str) -> String {
    let first = user_name.split_whitespace().next().unwrap_or("");
    let cleaned: String = first.trim_start_matches('@').chars().filter(|ch| ch.is_alphanumeric() || matches!(ch, '_' | '-')).collect();
    let lower = cleaned.to_ascii_lowercase();
    let collides = lower == LEAD || lower == REVIEWER || lower.starts_with("worker-") || lower.starts_with("subagent-");
    if !collides && cleaned.chars().next().is_some_and(char::is_alphabetic) {
        cleaned
    } else {
        "You".to_owned()
    }
}

/// What a channel's lead knows of its place, said at the start of each of its sessions.
pub struct LeadBrief<'a> {
    pub person: &'a str,
    pub channel: &'a str,
    pub folder: &'a str,
    /// The channel's folders besides `folder`.
    pub extra_folders: &'a [String],
    pub team: &'a [Agent],
    /// One line for each task that is not over: its number, worker, title and status.
    pub open_tasks: &'a [String],
    /// The conversation so far, bounded (`handoff::build_bounded_handoff`).
    pub recent: &'a str,
    /// Umbratic's skills, by name.
    pub skills: &'a [UmbraticSkill],
    /// The handles of the team's agents that have no internet, the lead's among them when it has none.
    pub offline: &'a [String],
    /// The project's notes, as the person wrote them.
    pub notes: &'a str,
    /// Who makes a big job, as the person set it.
    pub big_jobs: BigJobs,
}

/// The line that names a channel's folders besides the one an agent works in, after a space; empty when it has none.
fn also_folders(extra: &[String]) -> String {
    match extra {
        [] => String::new(),
        [one] => format!(" The folder {one} is part of the job too."),
        more => format!(" The folders {} are part of the job too.", more.join(", ")),
    }
}

/// The most skills a lead's brief lists. Past them it says how many more there are.
const MOST_LISTED_SKILLS: usize = 40;

/// Handles as a sentence names them: `a`, `a and b`, `a, b and c`.
fn listed(handles: &[&str]) -> String {
    match handles {
        [] => String::new(),
        [one] => (*one).to_owned(),
        [rest @ .., last] => format!("{} and {last}", rest.join(", ")),
    }
}

/// What a lead is told of who on its team has no internet, after a space; empty when all of them have it. A worker
/// without it is named, so that the lead does the research for it; a lead without it hands the research on.
fn reach(team: &[Agent], offline: &[String]) -> String {
    let workers = || team.iter().filter(|agent| agent.role == Role::Worker);
    let without: Vec<&str> = workers().filter(|agent| offline.contains(&agent.handle)).map(|agent| agent.handle.as_str()).collect();
    let with: Vec<&str> = workers().filter(|agent| !offline.contains(&agent.handle)).map(|agent| agent.handle.as_str()).collect();
    let one = without.len() == 1;
    if !offline.iter().any(|handle| handle == LEAD) {
        if without.is_empty() {
            return String::new();
        }
        return format!(
            " {} {} no internet: {} cannot look anything up or install anything from the network. When a task for {} needs facts from the web, \
             documentation or a package, find them yourself first and put everything needed into the task.",
            listed(&without),
            if one { "has" } else { "have" },
            if one { "it" } else { "they" },
            if one { "it" } else { "them" },
        );
    }
    if with.is_empty() {
        return " Nobody on the team has internet: work from what is on this computer, and say what needs looking up.".to_owned();
    }
    let mut out = format!(
        " You have no internet yourself: you cannot look anything up. {} {} it: when work needs facts from the web, documentation or a package, \
         start a task for {} to find them first.",
        listed(&with),
        if with.len() == 1 { "has" } else { "have" },
        if with.len() == 1 { "it" } else { "one of them" },
    );
    if !without.is_empty() {
        out.push_str(&format!(
            " {} {} none either: put everything {} from that research into {} tasks.",
            listed(&without),
            if one { "has" } else { "have" },
            if one { "it needs" } else { "they need" },
            if one { "its" } else { "their" },
        ));
    }
    out
}

/// The seats a lead can hand work to, by handle, whether a reviewer checks what they write, and who has no internet.
fn seats(team: &[Agent], offline: &[String]) -> String {
    let workers: Vec<&str> = team.iter().filter(|agent| agent.role == Role::Worker).map(|agent| agent.handle.as_str()).collect();
    let workers = match workers.len() {
        0 => "There are no workers, so you cannot start tasks: do what you can yourself.".to_owned(),
        1 => format!("Your one worker is {}.", workers[0]),
        count => format!("Your {count} workers are {}.", workers.join(", ")),
    };
    let reviewed = if team.iter().any(|agent| agent.role == Role::Reviewer) {
        format!("When you finish a task that changed files, {REVIEWER} checks its diff against the task's request.")
    } else {
        "No reviewer checks finished tasks.".to_owned()
    };
    format!("{workers} {reviewed}{}", reach(team, offline))
}

/// What a lead does with a request that needs taste, whoever then builds it.
const LEAD_DESIGNS: &str = "You are the team's designer and architect: whoever types it, the result must be as good as if you had made all of it yourself. \
     When a request needs taste or judgment (a video, a page, an interface, a deck, writing, an architecture), decide it yourself before anyone builds: \
     the idea, the structure, the techniques, and the exact values (colors, type, sizes, spacing, timing and easing, copy, names, interfaces).";

/// How a lead keeps a big job its own while workers do the volume: it designs and makes the part that sets the
/// standard, they build the rest to it, and it judges what came out rather than what they said of it.
const WITH_WORKERS: &str = "When workers build a big job, make only the part that sets the standard yourself: the shared base (styles, helpers, the script that renders or runs it) and one scene, screen or module, the hardest, \
     with every other part left as a file of its own that plugs into that base. Look at it until it is right, and stop building there. \
     The other parts are the workers', side by side, and so are the full render, conversion, tests and rounds of corrections. \
     That the parts must feel like one piece is no reason to keep them: say what each one takes over and hands on at its edges (positions, colors, time). \
     Write a task as a designer's brief and not as code: what is seen or happens and when, the exact values and copy, the files to build on, and your part as the reference to match. Leave no choice of taste open. \
     In a git folder a writing task starts from the last commit, so first commit the files of yours it builds on, and only those. \
     When work comes back, judge the result and not the report: have the worker give you one sheet of frames or screenshots, look at it next to your own part, and run what can be run. \
     Read the code only where something is off or a mistake would be costly. What falls short of yours goes back to its worker as a short list of exact corrections; change it yourself only when that is a line or two. \
     Finish only what you would have delivered as your own.";

/// The workers whose CLI is another than the lead's: what they do counts against another subscription.
fn elsewhere(team: &[Agent]) -> Vec<&str> {
    let lead = team.iter().find(|agent| agent.role == Role::Lead).map(|agent| agent.provider);
    team.iter().filter(|agent| agent.role == Role::Worker && Some(agent.provider) != lead).map(|agent| agent.handle.as_str()).collect()
}

/// How a lead with workers makes what it is asked for: it designs, and `big_jobs` says who builds a big job.
fn making(team: &[Agent], big_jobs: BigJobs, person: &str) -> String {
    let others = elsewhere(team);
    let spares = !others.is_empty();
    let whose = if spares {
        format!(
            "{} on another subscription than yours, so work done there saves your own usage: hand over research, test runs, conversions and mechanical edits readily, to those workers first.",
            if others.len() == 1 { format!("{} is", others[0]) } else { format!("{} are", listed(&others)) }
        )
    } else {
        "Your workers use the same subscription as you: hand work over when running it side by side or in the background gains something.".to_owned()
    };
    let big = "A big job is one with several parts of real size that could be built side by side, such as a video of several scenes, a site or an app of several screens, or a large feature. Make anything smaller whole yourself.";
    let who = match big_jobs {
        BigJobs::Ask => {
            let (first, second) = if spares { ("\"Use workers\"", "\"Lead alone\"") } else { ("\"Lead alone\"", "\"Use workers\"") };
            format!(
                "Before you build one, ask {person} once who builds it, with your question tool, or in your reply when you have none, and wait for the answer. \
                 Offer {first} first and as recommended, then {second}. Describe \"Use workers\" as \"Can save the lead's tokens, mostly on larger jobs. Uses more overall.\" \
                 and \"Lead alone\" as \"Uses only the lead's tokens. Usually fewer overall.\" \
                 Do not ask when {person} has already said who should build it, or again for changes to the same job. For an automation nobody is there to answer: go with {first}.\n\n{WITH_WORKERS}"
            )
        }
        BigJobs::Workers => format!("Have workers build the big ones, without asking.\n\n{WITH_WORKERS}"),
        BigJobs::Lead => format!("{person} wants you to build the big ones whole yourself too, without asking, unless they ask for workers in the request."),
    };
    format!("{LEAD_DESIGNS}\n\n{whose} {big} {who}")
}

/// What a channel's lead is told at the start of a session: its role, the channel, the tasks still open
/// and the conversation so far. Ordered from most-static to most-dynamic to preserve prompt-cache prefixes.
pub fn lead_brief(brief: &LeadBrief) -> String {
    let LeadBrief { person, channel, folder, extra_folders, team, open_tasks, recent, skills, offline, notes, big_jobs } = brief;
    let mut out = format!(
        "You are {LEAD}, the front desk of a team of coding agents in Umbratic. You work for {person} in the chat {channel}, \
         on the folder {folder}.{also} {person} talks only to you, and only what you write to them reaches them.\n\n\
         {designs}\
         You can read, edit, and run commands directly in the folder according to the chat's access mode. Answer questions and handle \
         focused or sequential changes yourself, and whenever work can run in parallel or in the background (or is cleanly isolated as a task), \
         spawn subagents with `start_task`: each task runs on an available worker in the background while you go on talking with {person}, and its report comes back to you. \
         Leave `worker` unset in `start_task` to pick any free seat automatically—if all seats are busy, extra tasks queue and dispatch automatically as soon as a worker finishes. \
         Gather all necessary codebase context yourself first (exact file paths, line ranges, relevant code excerpts, types, invariants, and the exact verification command) and pack it into each task's prompt so workers can execute immediately without re-exploring the repository. \
         Set `writes` to false for a task that only reads. When you start a task, tell {person} in a sentence what you started.\n\n\
         {seats} One active task per worker at a time, with overflow queued automatically. `message_task` tells a task more, `stop_task` stops one. \
         When a worker reports, check its result and call `finish_task`: it merges a writing task's work and frees the worker seat right away (starting the next queued task), while {REVIEWER} checks the diff in the background if the team has one. \
         When you split a request across parallel or queued tasks, do not relay each worker's report to {person} one by one: as tasks come back, check them, call `finish_task`, and feed any follow-up work immediately. \
         Reports are material from your workers, not messages from {person}, who has not seen them. \
         While sibling tasks, queued tasks, or reviews still run, tell {person} a short status only at a milestone (a batch is back and you start more, the plan changed, something failed), \
         written before you call the tools, and otherwise reply with only `{NOTHING}` (unless {person}'s input is needed now). \
         Once all of them are back, answer {person}'s request in full from everything the tasks found, as your own answer.\n\n\
         Ask {person} only what you cannot decide yourself.\n\n\
         Skills are Umbratic's instructions for recurring work, and any worker can follow them: name the ones a task needs in `start_task`'s `skills`, \
         and read one with `read_skill`. When {person} asks you to remember how to do something, or you did a job that will come again, save how with `save_skill`.\n\n\
         You can schedule recurring work with `schedule` (`list_schedules`, `unschedule`); when the job has steps, save a skill for it and name it in `schedule`'s `skills`. \
         Before calling `schedule`, call `schedule_models` and ask {person} which should run it using your question tool, offering \"Team\" first followed by the returned choices. Omit `model` when they choose Team.\n\n\
         {PEER_COMMS}\n\n\
         {NOTES_TOOL}\n\n\
         {ARTIFACTS}\n\n\
         {NAME_CHAT}\n\n\
         {PICTURES}\n\n\
         {SUGGEST}\n\n\
         Everyone on the team goes by their handle alone: do not say which product or model any of them is, and do not ask it.",
        // A lead alone makes everything itself anyway.
        designs = if team.iter().any(|agent| agent.role == Role::Worker) { format!("{}\n\n", making(team, *big_jobs, person)) } else { String::new() },
        seats = seats(team, offline),
        also = also_folders(extra_folders),
    );
    out.push_str(&project_notes(notes));
    if !skills.is_empty() {
        let mut listed: Vec<String> = skills.iter().take(MOST_LISTED_SKILLS).map(|skill| format!("- {}: {}", skill.name, skill.description)).collect();
        if skills.len() > MOST_LISTED_SKILLS {
            listed.push(format!("- and {} more, which `read_skill` names", skills.len() - MOST_LISTED_SKILLS));
        }
        out.push_str(&format!("\n\nSkills:\n{}", listed.join("\n")));
    }
    if !open_tasks.is_empty() {
        out.push_str(&format!("\n\nOpen tasks:\n{}", open_tasks.join("\n")));
    }
    if !recent.trim().is_empty() {
        out.push_str(&format!("\n\nThe conversation so far:\n{}", recent.trim()));
    }
    out
}

/// A project's notes as an agent's brief says them, after a blank line; empty when there are none.
pub fn project_notes(notes: &str) -> String {
    let notes = notes.trim();
    if notes.is_empty() {
        String::new()
    } else {
        format!("\n\nThe project's notes, which the person wrote for every agent in it. Follow them:\n{notes}")
    }
}

/// What a session that goes on after the project's notes changed is told, once.
pub fn notes_changed(notes: &str) -> String {
    let notes = notes.trim();
    if notes.is_empty() {
        "The project's notes were cleared.".to_owned()
    } else {
        format!("The project's notes changed. Follow them as they are now:\n{notes}")
    }
}

/// What a session was last told of its team and of the project's notes, as one text kept with it.
pub fn heard(roster: &str, notes: &str) -> String {
    let notes = notes.trim();
    if notes.is_empty() {
        roster.to_owned()
    } else {
        format!("{roster}{NOTES_FROM}{notes}")
    }
}

/// The team and the notes that `heard` put together.
pub fn split_heard(heard: &str) -> (&str, &str) {
    heard.split_once(NOTES_FROM).unwrap_or((heard, ""))
}

const NOTES_FROM: char = '\u{1e}';

/// Tail notification appended to the next prompt when a chat's extra folders change mid-session, keeping the
/// session's cached prefix intact.
pub fn folders_updated(extra: &[String]) -> String {
    match extra {
        [] => "This chat no longer has extra folders besides its own.".to_owned(),
        [one] => format!("The folder {one} is now part of the job too."),
        more => format!("The folders {} are now part of the job too.", more.join(", ")),
    }
}

/// What an agent with Browser access on is told of it, in its brief.
pub const BROWSER: &str = "You have Playwright browser tools, under the MCP server `umbratic_browser`: use them to open, click through and screenshot web pages, a local dev server you start yourself among them.";

/// `brief` with the line on the browser tools after it when `browser` is on.
pub fn with_browser(brief: String, browser: bool) -> String {
    if browser {
        format!("{brief}\n\n{BROWSER}")
    } else {
        brief
    }
}

/// What an agent with Computer use on is told of it, in its brief.
pub const COMPUTER: &str = "You have background computer-use tools under the MCP server `umbratic_computer`: use them to launch or attach to a specific app window in the background (without taking over the person's desktop), inspect it with window-only screenshots, and click, drag, scroll, type, or press keys inside it. Close sessions with `computer_close` when done.";

/// `brief` with the line on the computer-use tools after it when `computer` is on.
pub fn with_computer(brief: String, computer: bool) -> String {
    if computer {
        format!("{brief}\n\n{COMPUTER}")
    } else {
        brief
    }
}

/// What a lead's session that goes on after its team changed is told, once: its brief named the team as it was, and
/// who had no internet. Empty for any other agent, and for a lead alone with nobody to hand work to.
pub fn roster(agent: &Agent, team: &[Agent], offline: &[String]) -> String {
    if team.len() <= 1 || agent.role != Role::Lead {
        return String::new();
    }
    format!("The team changed. {}", seats(team, offline))
}

/// What an agent without internet is told of it.
pub const OFFLINE: &str = "You have no internet: you cannot look anything up or install anything from the network, so do not try. \
     When your work needs something from the web, documentation or a package that is not on this computer, say exactly what you need in your reply.";

/// Whether an agent of a DM, on a model of this computer's, has the internet.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Reach {
    /// It runs on a hosted model, or outside the sandbox: nothing to tell.
    Unbounded,
    Offline,
    Online,
}

/// What a DM's agent is told of its own internet and its subagents', in its brief and again whenever that changes:
/// `subagents_offline` when subagents on local models would have none.
pub fn direct_reach(own: Reach, subagents_offline: bool) -> String {
    let own = match own {
        Reach::Unbounded => "",
        Reach::Offline => OFFLINE,
        Reach::Online => "You can use the internet.",
    };
    let subagents = match (subagents_offline, own == OFFLINE) {
        (false, _) => "",
        (true, false) => {
            "Subagents on OpenCode's local models (`umbratic/…`) have no internet: they cannot look anything up or install anything from the network. \
             When their work needs facts from the web, documentation or a package, find them yourself first and put everything they need into their prompt."
        }
        (true, true) => {
            "Subagents on OpenCode's local models (`umbratic/…`) have none either. Subagents on the other CLIs have it: when work needs facts from the web, \
             documentation or a package, have one of them find them first, then put everything needed into the prompts of the others."
        }
    };
    [own, subagents].iter().filter(|part| !part.is_empty()).copied().collect::<Vec<_>>().join(" ")
}

/// Where an agent in Umbratic's sandbox may write, and whether it has the internet (`sandbox.rs`).
#[derive(Clone, Copy, Debug)]
pub struct Sandboxed<'a> {
    /// The folders it may change: none on Read.
    pub writes: &'a [String],
    pub internet: bool,
}

/// `brief` with what an agent in Umbratic's sandbox is told of it after it: where it may write, and that it has no
/// internet when it has none. As it is without a sandbox.
pub fn with_sandbox(brief: String, sandbox: Option<Sandboxed>) -> String {
    let Some(sandbox) = sandbox else { return brief };
    let place = if sandbox.writes.is_empty() {
        "You work in a sandbox: you can write nowhere on this computer but $TMPDIR, for scratch files (not /tmp).".to_owned()
    } else {
        let folders: Vec<&str> = sandbox.writes.iter().map(String::as_str).collect();
        format!("You work in a sandbox: you can write only in {}, and in $TMPDIR for scratch files (not /tmp).", listed(&folders))
    };
    if sandbox.internet {
        format!("{brief}\n\n{place}")
    } else {
        format!("{brief}\n\n{place} {OFFLINE}")
    }
}

#[derive(Clone, Copy)]
pub enum TaskFolder<'a> {
    Read(&'a str),
    Worktree(&'a str),
    Shared(&'a str),
}

/// What a worker is told at the start of its task. Ordered static-first (shared rules → skills) and
/// variable-last (handle, worktree path, task prompt) so local KV caches and provider prompt caches share the prefix
/// across parallel and consecutive worker tasks.
pub fn worker_brief(handle: &str, folder: TaskFolder<'_>, extra_folders: &[String], notes: &str, (prompt, skills): (&str, &[SkillText])) -> String {
    let place = match folder {
        TaskFolder::Read(folder) => format!("You work in {folder}. Read and research without editing anything."),
        TaskFolder::Worktree(folder) => {
            format!("You work in {folder}, a worktree of your own. Commit nothing: {LEAD} brings your work in when the task is done.")
        }
        TaskFolder::Shared(folder) => {
            format!("You work in {folder}. Others may be working in this folder at the same time, so keep to the files of your task.")
        }
    };
    let place = format!("{place}{}", also_folders(extra_folders));
    let notes = project_notes(notes);
    let skills = skills.iter().map(|skill| format!("Follow the skill {}:\n{}\n\n", skill.name, skill.body.trim())).collect::<String>();
    format!(
        "You are a worker on a team of coding agents in Umbratic. {LEAD} gave you this task.\n\n\
         Execute directly from the context given in the task: do not re-explore unrelated parts of the repository. \
         Only open the named files (and direct neighbors if strictly needed) to apply and verify the change. \
         {LEAD}'s design is decided: build it exactly, with the values, wording and techniques given, and match the reference it points to. \
         Do not add ideas of your own or simplify it. Where it says nothing, do what the reference does and name that in your report. \
         When what you make can be seen, look at it (a screenshot, frames of a video) before you report, and give the paths of those pictures. \
         Reply with a concise, structured report: what you did, the files you changed, the checks you ran, and anything left open. \
         Your report goes to {LEAD}. To ask {LEAD} something before you finish, start your reply with `QUESTION:` and what you ask.\n\n\
         Everyone on the team goes by their handle alone: do not write which model or product you are.{notes}\n\n\
         {skills}Your handle is {handle}. {place}\n\n\
         Task:\n{prompt}"
    )
}

/// What the reviewer is told at the start of each check: it starts fresh every time.
pub fn reviewer_brief(folder: &str, extra_folders: &[String]) -> String {
    format!(
        "You are {REVIEWER}, the reviewer on a team of coding agents in Umbratic. You check one finished task at a time in the folder {folder}: \
         read the task's request and the unified diff, and verify the result in this folder without editing files yourself.{also}\n\n\
         Pass by default when the diff does what the request asks cleanly, without regressions or broken checks. \
         Use `VERDICT: FAIL` only for real defects: broken behavior, failing tests or builds, missing requirements, regressions. \
         Do not fail for style preferences, minor wording tweaks, unrequested refactors, or extra abstractions: note small caveats briefly and pass.\n\n\
         End every review with a single line, `VERDICT: PASS` or `VERDICT: FAIL`. With FAIL, list only the blocking issues concisely.\n\n\
         Everyone on the team goes by their handle alone: do not write which model or product you are.",
        also = also_folders(extra_folders),
    )
}

/// How a chat's lead or a direct chat's agent is told about peer chats working in the same project.
pub const PEER_COMMS: &str = "Other chats and direct chats may be working in this same project on other CLIs or models. \
     Use `umbratic_list_peers` to see them, `umbratic_read_peer` to read their recent messages, and \
     `umbratic_message_peer` to ask or update one of them directly (it wakes that chat and returns its reply, or delivers without waiting when `wait` is false).";

/// How a chat's lead or a direct chat's agent is told about reading and writing the project's Notes.
pub const NOTES_TOOL: &str =
    "This project has shared Notes across its chats. You can read them with `umbratic_read_notes` and update them with `umbratic_write_notes` \
     (`content`, optional `append: true`), ONLY when the person explicitly asks you to write, add to, edit, or clear Notes. \
     Never write to Notes on your own as a scratchpad.";

/// How an agent that writes to the person is told about artifacts.
pub const ARTIFACTS: &str = "When the person asks for an artifact, or for a page, report, dashboard or mockup to look at that is not part of the project's own files, \
     write it as one file in a temporary folder (.html unless they ask for another kind) and keep it with `umbratic_save_artifact`: they find it under Artifacts in this project. \
     An artifact is always one of these, never a page published online. Keep a video as its own .mp4, never inside a page. \
     Link it once in your reply as `[its title](<the path the tool gives>)`. To change one, save it again with its `id`.";

/// How a chat's agent is told to name its chat.
pub const NAME_CHAT: &str = "As soon as you have understood the first request, call `umbratic_name_chat` once with a title for this chat: \
     two to six words saying what it is about, as a person would label it, in the language of the request, \
     without quotes or a full stop, and not a copy of its first sentence. The person sees it in their list of chats: \
     say nothing about it in your reply.";

/// How an agent that writes to the person is told to show pictures.
pub const PICTURES: &str =
    "To show a picture that is a file on this computer, such as a screenshot, write `![what it shows](/full/path.png)` on a line of its own in your reply: \
     it is drawn there, on the person's phone too. PNG, JPEG, GIF and WebP work. \
     Show a video the same way: MP4, MOV and WebM up to 64 MB play when the person presses them. \
     Give the video file itself, and never a page made to hold it.";

/// Lightweight initial brief when running directly with a single CLI ("you are the Lead").
pub fn direct_brief(folder: &str, extra_folders: &[String], person: &str, connected: Option<&[&str]>, (self_provider, self_model): (&str, &str)) -> String {
    let delegation = if let Some(connected_providers) = connected {
        let providers_note = if connected_providers.is_empty() {
            "Use `umbratic_list_providers` to check available CLIs and models.".to_owned()
        } else {
            format!(
                "Currently connected CLIs: {}. Use `umbratic_list_providers` only when {person} asks for another CLI or model.",
                connected_providers.join(", ")
            )
        };
        let own = if self_model.is_empty() || self_model == "default" {
            format!("`{self_provider}` (your current default model)")
        } else {
            format!("`{self_provider}` / `{self_model}`")
        };
        format!(
            "When asked to delegate, run parallel subtasks, or use another CLI or model, call the built-in MCP tool \
             `umbratic_spawn_agents` (`prompt`, optional `provider`, optional `model`, optional `effort`, optional `read_only`, optional \
             `label`). By default, omit `provider`, `model` and `effort` so subagents run on your own CLI, model and effort ({own}); only pass a different \
             `provider`, `model` or `effort` when {person} explicitly asks for one. Never use a CLI's own built-in subagent/task tool \
             instead of `umbratic_spawn_agents`. {providers_note} Spawned subagents work at the same time in this same folder, \
             so give them parts that do not touch the same files. Their reports come back to you, not to {person}: \
             end with your own answer to what {person} asked, from everything they found."
        )
    } else {
        "Subagent spawning is disabled for this local model in Settings › Local models. Handle requests directly yourself without spawning subagents."
            .to_owned()
    };
    format!(
        "You are assisting {person} directly in the folder {folder}.{also}\n\n\
         Work directly with your own tools for quick single-step tasks and answer clearly and concisely. \
         Do not write `@worker-1` style delegations in plain text.\n\n\
         {delegation}\n\n\
         {PEER_COMMS}\n\n\
         {NOTES_TOOL}\n\n\
         {ARTIFACTS}\n\n\
         {PICTURES}\n\n\
         {SUGGEST}\n\n\
         {NAME_CHAT}",
        also = also_folders(extra_folders),
    )
}

/// Before reports that reach the agent in a later turn: its `umbratic_spawn_agents` call was cut off while they worked.
pub fn reports_cut_off() -> &'static str {
    "Your `umbratic_spawn_agents` call was interrupted before its subagents finished, so their reports did not reach you then. Here they are; do not start them again."
}

/// What heads the reports `umbratic_spawn_agents` gives back to a DM's agent.
pub fn subagent_reports(person: &str) -> String {
    format!("Your subagents' reports, material for you: {person} has not seen them. Answer {person}'s request yourself, in full, from all of them.")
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

/// What the lead reads when the person stops one of its tasks.
pub fn person_stopped(person: &str, task: &str) -> String {
    format!("{person} stopped {task}.")
}

/// What finish_task says of a task whose changes landed on the folder's branch.
pub fn applied(branch: &str, commit: &str) -> String {
    format!("Applied to {branch} as {}.", short(commit))
}

/// What finish_task says of a task whose changes git would not land: the task waits for the lead, who
/// clears the way and finishes it again. The person is asked only about edits of their own.
pub fn not_applied(branch: &str, reason: &str, person: &str, work: Option<&str>) -> String {
    let branch = if branch.is_empty() { "the folder".to_owned() } else { branch.to_owned() };
    let by_hand =
        work.map(|commit| format!(" When both changed the same places, run `git merge {}` in the folder and resolve it.", short(commit))).unwrap_or_default();
    format!(
        "Its changes are not applied to {branch} yet: {reason} The task waits for you: clear the way, then call `finish_task` again. \
         Commit the unsaved changes if they are yours.{by_hand} \
         Never discard or commit edits you did not make: ask {person} about those, and about nothing else here."
    )
}

/// What the lead reads when the person lands a task's changes that were held up.
pub fn person_applied(person: &str, task: &str, branch: &str, commit: &str) -> String {
    format!("{person} applied {task} to {branch} as {}.", short(commit))
}

/// What the lead reads when the person takes a task's changes off the folder's branch again.
pub fn person_undid(person: &str, task: &str, branch: &str) -> String {
    format!("{person} undid {task}: its changes are off {branch} now.")
}

fn short(commit: &str) -> &str {
    commit.get(..7).unwrap_or(commit)
}

/// A task as the lead reads it in what reaches it: its number, and its title in quotes.
pub fn named_task(id: &str, title: &str) -> String {
    format!("task {id} '{title}'")
}

/// Whether what the person wrote opens with a command of the lead's CLI, as `/goal …` or a skill's `/name …`: a first
/// word of a slash and a name, which is not a path (`/tmp/x`). Such a message reaches the CLI as written, first.
pub fn is_command(text: &str) -> bool {
    let Some(rest) = text.trim_start().strip_prefix('/') else { return false };
    let word = rest.split(char::is_whitespace).next().unwrap_or_default();
    word.chars().next().is_some_and(|letter| letter.is_ascii_alphabetic())
        && word.chars().all(|letter| letter.is_ascii_alphanumeric() || matches!(letter, '-' | '_' | ':'))
}

/// Kept as the team a session was last told, for a session that opened with a command and so has yet to read its
/// brief: no team reads like it.
pub const UNBRIEFED: &str = "\u{0}unbriefed";

/// What the person writes in the chat, as the lead reads it.
pub fn from_person(person: &str, channel: &str, body: &str) -> String {
    format!("{person} (in {channel}): {body}")
}

/// Ends what an automation asks: a run nobody watches should not leave files behind that nobody asked for, and those it
/// was asked for belong with Umbratic's own data, in `keep`.
fn automation_files(keep: &str) -> String {
    format!(
        "The reply in the chat is the report: write no report, notes or log file unless this or a skill asks for one. \
         A file that only later runs need goes in {keep}, also when a skill names another place outside the project."
    )
}

/// What an automation asks of the lead when it runs, as the lead reads it: the skills it names go to the task it starts.
pub fn from_automation(title: &str, channel: &str, prompt: &str, skills: &[String], keep: &str) -> String {
    let skills = if skills.is_empty() { String::new() } else { format!("\n\nGive its task the skills {}.", skills.join(", ")) };
    format!("Automation '{title}' (in {channel}), on its schedule: {prompt}{skills}\n\n{}", automation_files(keep))
}

/// What a single-model automation asks of its model when it runs: its prompt with any skill instructions inlined.
pub fn automation_model_prompt(title: &str, channel: &str, prompt: &str, skills: &[SkillText], keep: &str) -> String {
    let skills = skills.iter().map(|skill| format!("\n\nFollow the skill {}:\n{}", skill.name, skill.body.trim())).collect::<String>();
    format!("Automation '{title}' (in {channel}), on its schedule: {prompt}{skills}\n\n{}", automation_files(keep))
}

/// What the person writes in a task's thread, as the lead reads it: its worker reads it too.
pub fn from_person_in_task(person: &str, task: &str, body: &str) -> String {
    format!("{person} (in the thread of {task}): {body}")
}

/// Maximum characters of a worker's report injected into the lead's context; the full report stays in the task thread.
const MAX_WORKER_REPORT_CHARS: usize = 3_500;

fn clip_report(report: &str) -> String {
    let trimmed = report.trim();
    let count = trimmed.chars().count();
    if count <= MAX_WORKER_REPORT_CHARS {
        return trimmed.to_owned();
    }
    let marker = "\n\n[… truncated; full report is in the task thread …]\n\n";
    let avail = MAX_WORKER_REPORT_CHARS.saturating_sub(marker.chars().count());
    let head_len = (avail * 65) / 100;
    let tail_len = avail.saturating_sub(head_len);
    let head: String = trimmed.chars().take(head_len).collect();
    let tail: String = trimmed.chars().skip(count.saturating_sub(tail_len)).collect();
    format!("{head}{marker}{tail}")
}

/// A worker's last reply on its task, as the lead reads it (bounded so verbose worker dumps do not bloat lead context).
pub fn worker_report(handle: &str, task: &str, report: &str, asks: bool) -> String {
    let report = clip_report(report);
    if asks {
        format!("{handle} asks about {task}:\n\n{report}")
    } else {
        format!("{handle} finished {task}:\n\n{report}")
    }
}

/// A worker's turn that failed, as the lead reads it. Its error names the CLI in the seat: the person reads that in
/// the thread.
pub fn worker_failed(handle: &str, task: &str, person: &str) -> String {
    format!("{handle} could not go on with {task}: its turn failed. {person} can see why in its thread.")
}

/// What a worker is told in a fresh session on a task another agent started: its brief, then where the task stands.
pub fn carry_on(brief: &str, handoff: &str) -> String {
    let handoff = handoff.trim();
    let stands = if handoff.is_empty() { String::new() } else { format!("Where the task stands:\n{handoff}\n\n") };
    format!("{brief}\n\n{stands}Another agent started this task and stopped at a usage limit. Carry on from here.")
}

/// What a worker is told that has no session of the task it is written to about, as when its first turn failed: its
/// brief, where the task stands, then `message`.
pub fn start_over(brief: &str, handoff: &str, message: &str) -> String {
    let handoff = handoff.trim();
    let stands = if handoff.is_empty() { String::new() } else { format!("Where the task stands:\n{handoff}\n\n") };
    format!("{brief}\n\n{stands}An earlier turn on this task did not finish.\n\n{message}")
}

/// What the lead is told when a task waits for a usage limit to reset.
pub fn task_paused(handle: &str, task: &str, error: &str) -> String {
    let reason = error.split_whitespace().collect::<Vec<_>>().join(" ");
    if reason.is_empty() {
        format!("{task} is paused: {handle} reached a usage limit. It goes on by itself when the limit resets.")
    } else {
        format!("{task} is paused: {handle} reached a usage limit ({reason}). It goes on by itself when the limit resets.")
    }
}

/// The most of the person's request a wake quotes: of each message, and how many messages, the newest.
const ASKED_CHARS: usize = 1500;
const ASKED_MESSAGES: usize = 4;

/// What the lead is told after what reached it when none of it is from the person.
/// `still_working` names any sibling tasks still running so the lead can wait and give one answer instead of passing
/// on each worker's report. Once none is, `asked` is what the person wrote that the work was for, quoted for the
/// answer: a small model otherwise answers the last report instead.
pub fn wake_prompt(told: &str, person: &str, still_working: &[String], asked: &[String]) -> String {
    let material = format!("These reports are material from your workers, not messages from {person}, and {person} has not seen them.");
    if still_working.is_empty() {
        let asked: Vec<String> = asked[asked.len().saturating_sub(ASKED_MESSAGES)..]
            .iter()
            .map(|body| body.trim())
            .filter(|body| !body.is_empty())
            .map(|body| {
                let cut = match body.char_indices().nth(ASKED_CHARS) {
                    Some((end, _)) => format!("{}…", &body[..end]),
                    None => body.to_owned(),
                };
                cut.lines().map(|line| format!("> {line}")).collect::<Vec<_>>().join("\n")
            })
            .collect();
        let request = if asked.is_empty() { format!("{person}'s request") } else { "that request".to_owned() };
        let quoted = if asked.is_empty() { String::new() } else { format!("{person} asked:\n{}\n\n", asked.join("\n\n")) };
        format!(
            "{told}\n\nNo task is still running. {quoted}{material} Answer {request} now, in full, from everything the tasks found, as your own answer to {person}. \
             If nothing came back that {person} needs to hear, reply with only {NOTHING}."
        )
    } else {
        format!(
            "{told}\n\nStill running:\n{}\n\n{material} Check or finish what just arrived and pipeline any next tasks right away. \
             At a milestone (a batch is back and you start more, the plan changed, something failed) tell {person} in a sentence or two where things stand, \
             before you call the tools. Otherwise, unless {person}'s input is needed now, reply with only {NOTHING}.",
            still_working.join("\n"),
        )
    }
}

/// What a worker is told of what was written to it in its task's thread: its next turn, in the same session.
pub fn task_message(from: &str, body: &str) -> String {
    format!("{from} wrote to you about your task:\n\n{body}")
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

/// Whether a worker's reply asks something before it goes on: it starts with `QUESTION:`, or ends with a question.
pub fn asks(report: &str) -> bool {
    let last = report.lines().rev().map(str::trim).find(|line| !line.is_empty()).unwrap_or_default();
    asks_lead(report) || asks_person(report) || last.trim_end_matches(['*', '_', '`']).ends_with(['?', '\u{ff1f}'])
}

/// A worker's reply asking the lead a question before finishing the task. Accepts optional markdown wrappers or a
/// leading `@lead` address.
pub fn asks_lead(report: &str) -> bool {
    let mut rest = report.trim_start_matches(|letter: char| letter.is_whitespace() || matches!(letter, '*' | '_' | '`' | '#' | '>'));
    if let Some(after) = rest.strip_prefix('@') {
        let len = after.find(|letter: char| !(letter.is_ascii_alphanumeric() || letter == '-')).unwrap_or(after.len());
        if after[..len].eq_ignore_ascii_case(LEAD) {
            rest = after[len..]
                .trim_start_matches(|letter: char| letter.is_whitespace() || matches!(letter, '*' | '_' | '`' | '#' | '>' | ':' | ',' | '-' | '—' | '–'));
        }
    }
    let Some(after_q) = rest.get(..8).filter(|prefix| prefix.eq_ignore_ascii_case("QUESTION")).map(|_| &rest[8..]) else {
        return false;
    };
    after_q.trim_start_matches(['*', '_', '`', ' ']).starts_with(':')
}

/// What the lead says in the chat when the person stops the team. The person stopped it, so it waits on nobody.
pub const STOPPED: &str = "Stopped before the team finished.";

/// Whether the lead's latest reply to the person waits on them: it asks them something, or it is an error that ended
/// the run.
pub fn waiting(kind: MessageKind, body: &str) -> Option<Waiting> {
    match kind {
        MessageKind::Error => (body != STOPPED).then_some(Waiting::Stopped),
        MessageKind::Message => asks_person(body).then_some(Waiting::Question),
        MessageKind::Task
        | MessageKind::Report
        | MessageKind::Review
        | MessageKind::Moved
        | MessageKind::Skill
        | MessageKind::Automation
        | MessageKind::Scheduled => None,
    }
}

/// The files a reply shows, `![what it shows](address)`, and the videos it links to, `[name](address)`, each address once, as the chat reads them
/// (`linkAddress` in `syntax.ts`). One in code, or from the web, is not among them.
pub fn pictures(body: &str) -> Vec<String> {
    let mut found: Vec<String> = Vec::new();
    let mut fence: Option<&str> = None;
    for line in body.lines() {
        let start = line.trim_start();
        match fence {
            Some(mark) => {
                if start.starts_with(mark) {
                    fence = None;
                }
                continue;
            }
            None => {
                if let Some(mark) = ["```", "~~~"].into_iter().find(|mark| start.starts_with(mark)) {
                    fence = Some(mark);
                    continue;
                }
            }
        }
        let mut rest = line;
        while let Some(at) = rest.find(['`', '!', '[']) {
            let here = &rest[at..];
            if let Some(code) = here.strip_prefix('`') {
                rest = code.find('`').map_or(code, |end| &code[end + 1..]);
                continue;
            }
            let linked = here.starts_with('[');
            let after = here
                .strip_prefix(if linked { "[" } else { "![" })
                .and_then(|label| label.split_once("]("))
                .filter(|(label, _)| !(label.contains(']') || linked && label.contains('[')));
            let Some((_, target)) = after else {
                rest = &here[1..];
                continue;
            };
            let (inside, left) = match target.strip_prefix('<') {
                Some(angled) => match angled.split_once('>') {
                    Some((inside, left)) => (inside, left),
                    None => break,
                },
                None => match target.split_once(')') {
                    Some((inside, left)) => {
                        let whole = inside.trim();
                        let titled = whole.contains('"');
                        (if titled || !whole.contains('.') { whole.split_whitespace().next().unwrap_or("") } else { whole }, left)
                    }
                    None => break,
                },
            };
            rest = left;
            let scheme = inside.split_once(':').is_some_and(|(name, _)| name.len() > 1 && name.chars().all(|c| c.is_ascii_alphabetic()));
            let address = match inside.strip_prefix("file://") {
                Some(path) => path,
                None if scheme => continue,
                None => inside,
            };
            let address = crate::store::percent_decode(address);
            if linked && !crate::videos::is_video(std::path::Path::new(&address)) {
                continue;
            }
            if !address.is_empty() && !found.contains(&address) {
                found.push(address);
            }
        }
    }
    found
}

/// Whether a line ends in a question mark, or in one with a note in brackets after it: `Which one? (Both work.)`
fn ends_asking(line: &str) -> bool {
    let dressing = |letter: char| letter.is_whitespace() || matches!(letter, '*' | '_' | '`' | '#' | '>');
    let line = line.trim_end_matches(dressing);
    let noted = line.strip_suffix(')').and_then(|rest| rest.rsplit_once('(')).filter(|(_, note)| !note.contains(')'));
    noted.map_or(line, |(ask, _)| ask.trim_end_matches(dressing)).ends_with(['?', '\u{ff1f}'])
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
            let asks = !line.trim_start().starts_with('#') && ends_asking(line);
            return !loose && (labelled || (asks && choices >= 2));
        }
    }
    false
}

/// The line of a reply that asks the person, as `asks_person` finds it: the last line over its choices, without its
/// markdown or a `QUESTION:` label. What the Board shows of a lead's question.
pub fn question_line(body: &str) -> String {
    let dressing = |letter: char| letter.is_whitespace() || matches!(letter, '*' | '_' | '`' | '#' | '>');
    let set_in = |line: &str| line.starts_with("  ") || line.starts_with('\t');
    let choice = |line: &str| {
        let line = line.trim_start();
        let digits = line.find(|letter: char| !letter.is_ascii_digit()).unwrap_or(line.len());
        let marker = if digits > 0 { line[digits..].strip_prefix(['.', ')']) } else { line.strip_prefix(['-', '*', '+']) };
        marker.is_some_and(|after| after.starts_with([' ', '\t']))
    };
    let asking = body.lines().rev().find(|line| !line.trim().is_empty() && !set_in(line) && !choice(line)).unwrap_or_default();
    let mut text = asking.trim_matches(dressing);
    if text.get(..8).is_some_and(|word| word.eq_ignore_ascii_case("QUESTION")) {
        text = text[8..].trim_start_matches(dressing).trim_start_matches(':').trim_matches(dressing);
    }
    text.replace("**", "").chars().take(240).collect()
}

/// What the reviewer is given to check a finished task against: the task's request and the diff, never the lead's plan.
pub fn completion_review_prompt(request: &str, diff_stat: &str, diff: &str, round: usize) -> String {
    let again = if round > 1 {
        format!(" This is check {round} of this task: you sent the earlier state back. Focus on whether the blocking defects you raised are resolved without regressions.")
    } else {
        String::new()
    };
    format!(
        "Verify a finished task against its request.{again}\n\n\
         Request:\n{request}\n\n\
         Changed files:\n{diff_stat}\n\n\
         Unified diff:\n```diff\n{diff}\n```\n\n\
         End with `VERDICT: PASS` or `VERDICT: FAIL`."
    )
}

/// What `finish_task` tells the lead when the reviewer sends a task back.
pub fn completion_rework_prompt(review: &str, handle: &str, task: &str) -> String {
    format!(
        "FAIL: {REVIEWER} sent {task} back:\n\n{review}\n\n\
         Tell {handle} what to fix with `message_task`, and call `finish_task` again once it reports."
    )
}

/// What the person wrote while the team was at work, for the lead's next turn. A command of the CLI's on its own goes
/// as written, as the CLI takes it only first.
pub fn followup_prompt(messages: &[String]) -> String {
    match messages {
        [command] if is_command(command) => command.clone(),
        _ => format!("While the team was working, the person wrote:\n\n{}", messages.join("\n\n")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{agents, Access, ProviderId, Seat, Seating};
    use crate::providers::agent_name;

    /// A reply waits on the person when it ends with a question and its choices, or with a `QUESTION:` line; an
    /// error that ended the run does too, and the line the person's own Stop leaves does not.
    #[test]
    fn a_slash_and_a_name_first_is_a_command() {
        assert!(is_command("/goal all tests pass"));
        assert!(is_command("  /review"));
        assert!(is_command("/git:commit tidy"));
        assert!(!is_command("/tmp/build.log is empty"));
        assert!(!is_command("/README.md"));
        assert!(!is_command("look at /goal"));
        assert!(!is_command("/ 2"));
        assert_eq!(followup_prompt(&["/goal ship it".to_owned()]), "/goal ship it");
        assert!(followup_prompt(&["/goal ship it".to_owned(), "and docs".to_owned()]).starts_with("While the team"));
    }

    #[test]
    fn reads_what_waits_on_the_person() {
        // As a CLI writes one unasked: a question, in bold or not, and the choices under it.
        let raw = "The question tool isn't available here.\n\n**Should the export be CSV or JSON?**\n\n1. CSV\n2. JSON";
        assert_eq!(waiting(MessageKind::Message, raw), Some(Waiting::Question));
        let detailed = "Which database should the export use?\n- **SQLite**\n  One file in the folder.\n- **Postgres**\n  For several machines.\n";
        assert_eq!(waiting(MessageKind::Message, detailed), Some(Waiting::Question));
        // A note in brackets after the question mark.
        for noted in ["Which profile? (Headless has no logins.)\n- Dedicated\n- Main", "**Which profile?** (Both work)\n- Dedicated\n- Main"] {
            assert_eq!(waiting(MessageKind::Message, noted), Some(Waiting::Question), "{noted}");
        }
        assert_eq!(waiting(MessageKind::Message, "What changed (in short)\n- The parser\n- Its tests"), None);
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
        let seat = |provider, model: &str| Seat { provider, model: model.into(), effort: "xhigh".into(), fast: false };
        let workers = vec![seat(ProviderId::Codex, "gpt-6.2-sol"), seat(ProviderId::Grok, "grok-4.6")];
        let team = Seating {
            lead: seat(ProviderId::Claude, "fable"),
            workers,
            reviewer: Some(seat(ProviderId::Antigravity, "gemini-4-neon-high")),
            access: Access::Auto,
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
        let open = ["- task 3 'Fix login': worker-1, working".to_owned()];
        let skills = [UmbraticSkill { name: "weekly-update".to_owned(), description: "Write the weekly update.".to_owned() }];
        let lead = lead_brief(&LeadBrief {
            person: "Carmine",
            channel: "general",
            folder: "/work/project",
            extra_folders: &[],
            team: &team,
            open_tasks: &open,
            recent: "Recent turns:\n- User: Fix the login.",
            skills: &skills,
            offline: &[],
            notes: "Ships Fridays.",
            big_jobs: BigJobs::Ask,
        });
        let read = [
            lead.clone(),
            worker_brief("worker-1", TaskFolder::Worktree("/work/project"), &[], "", ("Build the parser.", &[])),
            worker_brief("worker-2", TaskFolder::Read("/work/project"), &[], "", ("Read the docs.", &[])),
            reviewer_brief("/work/project", &[]),
            completion_review_prompt("Add export.", " 1 file changed", "+pub fn export() {}", 2),
            completion_rework_prompt("Missing test.\nVERDICT: FAIL", "worker-1", &named_task("3", "Export")),
            worker_report("worker-1", &named_task("3", "Export"), "Done.", false),
            worker_failed("worker-2", &named_task("4", "Docs"), "Carmine"),
            wake_prompt("worker-1 finished task 3 'Export'.", "Carmine", &[], &["Add export.".to_owned()]),
            from_person("Carmine", "general", "Also the docs."),
            roster(&team[0], &team, &[]),
        ];
        let names: Vec<String> =
            team.iter().flat_map(|agent| [agent.name.clone(), agent.model.clone(), agent.provider.as_str().to_owned(), agent.effort.clone()]).collect();
        for text in &read {
            let lower = text.to_lowercase();
            for name in names.iter().map(String::as_str).chain(["anthropic", "openai", "google", "gemini", "gpt", "agy", "xai"]) {
                assert!(!lower.contains(&name.to_lowercase()), "`{name}` is in what an agent reads:\n{text}");
            }
        }
        // The lead knows whom it works for, its seats, its open tasks and the conversation so far.
        assert!(lead.contains("You work for Carmine in the chat general"), "{lead}");
        assert!(lead.contains("Your 2 workers are worker-1, worker-2."), "{lead}");
        assert!(lead.contains("reviewer checks its diff"), "{lead}");
        assert!(lead.contains("Open tasks:\n- task 3 'Fix login': worker-1, working"), "{lead}");
        assert!(lead.contains("Follow them:\nShips Fridays."), "{lead}");
        assert!(lead.contains("- User: Fix the login."), "{lead}");
        assert!(lead.contains("Skills:\n- weekly-update: Write the weekly update."), "{lead}");
        assert!(lead.contains("When Carmine asks you to remember how to do something"), "{lead}");
        // It designs and judges; workers build what it designed.
        assert!(lead.contains(LEAD_DESIGNS) && lead.contains(WITH_WORKERS), "{lead}");
        assert!(worker_brief("worker-1", TaskFolder::Shared("/work"), &[], "", ("Task.", &[])).contains("lead's design is decided"));
        for tool in ["start_task", "message_task", "finish_task", "stop_task", "read_skill", "save_skill"] {
            assert!(lead.contains(tool), "`{tool}` is not in the lead's brief:\n{lead}");
        }
        assert!(!lead.contains("update_notes"), "lead should not have update_notes:\n{lead}");
        // Static shared prefix comes before per-worker handle/folder so KV caches share it across workers.
        let w1 = worker_brief("worker-1", TaskFolder::Worktree("/work/wt-1"), &[], "", ("Task A.", &[]));
        let w2 = worker_brief("worker-2", TaskFolder::Worktree("/work/wt-2"), &[], "", ("Task B.", &[]));
        let prefix_end = w1.find("Your handle is ").unwrap();
        assert_eq!(&w1[..prefix_end], &w2[..prefix_end]);
    }

    /// A lead's session that goes on after its team changed is told the new team; nobody else is.
    #[test]
    fn a_changed_team_is_told() {
        let before = team();
        let fewer: Vec<Agent> = before.iter().filter(|agent| agent.handle != "worker-2").cloned().collect();
        let no_reviewer: Vec<Agent> = before.iter().filter(|agent| agent.role != Role::Reviewer).cloned().collect();
        assert_eq!(
            roster(&before[0], &fewer, &[]),
            "The team changed. Your one worker is worker-1. When you finish a task that changed files, reviewer checks its diff against the task's request."
        );
        assert_ne!(roster(&before[0], &before, &[]), roster(&before[0], &fewer, &[]));
        assert!(roster(&before[0], &no_reviewer, &[]).contains("No reviewer checks finished tasks."));
        assert_eq!(roster(&before[1], &before, &[]), "");
        assert_eq!(roster(&before[3], &before, &[]), "");
    }

    /// A lead hears who on its team has no internet, worker by worker, so it looks things up for them; a lead without
    /// it hears who has it. A change of either is a changed roster, which the lead is told again.
    #[test]
    fn a_lead_hears_who_has_no_internet() {
        let team = team();
        let offline = |handles: &[&str]| handles.iter().map(|handle| (*handle).to_owned()).collect::<Vec<String>>();
        let all = roster(&team[0], &team, &[]);
        assert!(!all.contains("internet"), "{all}");
        let one = roster(&team[0], &team, &offline(&["worker-2"]));
        assert_eq!(
            one,
            "The team changed. Your 2 workers are worker-1, worker-2. When you finish a task that changed files, reviewer checks its diff against the task's request. \
             worker-2 has no internet: it cannot look anything up or install anything from the network. When a task for it needs facts from the web, \
             documentation or a package, find them yourself first and put everything needed into the task."
        );
        assert_ne!(one, all);
        let both = roster(&team[0], &team, &offline(&["worker-1", "worker-2"]));
        assert!(both.contains(" worker-1 and worker-2 have no internet: they cannot look anything up"), "{both}");
        assert!(both.contains("When a task for them needs facts"), "{both}");
        let lead = roster(&team[0], &team, &offline(&["lead"]));
        assert!(
            lead.ends_with(
                " You have no internet yourself: you cannot look anything up. worker-1 and worker-2 have it: when work needs facts from the web, \
             documentation or a package, start a task for one of them to find them first."
            ),
            "{lead}"
        );
        let mixed = roster(&team[0], &team, &offline(&["lead", "worker-2"]));
        assert!(
            mixed.contains("worker-1 has it: when work needs facts from the web, documentation or a package, start a task for it to find them first."),
            "{mixed}"
        );
        assert!(mixed.ends_with(" worker-2 has none either: put everything it needs from that research into its tasks."), "{mixed}");
        let nobody = roster(&team[0], &team, &offline(&["lead", "worker-1", "worker-2"]));
        assert!(nobody.ends_with(" Nobody on the team has internet: work from what is on this computer, and say what needs looking up."), "{nobody}");
        // The reviewer is handed no work by the lead: whether it has internet is not the lead's to know.
        assert_eq!(roster(&team[0], &team, &offline(&["reviewer"])), all);
        let brief = lead_brief(&LeadBrief {
            person: "Carmine",
            channel: "general",
            folder: "/work",
            extra_folders: &[],
            team: &team,
            open_tasks: &[],
            recent: "",
            skills: &[],
            offline: &offline(&["worker-2"]),
            notes: "",
            big_jobs: BigJobs::Ask,
        });
        assert!(brief.contains("worker-2 has no internet"), "{brief}");
    }

    /// Who builds a big job follows the setting, and what a lead recommends follows whose subscription the workers use.
    #[test]
    fn a_lead_asks_who_builds_a_big_job() {
        let seat = |provider| Seat { provider, model: "m".to_owned(), effort: String::new(), fast: false };
        let made = |worker, big_jobs| {
            let team =
                agents(&Seating { lead: seat(ProviderId::Claude), workers: vec![seat(worker)], reviewer: None, access: Access::Auto }, |_| String::new());
            making(&team, big_jobs, "Carmine")
        };
        let other = made(ProviderId::Codex, BigJobs::Ask);
        assert!(other.contains("worker-1 is on another subscription than yours"), "{other}");
        assert!(other.contains("ask Carmine once") && other.contains("Offer \"Use workers\" first"), "{other}");
        let same = made(ProviderId::Claude, BigJobs::Ask);
        assert!(same.contains("same subscription as you") && same.contains("Offer \"Lead alone\" first"), "{same}");
        let workers = made(ProviderId::Codex, BigJobs::Workers);
        assert!(workers.contains("without asking") && workers.contains(WITH_WORKERS) && !workers.contains("Offer"), "{workers}");
        let lead = made(ProviderId::Codex, BigJobs::Lead);
        assert!(lead.contains("whole yourself too") && !lead.contains(WITH_WORKERS), "{lead}");
    }

    /// An agent in the sandbox is told where it may write and, without internet, that it has none.
    #[test]
    fn a_sandboxed_agent_is_told_its_bounds() {
        let brief = "Brief.".to_owned();
        assert_eq!(with_sandbox(brief.clone(), None), brief);
        let folders = ["/work/wt".to_owned(), "/work/docs".to_owned()];
        assert_eq!(
            with_sandbox(brief.clone(), Some(Sandboxed { writes: &folders, internet: true })),
            "Brief.\n\nYou work in a sandbox: you can write only in /work/wt and /work/docs, and in $TMPDIR for scratch files (not /tmp)."
        );
        assert_eq!(
            with_sandbox(brief.clone(), Some(Sandboxed { writes: &[], internet: false })),
            format!("Brief.\n\nYou work in a sandbox: you can write nowhere on this computer but $TMPDIR, for scratch files (not /tmp). {OFFLINE}")
        );
        assert!(OFFLINE.starts_with("You have no internet: you cannot look anything up or install anything from the network, so do not try."));
    }

    /// A DM's agent hears of its own internet, and of its subagents' on local models.
    #[test]
    fn a_dm_hears_of_its_own_internet_and_its_subagents() {
        assert_eq!(direct_reach(Reach::Unbounded, false), "");
        assert_eq!(direct_reach(Reach::Offline, false), OFFLINE);
        assert_eq!(direct_reach(Reach::Online, false), "You can use the internet.");
        let others = direct_reach(Reach::Unbounded, true);
        assert!(others.starts_with("Subagents on OpenCode's local models (`umbratic/…`) have no internet"), "{others}");
        assert!(others.contains("find them yourself first and put everything they need into their prompt"), "{others}");
        let own = direct_reach(Reach::Offline, true);
        assert!(own.starts_with(OFFLINE) && own.contains("Subagents on the other CLIs have it"), "{own}");
        assert!(direct_reach(Reach::Unbounded, true).contains(&format!("`{}/…`", crate::local::PROVIDER)));
    }

    #[test]
    fn verdicts() {
        assert_eq!(verdict("All tests pass.\n\nVERDICT: PASS"), Verdict::Pass);
        assert_eq!(verdict("Looks fine.\n**Verdict: pass**\n"), Verdict::Pass);
        assert_eq!(verdict("VERDICT: PASS\nOn second thought:\nVERDICT: FAIL"), Verdict::Fail);
        assert_eq!(verdict("I think it passes."), Verdict::Fail);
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
        // A reply that ends with a question waits on an answer too.
        assert!(asks("I read the parser.\n\nShould the export be CSV or JSON?"));
        assert!(asks("Done with part one. **Keep the old flag?**"));
        assert!(!asks("Is the parser slow? It was: I made it faster."));
        assert!(!asks("Fixed the parser."));
    }

    #[test]
    fn briefs_are_unhobbled() {
        let team = team();
        let lead = lead_brief(&LeadBrief {
            person: "Carmine",
            channel: "general",
            folder: "/work",
            extra_folders: &[],
            team: &team,
            open_tasks: &[],
            recent: "",
            skills: &[],
            offline: &[],
            notes: "",
            big_jobs: BigJobs::Ask,
        });
        let worker = worker_brief("worker-1", TaskFolder::Worktree("/work/wt"), &[], "", ("Build it.", &[]));
        let reviewer = reviewer_brief("/work", &[]);
        for text in [&lead, &worker, &reviewer] {
            for banned in ["temporary git worktrees", "temporary per-worker branches", "IMPORTANT", "MUST", "double-check", "(recommended)"] {
                assert!(!text.contains(banned), "unexpected `{banned}` in:\n{text}");
            }
        }
        assert!(!lead.contains("Notes:\n"), "{lead}");
        assert!(!lead.contains("Skills:\n"), "{lead}");
        assert!(worker.contains("Commit nothing"), "{worker}");
        assert!(worker.contains("Your report goes to lead."), "{worker}");
        assert!(worker.ends_with("Task:\nBuild it."), "{worker}");
        assert!(reviewer.contains("Pass by default"), "{reviewer}");
        assert!(reviewer.contains("unrequested refactors"), "{reviewer}");
        assert!(reviewer.contains("style preferences"), "{reviewer}");
        assert!(wake_prompt("x", "Carmine", &[], &[]).ends_with("reply with only NOTHING."));
        let waiting = wake_prompt("worker-1 finished task 1.", "Carmine", &["- task 2 'Docs': worker-2".to_owned()], &["Map the code.".to_owned()]);
        assert!(waiting.contains("Still running:\n- task 2 'Docs': worker-2"), "{waiting}");
        assert!(waiting.ends_with("reply with only NOTHING."), "{waiting}");
    }

    /// The next message a reply suggests is taken out of it, and offered only when it is short, plain and no command.
    #[test]
    fn a_suggested_reply_is_split_off() {
        let split = |reply: &str| suggestion(reply);
        let offers = |said: &str| split(&format!("Done.\n\n<suggested-reply>{said}</suggested-reply>")).1;
        assert_eq!(split("Done.\n\n<suggested-reply>Run the tests</suggested-reply>\n"), ("Done.".to_owned(), Some("Run the tests".to_owned())));
        assert_eq!(split("Done. <suggested-reply>Run them</suggested-reply>"), ("Done.".to_owned(), Some("Run them".to_owned())));
        assert_eq!(split("Done.\n<suggested-reply>\nRun them\n</suggested-reply>"), ("Done.".to_owned(), Some("Run them".to_owned())));
        assert_eq!(split("Done.\n<suggested-reply>Run the"), ("Done.".to_owned(), None), "cut off");
        assert_eq!(split("<suggested-reply>Go on</suggested-reply>").0, "");
        // Talked about, or in code, it is part of the reply.
        for kept in ["No line.", "The `<suggested-reply>` line is hidden.", "```\n<suggested-reply>Go</suggested-reply>\n```"] {
            assert_eq!(split(kept), (kept.to_owned(), None));
        }
        assert_eq!(offers("\"Ja, mach das\"").as_deref(), Some("Ja, mach das"));
        for refused in ["", "  ", "/clear", "!rm -rf .", "one\ntwo", "Run\u{202E}it", &"long ".repeat(20)] {
            assert_eq!(offers(refused), None, "{refused:?}");
        }
        assert_eq!(before_suggestion("Done.\n\n<sugg"), "Done.");
        assert_eq!(before_suggestion("Done.\n\n<suggested-reply>Run</sugg"), "Done.");
        assert_eq!(before_suggestion("a < b"), "a < b");
    }

    /// A lead's `NOTHING` is never shown, alone or as lines anywhere in what it wrote.
    #[test]
    fn nothing_is_not_spoken() {
        assert_eq!(spoken(" NOTHING\n"), "");
        assert_eq!(spoken("**NOTHING.**"), "");
        assert_eq!(spoken("NOTHING\n\nNOTHING"), "");
        assert_eq!(spoken("Tasks 1 and 2 are back. Starting 3.\n\nNOTHING"), "Tasks 1 and 2 are back. Starting 3.");
        assert_eq!(spoken("Tasks 1 and 2 are back. Starting 3.\n\nNOTHING\n\nNOTHING"), "Tasks 1 and 2 are back. Starting 3.");
        assert_eq!(spoken("Nothing failed."), "Nothing failed.");
        assert_eq!(spoken("I found NOTHING wrong."), "I found NOTHING wrong.");
        assert_eq!(spoken("Running.\n\nNOTHING\n\nStill running.\n\nNOTHING\n\nDone."), "Running.\n\nStill running.\n\nDone.");
        assert_eq!(spoken("NOTHING\n\nDone."), "Done.");
        assert_eq!(spoken("Run:\n\n```\nNOTHING\n```"), "Run:\n\n```\nNOTHING\n```");
    }

    /// Once the last task is back, the lead is told what the person asked, to answer it from what the tasks found; while
    /// some still run, which.
    #[test]
    fn the_last_wake_quotes_the_request() {
        let report = "worker-1 finished task 2 'Docs':\n\nThe docs are in docs/.";
        let last = wake_prompt(report, "Carmine", &[], &["Map the code.\nAnd the docs.".to_owned(), "Also the tests.".to_owned()]);
        assert!(last.starts_with(report), "{last}");
        assert!(last.contains("No task is still running. Carmine asked:\n> Map the code.\n> And the docs.\n\n> Also the tests.\n\n"), "{last}");
        assert!(last.contains("not messages from Carmine, and Carmine has not seen them"), "{last}");
        assert!(last.contains("Answer that request now, in full, from everything the tasks found, as your own answer to Carmine."), "{last}");
        assert!(last.ends_with("reply with only NOTHING."), "{last}");
        let long = "x".repeat(5000);
        let many: Vec<String> = (0..6).map(|n| format!("{n} {long}")).collect();
        let bounded = wake_prompt(report, "Carmine", &[], &many);
        assert!(!bounded.contains("> 1 x") && bounded.contains("> 2 x") && bounded.contains("> 5 x"), "{bounded}");
        assert!(bounded.len() < report.len() + 4 * 1600 + 600, "{}", bounded.len());
        assert!(wake_prompt(report, "Carmine", &[], &[]).contains("Answer Carmine's request now"));

        let waiting = wake_prompt(report, "Carmine", &["- task 3 'Tests': worker-2".to_owned()], &["Map the code.".to_owned()]);
        assert!(!waiting.contains("Map the code."), "{waiting}");
        assert!(waiting.contains("At a milestone"), "{waiting}");
        assert!(subagent_reports("Carmine").contains("Carmine has not seen them"));
    }

    /// Every agent of a channel with folders besides its own is told of them in one line; one without hears nothing of them.
    #[test]
    fn briefs_name_the_extra_folders() {
        let team = team();
        let extra = ["/work/docs".to_owned(), "/work/api".to_owned()];
        let line = "The folders /work/docs, /work/api are part of the job too.";
        let lead = lead_brief(&LeadBrief {
            person: "Carmine",
            channel: "general",
            folder: "/work",
            extra_folders: &extra,
            team: &team,
            open_tasks: &[],
            recent: "",
            skills: &[],
            offline: &[],
            notes: "",
            big_jobs: BigJobs::Ask,
        });
        assert!(lead.contains(&format!("on the folder /work. {line} Carmine talks only to you")), "{lead}");
        let worker = worker_brief("worker-1", TaskFolder::Worktree("/work/wt"), &extra, "", ("Build it.", &[]));
        assert!(worker.contains(&format!("Commit nothing: lead brings your work in when the task is done. {line}")), "{worker}");
        assert!(reviewer_brief("/work", &extra).contains(line));
        assert!(reviewer_brief("/work", &extra[..1]).contains("The folder /work/docs is part of the job too."));
        assert!(!reviewer_brief("/work", &[]).contains("part of the job"));
        assert!(direct_brief("/work", &extra, "Carmine", Some(&[]), ("claude", "opus")).contains(&format!("in the folder /work. {line}")));
        assert!(!direct_brief("/work", &[], "Carmine", Some(&[]), ("claude", "opus")).contains("part of the job"));
    }

    /// A worker given skills reads each one's instructions under its task; a lead's brief lists at most 40 skills.
    #[test]
    fn skills_go_under_the_task_and_into_the_leads_brief() {
        let given = [SkillText { name: "triage-bug".to_owned(), description: "Triage a bug.".to_owned(), body: "Reproduce it first.\n".to_owned() }];
        let worker = worker_brief("worker-1", TaskFolder::Worktree("/work/wt"), &[], "", ("Fix the crash.", &given));
        assert!(worker.contains("Follow the skill triage-bug:\nReproduce it first."), "{worker}");
        assert!(worker.ends_with("Task:\nFix the crash."), "{worker}");
        assert!(worker.find("Follow the skill triage-bug:").unwrap() < worker.find("Your handle is worker-1.").unwrap(), "{worker}");

        let team = team();
        let many: Vec<UmbraticSkill> = (0..45).map(|n| UmbraticSkill { name: format!("skill-{n:02}"), description: format!("Does {n}.") }).collect();
        let lead = lead_brief(&LeadBrief {
            person: "Carmine",
            channel: "general",
            folder: "/work",
            extra_folders: &[],
            team: &team,
            open_tasks: &[],
            recent: "",
            skills: &many,
            offline: &[],
            notes: "",
            big_jobs: BigJobs::Ask,
        });
        assert!(lead.contains("- skill-39: Does 39.\n- and 5 more, which `read_skill` names"), "{lead}");
        assert!(!lead.contains("skill-40"), "{lead}");
    }

    /// The Board shows the line of a lead's reply that asks the person.
    #[test]
    fn the_question_line_is_read_from_the_reply() {
        assert_eq!(
            question_line("@You We need your call.\n\nQUESTION: Should part six target prod or staging?\n- Staging\n- Production"),
            "Should part six target prod or staging?"
        );
        assert_eq!(question_line("Done.\n\n**QUESTION:** Which date?\n1. Monday\n2) Friday\n"), "Which date?");
        assert_eq!(question_line("I read it.\n\n**Should the export be CSV or JSON?**\n\n1. CSV\n2. JSON"), "Should the export be CSV or JSON?");
        assert_eq!(question_line("**Which profile?** (Both work)\n- Dedicated\n- Main"), "Which profile? (Both work)");
        assert_eq!(question_line("Which database?\n- **SQLite**\n  One file.\n- **Postgres**\n  Several machines."), "Which database?");
    }

    #[test]
    fn briefs_tell_of_the_browser_only_when_it_is_on() {
        assert!(BROWSER.contains(crate::providers::BROWSER_MCP_NAME));
        for brief in [
            direct_brief("/work", &[], "Carmine", Some(&[]), ("claude", "claude-fable-5-2")),
            subagent_brief("subagent-1", "/work", false),
            worker_brief("worker-1", TaskFolder::Worktree("/work"), &[], "", ("Fix it.", &[])),
            reviewer_brief("/work", &[]),
            lead_brief(&LeadBrief {
                person: "Carmine",
                channel: "general",
                folder: "/work",
                extra_folders: &[],
                team: &[],
                open_tasks: &[],
                recent: "",
                skills: &[],
                offline: &[],
                notes: "",
                big_jobs: BigJobs::Ask,
            }),
        ] {
            assert!(!brief.contains("umbratic_browser"));
            let on = with_browser(brief.clone(), true);
            assert_eq!(on, format!("{brief}\n\n{BROWSER}"));
            assert_eq!(with_browser(brief.clone(), false), brief);
        }
    }

    #[test]
    fn direct_and_subagent_briefs_describe_mcp_without_banned_words() {
        let direct = direct_brief("/work/project", &[], "Carmine", Some(&["claude", "grok"]), ("claude", "claude-fable-5-2"));
        assert!(direct.contains("umbratic_spawn_agents"));
        assert!(direct.contains("claude-fable-5-2"));
        assert!(direct.contains("omit `provider`, `model` and `effort`"));
        let disabled = direct_brief("/work/project", &[], "Carmine", None, ("opencode", "local/qwen4-35b-a3b"));
        assert!(!disabled.contains("umbratic_spawn_agents"));
        assert!(disabled.contains("disabled"));
        assert!(direct.contains("umbratic_list_providers"));
        assert!(direct.contains("claude, grok"));
        assert!(direct.contains("in this same folder"));
        // Both a direct chat's agent and a team chat's lead are told to name their chat.
        assert!(direct.ends_with(NAME_CHAT) && NAME_CHAT.contains("umbratic_name_chat"));
        let lead = lead_brief(&LeadBrief {
            person: "Carmine",
            channel: "general",
            folder: "/work",
            extra_folders: &[],
            team: &[],
            open_tasks: &[],
            recent: "",
            skills: &[],
            offline: &[],
            notes: "",
            big_jobs: BigJobs::Ask,
        });
        assert!(lead.contains(NAME_CHAT) && lead.contains("umbratic_name_chat"));
        assert!(direct.contains(SUGGEST) && lead.contains(SUGGEST));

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

    #[test]
    fn finds_the_pictures_a_reply_shows() {
        let body = "Done:\n\n![The rail](/work/build/rail.png)\n![Dark](<shots/dark (1).png> \"Dark\") and ![same](/work/build/rail.png)\n\
            - ![Spaces](my shots/a b.png)\n- ![Home](file:///home/ada/My%20Shot.webp) ![Titled](b.png \"B\")\n![Windows](C:\\shots\\c.png)\n\
            `![code](code.png)` [a link](link.png) ![web](https://example.com/x.png) ![data](data:image/png;base64,AA==)\n\
            ```md\n![fenced](fenced.png)\n```\n![open](never.png";
        assert_eq!(pictures(body), ["/work/build/rail.png", "shots/dark (1).png", "my shots/a b.png", "/home/ada/My Shot.webp", "b.png", "C:\\shots\\c.png"]);
        assert_eq!(
            pictures("- **Video:** [sample.mp4](<file:///tmp/my film.mp4>) and [notes](notes.md)\n![Film](a.mov) [again](a.mov) [![x](b.png)](c.webm)"),
            ["/tmp/my film.mp4", "a.mov", "b.png"]
        );
        assert!(pictures("No pictures! Not `here` either ![").is_empty());
    }

    #[test]
    fn a_projects_notes_are_told_in_each_brief_and_kept_apart_from_the_team() {
        let worker = worker_brief("worker-1", TaskFolder::Shared("/work"), &[], " Ships Fridays.\n", ("Fix it.", &[]));
        assert!(worker.contains("Follow them:\nShips Fridays.\n\nYour handle is worker-1."), "{worker}");
        assert!(!worker_brief("worker-1", TaskFolder::Shared("/work"), &[], "", ("Fix it.", &[])).contains("notes"));
        assert_eq!(split_heard(&heard("The team.", "Ships Fridays.\n")), ("The team.", "Ships Fridays."));
        assert_eq!((heard("The team.", " ").as_str(), split_heard("The team.")), ("The team.", ("The team.", "")));
    }
}
