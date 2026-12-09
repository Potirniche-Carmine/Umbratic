//! Pure bounded cross-model handoff synthesis and fast lexical topic-continuity check.
//!
//! No subprocesses or network calls happen here: switching providers generates a compact, strictly length-bounded
//! summary from recent workspace diff metadata and SQLite main-thread messages, while topic-continuity checks run
//! in sub-millisecond time to avoid delaying any turn. A team gets the summary on its own when its lead changes CLI.
//! A Direct agent starts blank on another model, and gets it when the person asks with `/context` or has it set.

use std::collections::HashSet;

use crate::model::{Message, MessageKind, USER};

pub const MAX_HANDOFF_CHARS: usize = 6_000;
const MAX_PRIOR_SUMMARY_CHARS: usize = 1_800;
const MAX_DIFF_STAT_CHARS: usize = 1_200;
const MAX_MESSAGE_EXCERPT_CHARS: usize = 700;
const MAX_RECENT_MESSAGES: usize = 6;
const MAX_CODE_FENCE_LINES: usize = 6;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TopicDecision {
    SameTopic,
    NewTopic,
}

const EXPLICIT_NEW_TOPIC_PREFIXES: &[&str] = &[
    "new topic",
    "unrelated:",
    "unrelated ",
    "separate question",
    "different topic",
    "switching gears",
    "changing topics",
    "pivot to",
    "forget that",
    "start fresh",
    "moving on to",
    "next task:",
    "new task:",
];

const CONTINUATION_PHRASES: &[&str] = &[
    "go ahead",
    "looks good",
    "try again",
    "what about",
    "one more thing",
    "the fix",
    "the bug",
    "the error",
    "the test",
    "the same",
    "same thing",
];

const CONTINUATION_WORDS: &[&str] = &[
    "it", "its", "this", "that", "those", "these", "also", "instead", "actually", "still", "wait", "yes", "no", "ok", "okay", "sure",
    "thanks", "great", "continue", "proceed", "lgtm", "above", "earlier", "previous", "before", "why", "explain", "elaborate",
];

const STOP_WORDS: &[&str] = &[
    "that", "this", "with", "from", "have", "will", "your", "about", "into", "when", "what", "where", "which", "please", "could", "would",
    "should", "make", "want", "need", "just", "only", "here", "there", "some", "more", "also", "then", "than", "them", "they", "their",
    "does", "doing", "done", "been", "being", "very", "much", "over", "such", "after", "using", "used", "work", "working", "code", "file",
    "files", "change", "changes", "help", "show", "look", "find",
];

const GENERIC_DEV_WORDS: &[&str] = &[
    "test", "tests", "testing", "lint", "linting", "build", "building", "compile", "compiling", "check", "checks", "verify", "verifying",
    "review", "diff", "status", "error", "errors", "warning", "warnings", "crash", "fail", "fails", "failing", "failed", "broken", "issue",
    "issues", "deploy", "ship", "clean", "format", "typecheck", "clippy", "cargo", "commit", "push", "pull", "merge", "branch", "revert",
    "undo", "apply", "upload", "suite", "pass", "passing", "logs", "output", "rerun", "retry",
];

fn normalize_stem(word: &str) -> String {
    let w = word.trim_matches(|ch: char| !ch.is_ascii_alphanumeric() && ch != '_' && ch != '-').to_ascii_lowercase();
    for suffix in ["ing", "ed", "es", "s"] {
        if let Some(stem) = w.strip_suffix(suffix) {
            if stem.len() >= 4 {
                return stem.to_owned();
            }
        }
    }
    w
}

fn collect_tokens(text: &str, include_short_paths: bool) -> (Vec<String>, HashSet<String>) {
    let mut ordered = Vec::new();
    let mut seen = HashSet::new();
    for raw in text.split_whitespace() {
        let trimmed = raw.trim_matches(|ch: char| matches!(ch, '`' | '"' | '\'' | ',' | '.' | ':' | ';' | '(' | ')' | '[' | ']' | '!' | '?'));
        if include_short_paths && (trimmed.contains('/') || trimmed.contains('.')) {
            for seg in trimmed.split(['/', '\\']) {
                let lower = seg.to_ascii_lowercase();
                if lower.len() >= 3 && seen.insert(lower.clone()) {
                    ordered.push(lower);
                }
                if let Some((stem, _ext)) = seg.rsplit_once('.') {
                    let s = stem.to_ascii_lowercase();
                    if s.len() >= 3 && seen.insert(s.clone()) {
                        ordered.push(s);
                    }
                }
            }
        }
        for part in trimmed.split(|ch: char| !(ch.is_ascii_alphanumeric() || ch == '_' || ch == '-')) {
            if part.len() < 4 {
                continue;
            }
            let lower = part.to_ascii_lowercase();
            if STOP_WORDS.contains(&lower.as_str()) {
                continue;
            }
            let norm = normalize_stem(&lower);
            if norm.len() >= 4 && !STOP_WORDS.contains(&norm.as_str()) && seen.insert(norm.clone()) {
                ordered.push(norm);
            }
        }
    }
    (ordered, seen)
}

fn is_generic_dev_token(token: &str) -> bool {
    GENERIC_DEV_WORDS.contains(&token) || GENERIC_DEV_WORDS.iter().any(|g| normalize_stem(g) == token)
}

/// Fast lexical heuristic deciding whether `prompt` continues the prior thread or begins an unrelated new topic.
/// Intentionally conservative: returns `TopicDecision::NewTopic` only on explicit topic shifts or clearly unrelated
/// substantive requests with zero continuation cues and zero lexical/file overlap.
pub fn check_topic_continuity(prompt: &str, has_images: bool, recent_messages: &[Message], changed_files: &[String]) -> TopicDecision {
    if recent_messages.is_empty() {
        return TopicDecision::SameTopic;
    }

    let trimmed = prompt.trim();
    let lower = trimmed.to_ascii_lowercase();

    for prefix in EXPLICIT_NEW_TOPIC_PREFIXES {
        if lower.starts_with(prefix) {
            return TopicDecision::NewTopic;
        }
    }

    if has_images {
        return TopicDecision::SameTopic;
    }

    let word_count = trimmed.split_whitespace().count();
    if word_count <= 4 {
        return TopicDecision::SameTopic;
    }

    for phrase in CONTINUATION_PHRASES {
        if lower.contains(phrase) {
            return TopicDecision::SameTopic;
        }
    }

    for word in lower.split(|ch: char| !ch.is_ascii_alphanumeric()) {
        if CONTINUATION_WORDS.contains(&word) {
            return TopicDecision::SameTopic;
        }
    }

    let (prompt_tokens, _) = collect_tokens(trimmed, true);
    let non_generic: Vec<&str> = prompt_tokens.iter().map(String::as_str).filter(|tok| !is_generic_dev_token(tok)).collect();

    // Prompts that only mention generic engineering actions ("run the tests and check lint errors") stay on topic.
    if non_generic.is_empty() {
        return TopicDecision::SameTopic;
    }

    let mut history_tokens = HashSet::new();
    let tail_start = recent_messages.len().saturating_sub(MAX_RECENT_MESSAGES);
    for msg in &recent_messages[tail_start..] {
        let (_, tokens) = collect_tokens(&msg.body, true);
        history_tokens.extend(tokens);
    }
    for path in changed_files {
        let (_, tokens) = collect_tokens(path, true);
        history_tokens.extend(tokens);
    }

    if non_generic.iter().any(|tok| history_tokens.contains(*tok)) {
        return TopicDecision::SameTopic;
    }

    if non_generic.len() >= 4 {
        TopicDecision::NewTopic
    } else {
        TopicDecision::SameTopic
    }
}

fn clip_head(text: &str, max_chars: usize) -> String {
    let trimmed = text.trim();
    if max_chars == 0 || trimmed.is_empty() {
        return String::new();
    }
    let count = trimmed.chars().count();
    if count <= max_chars {
        return trimmed.to_owned();
    }
    let keep = max_chars.saturating_sub(1);
    let mut out: String = trimmed.chars().take(keep).collect();
    out.push('…');
    out
}

fn clip_head_tail(text: &str, max_chars: usize) -> String {
    let trimmed = text.trim();
    if max_chars == 0 || trimmed.is_empty() {
        return String::new();
    }
    let count = trimmed.chars().count();
    if count <= max_chars {
        return trimmed.to_owned();
    }
    if max_chars < 24 {
        return clip_head(trimmed, max_chars);
    }
    let marker = "\n…\n";
    let avail = max_chars.saturating_sub(marker.chars().count());
    let head_len = (avail * 65) / 100;
    let tail_len = avail.saturating_sub(head_len);
    let head: String = trimmed.chars().take(head_len).collect();
    let skip_for_tail = count.saturating_sub(tail_len);
    let tail: String = trimmed.chars().skip(skip_for_tail).collect();
    format!("{head}{marker}{tail}")
}

fn collapse_long_code_fences(text: &str) -> String {
    let mut out = Vec::new();
    let mut in_fence = false;
    let mut fence_buf: Vec<&str> = Vec::new();

    for line in text.lines() {
        if line.trim_start().starts_with("```") {
            if !in_fence {
                in_fence = true;
                fence_buf.clear();
                out.push(line.to_owned());
            } else {
                if fence_buf.len() > MAX_CODE_FENCE_LINES {
                    out.push("[code omitted]".to_owned());
                } else {
                    for kept in &fence_buf {
                        out.push((*kept).to_owned());
                    }
                }
                fence_buf.clear();
                in_fence = false;
                out.push(line.to_owned());
            }
        } else if in_fence {
            fence_buf.push(line);
        } else {
            out.push(line.to_owned());
        }
    }
    if in_fence {
        if fence_buf.len() > MAX_CODE_FENCE_LINES {
            out.push("[code omitted]".to_owned());
        } else {
            for kept in fence_buf {
                out.push(kept.to_owned());
            }
        }
    }
    out.join("\n")
}

fn format_messages_section(messages: &[Message], include_first_goal: bool) -> Vec<String> {
    if messages.is_empty() {
        return Vec::new();
    }
    let mut selected: Vec<&Message> = Vec::new();
    let tail_start = messages.len().saturating_sub(MAX_RECENT_MESSAGES);
    if include_first_goal && tail_start > 0 {
        if let Some(first_user) = messages[..tail_start].iter().find(|m| m.from == USER && !m.body.trim().is_empty()) {
            selected.push(first_user);
        }
    }
    for msg in &messages[tail_start..] {
        if !msg.body.trim().is_empty() {
            selected.push(msg);
        }
    }
    selected
        .into_iter()
        .filter_map(|msg| {
            let speaker = if msg.from == USER {
                "User"
            } else if msg.kind == MessageKind::Error {
                "Error"
            } else {
                "Assistant"
            };
            let collapsed = collapse_long_code_fences(&msg.body);
            let excerpt = clip_head_tail(&collapsed, MAX_MESSAGE_EXCERPT_CHARS);
            if excerpt.is_empty() {
                None
            } else {
                Some(format!("- {speaker}: {excerpt}"))
            }
        })
        .collect()
}

fn assemble_bounded(sections: Vec<(&str, String)>) -> String {
    let mut out = String::new();
    for (heading, content) in sections {
        let body = content.trim();
        if body.is_empty() {
            continue;
        }
        let block = if heading.is_empty() {
            body.to_owned()
        } else {
            format!("{heading}:\n{body}")
        };
        if !out.is_empty() {
            out.push_str("\n\n");
        }
        out.push_str(&block);
    }
    clip_head(&out, MAX_HANDOFF_CHARS)
}

/// Builds a bounded cross-model context handoff from optional prior summary, workspace diff stat, and recent main messages.
pub fn build_bounded_handoff(prior_summary: Option<&str>, messages: &[Message], diff_stat: Option<&str>) -> String {
    let prior = prior_summary.map(|text| clip_head_tail(text, MAX_PRIOR_SUMMARY_CHARS)).unwrap_or_default();
    let diff = diff_stat.map(|text| clip_head(text, MAX_DIFF_STAT_CHARS)).unwrap_or_default();
    let turns = format_messages_section(messages, true).join("\n");
    assemble_bounded(vec![
        ("Earlier summary", prior),
        ("Workspace diff stat", diff),
        ("Recent turns", turns),
    ])
}

/// Builds a bounded delta handoff covering only turns produced while the target provider's session was paused.
pub fn build_delta_handoff(messages: &[Message], diff_stat: Option<&str>) -> String {
    let diff = diff_stat.map(|text| clip_head(text, MAX_DIFF_STAT_CHARS)).unwrap_or_default();
    let turns = format_messages_section(messages, false).join("\n");
    assemble_bounded(vec![("Workspace diff stat", diff), ("Intermediate turns", turns)])
}

/// The command a message to a Direct agent opens with to bring the chat's summary along.
pub const CONTEXT_COMMAND: &str = "/context";

/// What follows `/context` in a message that opens with it: the message as the agent reads it. `None` for any other.
pub fn after_context_command(body: &str) -> Option<&str> {
    let rest = body.trim_start().strip_prefix(CONTEXT_COMMAND)?;
    (rest.is_empty() || rest.starts_with(char::is_whitespace)).then(|| rest.trim_start())
}

/// Wraps a prompt with either a fresh cross-provider handoff or a paused-session delta handoff.
pub fn format_handoff_prompt(handoff: &str, prompt: &str, is_delta: bool) -> String {
    let handoff = handoff.trim();
    if handoff.is_empty() {
        return prompt.to_owned();
    }
    let opening = if is_delta {
        "Updates from another model while your session was paused (bounded summary — check workspace files for exact current state):"
    } else {
        "Context handoff from earlier in this workstream (bounded summary — read files directly in the workspace for exact current code):"
    };
    // `/context` on its own brings the summary with nothing after it.
    if prompt.trim().is_empty() {
        format!("{opening}\n\n{handoff}")
    } else {
        format!("{opening}\n\n{handoff}\n\n---\n\n{prompt}")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn msg(seq: i64, from: &str, body: &str) -> Message {
        Message {
            id: format!("m-{seq}"),
            workstream_id: "ws-1".to_owned(),
            run_id: "run-1".to_owned(),
            seq,
            from: from.to_owned(),
            to: vec!["lead".to_owned()],
            kind: MessageKind::Message,
            main: true,
            body: body.to_owned(),
            images: Vec::new(),
            verdict: None,
            author: None,
            at: 0,
        }
    }

    #[test]
    fn topic_continuity_keeps_followups_dev_commands_and_overlapping_topics() {
        let history = vec![
            msg(1, USER, "Implement OAuth token refresh in auth/session.rs"),
            msg(2, "lead", "Updated auth/session.rs with refresh token rotation."),
        ];
        assert_eq!(check_topic_continuity("yes please", false, &history, &[]), TopicDecision::SameTopic);
        assert_eq!(check_topic_continuity("fix that error now", false, &history, &[]), TopicDecision::SameTopic);
        assert_eq!(check_topic_continuity("run the full test suite and check lint warnings", false, &history, &[]), TopicDecision::SameTopic);
        assert_eq!(check_topic_continuity("can we also handle expired refresh tokens cleanly?", false, &history, &[]), TopicDecision::SameTopic);
        assert_eq!(check_topic_continuity("update session.rs handling", false, &[msg(1, USER, "refactor routing")], &["auth/session.rs".into()]), TopicDecision::SameTopic);
        assert_eq!(check_topic_continuity("completely unrelated screenshot", true, &history, &[]), TopicDecision::SameTopic);
    }

    #[test]
    fn topic_continuity_detects_explicit_shifts_and_unrelated_substantive_requests() {
        let history = vec![
            msg(1, USER, "Implement OAuth token refresh in auth/session.rs"),
            msg(2, "lead", "Updated auth/session.rs with refresh token rotation."),
        ];
        assert_eq!(check_topic_continuity("New topic: update the landing page footer links", false, &history, &[]), TopicDecision::NewTopic);
        assert_eq!(
            check_topic_continuity("Write a standalone SQLite backup migration script for billing invoices", false, &history, &[]),
            TopicDecision::NewTopic
        );
    }

    #[test]
    fn context_command_is_taken_off_a_message_that_opens_with_it() {
        assert_eq!(after_context_command("/context continue the fix"), Some("continue the fix"));
        assert_eq!(after_context_command("  /context\ncontinue the fix"), Some("continue the fix"));
        assert_eq!(after_context_command("/context"), Some(""));
        assert_eq!(after_context_command("/contexts are hard"), None);
        assert_eq!(after_context_command("see /context for more"), None);
        assert_eq!(after_context_command("/Context continue"), None);

        let alone = format_handoff_prompt("Recent turns:\n- User: hello", "", false);
        assert!(alone.starts_with("Context handoff from earlier in this workstream"));
        assert!(alone.ends_with("- User: hello"));
        assert_eq!(format_handoff_prompt("", "continue", false), "continue");
    }

    #[test]
    fn bounded_handoff_respects_max_chars_collapses_fences_and_handles_utf8() {
        let giant_code = format!("```rust\n{}\n```", (0..40).map(|i| format!("let line_{i} = \"😀\";")).collect::<Vec<_>>().join("\n"));
        let messages = vec![
            msg(1, USER, "First goal: refactor database connection pooling and keep WAL pragmas intact"),
            msg(2, "lead", &giant_code),
            msg(3, USER, &"very long unicode context — 🚀 ".repeat(300)),
            msg(4, "lead", &"detailed response with émojis — ✅ ".repeat(300)),
        ];
        let stat = " src/store.rs | 120 +++---\n".repeat(120);
        let prior = "Previous summary:\n".to_owned() + &"decision history — 📌 ".repeat(200);

        let handoff = build_bounded_handoff(Some(&prior), &messages, Some(&stat));
        assert!(handoff.chars().count() <= MAX_HANDOFF_CHARS);
        assert!(handoff.contains("[code omitted]"));
        assert!(handoff.contains("First goal: refactor database"));

        let delta = build_delta_handoff(&messages[2..], Some(&stat));
        assert!(delta.chars().count() <= MAX_HANDOFF_CHARS);
        assert!(!delta.contains("First goal:"));
    }
}
