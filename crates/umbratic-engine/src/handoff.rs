//! The conversation so far, bounded: what a channel's lead reads at the start of a fresh session, and what a
//! compaction by handoff carries over. Pure: no subprocesses or network calls happen here.

use crate::model::{Message, MessageKind, ANSWERS, AUTOMATION, USER};

pub const MAX_HANDOFF_CHARS: usize = 4_000;
const MAX_PRIOR_SUMMARY_CHARS: usize = 1_500;
const MAX_DIFF_STAT_CHARS: usize = 1_000;
const MAX_MESSAGE_EXCERPT_CHARS: usize = 600;
const MAX_RECENT_MESSAGES: usize = 4;
const MAX_CODE_FENCE_LINES: usize = 6;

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

/// Whether a message is a person-facing automation fallback notice that must never reach agents.
pub fn is_agent_hidden(msg: &Message) -> bool {
    msg.from == AUTOMATION && msg.kind == MessageKind::Message && msg.author.is_none()
}

/// Filters private question answers (such as choosing which model runs an automation) out of an `ANSWERS` body.
/// Returns `None` when no public answers remain.
pub fn public_answers_json(body: &str) -> Option<String> {
    let answered: serde_json::Value = serde_json::from_str(body).ok()?;
    let public: Vec<serde_json::Value> = answered["questions"]
        .as_array()?
        .iter()
        .filter(|item| item["private"].as_bool() != Some(true))
        .cloned()
        .collect();
    (!public.is_empty()).then(|| serde_json::json!({"questions": public}).to_string())
}

/// The body of a message as another agent may read it (e.g. via peer tools), or `None` when the message is hidden
/// from agents (automation fallback notices, or `ANSWERS` containing only private answers).
pub fn agent_visible_body(msg: &Message) -> Option<String> {
    if is_agent_hidden(msg) {
        return None;
    }
    if msg.from == ANSWERS {
        return public_answers_json(&msg.body);
    }
    Some(msg.body.clone())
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
            if msg.kind == MessageKind::Skill {
                return Some(format!("- Saved skill {}", msg.body.trim()));
            }
            if msg.kind == MessageKind::Scheduled {
                let made: serde_json::Value = serde_json::from_str(&msg.body).unwrap_or_default();
                return Some(format!("- Scheduled '{}'", made["title"].as_str().unwrap_or_default()));
            }
            if msg.from == ANSWERS {
                let public = public_answers_json(&msg.body)?;
                let answered: serde_json::Value = serde_json::from_str(&public).unwrap_or_default();
                let each: Vec<String> = answered["questions"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .map(|item| format!("{} {}", item["question"].as_str().unwrap_or_default(), item["answer"].as_str().unwrap_or_default()))
                    .collect();
                return (!each.is_empty()).then(|| format!("- User answered: {}", clip_head_tail(&each.join(" "), MAX_MESSAGE_EXCERPT_CHARS)));
            }
            if msg.kind == MessageKind::Automation {
                let ran: serde_json::Value = serde_json::from_str(&msg.body).unwrap_or_default();
                let prompt = clip_head_tail(ran["prompt"].as_str().unwrap_or_default(), MAX_MESSAGE_EXCERPT_CHARS);
                return Some(format!("- Automation '{}': {prompt}", ran["title"].as_str().unwrap_or_default()));
            }
            // Person-facing fallback notices from automations (e.g. which model wasn't signed in) never reach agents.
            if is_agent_hidden(msg) {
                return None;
            }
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

#[cfg(test)]
mod tests {
    use super::*;

    fn msg(seq: i64, from: &str, body: &str) -> Message {
        Message {
            id: format!("m-{seq}"),
            channel_id: "ws-1".to_owned(),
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
            thread: None,
            at: 0,
        }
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
    }

    #[test]
    fn bounded_handoff_skips_automation_fallback_notice() {
        let mut notice = msg(2, AUTOMATION, "GPT Missing isn't signed in, so the team ran this.");
        notice.author = None;
        notice.kind = MessageKind::Message;
        let messages = vec![
            msg(1, USER, "Check the build"),
            notice,
            msg(3, "lead", "The build passed."),
        ];
        let handoff = build_bounded_handoff(None, &messages, None);
        assert!(handoff.contains("Check the build"));
        assert!(handoff.contains("The build passed."));
        for forbidden in ["gpt", "codex", "claude", "isn't signed in", "so the team ran this"] {
            assert!(!handoff.to_lowercase().contains(forbidden), "`{forbidden}` leaked into handoff:\n{handoff}");
        }
    }

    #[test]
    fn bounded_handoff_skips_private_answers_and_keeps_regular_answers() {
        let private_answer = msg(
            2,
            ANSWERS,
            r#"{"questions":[{"question":"Which should run it?","answer":"Claude Haiku 5.5","private":true}]}"#,
        );
        let mixed_answer = msg(
            3,
            ANSWERS,
            r#"{"questions":[{"question":"Which should run it?","answer":"GPT-5","private":true},{"question":"How often?","answer":"Daily at 9am"}]}"#,
        );
        let messages = vec![msg(1, USER, "Schedule a digest"), private_answer, mixed_answer, msg(4, "lead", "Done.")];
        let handoff = build_bounded_handoff(None, &messages, None);
        assert!(handoff.contains("How often? Daily at 9am"), "regular answer missing:\n{handoff}");
        for forbidden in ["claude", "haiku", "gpt-5", "which should run it"] {
            assert!(!handoff.to_lowercase().contains(forbidden), "`{forbidden}` leaked into handoff:\n{handoff}");
        }
    }

    #[test]
    fn agent_visible_body_hides_fallback_notices_and_private_answers() {
        let mut notice = msg(1, AUTOMATION, "GPT Missing isn't signed in, so the team ran this.");
        notice.author = None;
        notice.kind = MessageKind::Message;
        assert_eq!(agent_visible_body(&notice), None);

        let only_private = msg(
            2,
            ANSWERS,
            r#"{"questions":[{"question":"Which should run it?","answer":"Claude Haiku 5.5","private":true}]}"#,
        );
        assert_eq!(agent_visible_body(&only_private), None);

        let mixed = msg(
            3,
            ANSWERS,
            r#"{"questions":[{"question":"Which should run it?","answer":"Haiku","private":true},{"question":"How often?","answer":"Daily"}]}"#,
        );
        let visible = agent_visible_body(&mixed).expect("public answer should remain");
        assert!(visible.contains("Daily"));
        assert!(!visible.to_lowercase().contains("haiku"));

        let regular = msg(4, USER, "Ship it.");
        assert_eq!(agent_visible_body(&regular).as_deref(), Some("Ship it."));
    }
}
