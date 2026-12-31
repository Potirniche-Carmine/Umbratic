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
    if trimmed.chars().count() <= max_chars {
        return trimmed.to_owned();
    }
    format!("{}…", trimmed.chars().take(max_chars.saturating_sub(1)).collect::<String>())
}

fn clip_head_tail(text: &str, max_chars: usize) -> String {
    let trimmed = text.trim();
    let count = trimmed.chars().count();
    if max_chars == 0 || count <= max_chars {
        return trimmed.to_owned();
    }
    if max_chars < 24 {
        return clip_head(trimmed, max_chars);
    }
    let avail = max_chars.saturating_sub(3);
    let head_len = (avail * 65) / 100;
    let tail_len = avail.saturating_sub(head_len);
    let head: String = trimmed.chars().take(head_len).collect();
    let tail: String = trimmed.chars().skip(count.saturating_sub(tail_len)).collect();
    format!("{head}\n…\n{tail}")
}

fn collapse_long_code_fences(text: &str) -> String {
    let (mut out, mut in_fence, mut buf) = (Vec::new(), false, Vec::new());
    let flush = |out: &mut Vec<String>, buf: &mut Vec<&str>| {
        if buf.len() > MAX_CODE_FENCE_LINES {
            out.push("[code omitted]".to_owned());
        } else {
            out.extend(buf.iter().map(|s| (*s).to_owned()));
        }
        buf.clear();
    };
    for line in text.lines() {
        if line.trim_start().starts_with("```") {
            if in_fence {
                flush(&mut out, &mut buf);
            }
            in_fence = !in_fence;
            out.push(line.to_owned());
        } else if in_fence {
            buf.push(line);
        } else {
            out.push(line.to_owned());
        }
    }
    if in_fence {
        flush(&mut out, &mut buf);
    }
    out.join("\n")
}

pub fn is_agent_hidden(msg: &Message) -> bool {
    msg.from == AUTOMATION && msg.kind == MessageKind::Message && msg.author.is_none()
}

pub fn public_answers_json(body: &str) -> Option<String> {
    let answered: serde_json::Value = serde_json::from_str(body).ok()?;
    let public: Vec<_> = answered["questions"].as_array()?.iter().filter(|i| i["private"].as_bool() != Some(true)).cloned().collect();
    (!public.is_empty()).then(|| serde_json::json!({"questions": public}).to_string())
}

pub fn agent_visible_body(msg: &Message) -> Option<String> {
    if is_agent_hidden(msg) {
        None
    } else if msg.from == ANSWERS {
        public_answers_json(&msg.body)
    } else {
        Some(msg.body.clone())
    }
}

fn format_messages_section(messages: &[Message]) -> Vec<String> {
    let tail_start = messages.len().saturating_sub(MAX_RECENT_MESSAGES);
    let first_goal = (tail_start > 0).then(|| messages[..tail_start].iter().find(|m| m.from == USER && !m.body.trim().is_empty())).flatten();
    first_goal
        .into_iter()
        .chain(messages[tail_start..].iter().filter(|m| !m.body.trim().is_empty()))
        .filter_map(|msg| {
            if msg.kind == MessageKind::Skill {
                return Some(format!("- Saved skill {}", msg.body.trim()));
            }
            if msg.kind == MessageKind::Scheduled {
                let made: serde_json::Value = serde_json::from_str(&msg.body).unwrap_or_default();
                return Some(format!("- Scheduled '{}'", made["title"].as_str().unwrap_or_default()));
            }
            if msg.from == ANSWERS {
                let answered: serde_json::Value = serde_json::from_str(&public_answers_json(&msg.body)?).unwrap_or_default();
                let each: Vec<String> = answered["questions"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .map(|i| format!("{} {}", i["question"].as_str().unwrap_or_default(), i["answer"].as_str().unwrap_or_default()))
                    .collect();
                return (!each.is_empty()).then(|| format!("- User answered: {}", clip_head_tail(&each.join(" "), MAX_MESSAGE_EXCERPT_CHARS)));
            }
            if msg.kind == MessageKind::Automation {
                let ran: serde_json::Value = serde_json::from_str(&msg.body).unwrap_or_default();
                return Some(format!(
                    "- Automation '{}': {}",
                    ran["title"].as_str().unwrap_or_default(),
                    clip_head_tail(ran["prompt"].as_str().unwrap_or_default(), MAX_MESSAGE_EXCERPT_CHARS)
                ));
            }
            if is_agent_hidden(msg) {
                return None;
            }
            let speaker = if msg.from == USER {
                "User"
            } else if msg.kind == MessageKind::Error {
                "Error"
            } else {
                "Assistant"
            };
            let excerpt = clip_head_tail(&collapse_long_code_fences(&msg.body), MAX_MESSAGE_EXCERPT_CHARS);
            (!excerpt.is_empty()).then(|| format!("- {speaker}: {excerpt}"))
        })
        .collect()
}

pub fn build_bounded_handoff(prior_summary: Option<&str>, messages: &[Message], diff_stat: Option<&str>) -> String {
    let sections = [
        ("Earlier summary", prior_summary.map(|t| clip_head_tail(t, MAX_PRIOR_SUMMARY_CHARS)).unwrap_or_default()),
        ("Workspace diff stat", diff_stat.map(|t| clip_head(t, MAX_DIFF_STAT_CHARS)).unwrap_or_default()),
        ("Recent turns", format_messages_section(messages).join("\n")),
    ];
    let body = sections.into_iter().filter(|(_, c)| !c.trim().is_empty()).map(|(h, c)| format!("{h}:\n{}", c.trim())).collect::<Vec<_>>().join("\n\n");
    clip_head(&body, MAX_HANDOFF_CHARS)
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
        let handoff = build_bounded_handoff(None, &[msg(1, USER, "Check the build"), notice, msg(3, "lead", "The build passed.")], None);
        assert!(handoff.contains("Check the build") && handoff.contains("The build passed."));
        for forbidden in ["gpt", "codex", "claude", "isn't signed in", "so the team ran this"] {
            assert!(!handoff.to_lowercase().contains(forbidden), "`{forbidden}` leaked:\n{handoff}");
        }
    }

    #[test]
    fn bounded_handoff_skips_private_answers_and_keeps_regular_answers() {
        let private_answer = msg(2, ANSWERS, r#"{"questions":[{"question":"Which should run it?","answer":"Claude Haiku 5.5","private":true}]}"#);
        let mixed_answer = msg(
            3,
            ANSWERS,
            r#"{"questions":[{"question":"Which should run it?","answer":"GPT-5","private":true},{"question":"How often?","answer":"Daily at 9am"}]}"#,
        );
        let handoff = build_bounded_handoff(None, &[msg(1, USER, "Schedule a digest"), private_answer, mixed_answer, msg(4, "lead", "Done.")], None);
        assert!(handoff.contains("How often? Daily at 9am"));
        for forbidden in ["claude", "haiku", "gpt-5", "which should run it"] {
            assert!(!handoff.to_lowercase().contains(forbidden), "`{forbidden}` leaked:\n{handoff}");
        }
    }

    #[test]
    fn agent_visible_body_hides_fallback_notices_and_private_answers() {
        let notice = msg(1, AUTOMATION, "GPT Missing isn't signed in, so the team ran this.");
        assert_eq!(agent_visible_body(&notice), None);
        let only_private = msg(2, ANSWERS, r#"{"questions":[{"question":"Which should run it?","answer":"Claude Haiku 5.5","private":true}]}"#);
        assert_eq!(agent_visible_body(&only_private), None);
        let mixed = msg(
            3,
            ANSWERS,
            r#"{"questions":[{"question":"Which should run it?","answer":"Haiku","private":true},{"question":"How often?","answer":"Daily"}]}"#,
        );
        let visible = agent_visible_body(&mixed).expect("public answer should remain");
        assert!(visible.contains("Daily") && !visible.to_lowercase().contains("haiku"));
        assert_eq!(agent_visible_body(&msg(4, USER, "Ship it.")).as_deref(), Some("Ship it."));
    }
}
