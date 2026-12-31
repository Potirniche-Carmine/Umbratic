//! Tool-use approval prompts, "Always allow" rules, and answered question lines.

use std::collections::{HashMap, HashSet};

use serde_json::{json, Value};

use super::{held, Answer, Choice, Engine};
use crate::model::{Agent, Approval, AskApp, AskQuestion, Asking, MessageKind, Provider, ANSWERS};
use crate::providers;
use crate::store::{random_id, Draft};

/// What an agent's CLI asks, as the person is shown it.
pub(super) fn asking(agent: &str, asked: &providers::Asked) -> Asking {
    let (tool, detail) = (providers::visible(&asked.tool), providers::visible(&asked.detail));
    let app =
        asked.app.clone().map(|app| AskApp { name: providers::visible(&app.name), icon: app.icon, command: app.command.map(|line| providers::visible(&line)) });
    let always = asked.always.as_ref().map(|rule| providers::visible(&rule.label()));
    Asking { id: asked.id.clone(), agent: agent.to_owned(), tool, detail, questions: asked.questions.clone(), app, always }
}

/// The quiet line that keeps the person's answers to an agent's questions in the chat (`ANSWERS`).
/// Questions whose choices match signed-in model labels are marked `private: true` so handoffs never leak model names.
pub(super) fn answered_line(questions: &[AskQuestion], answers: &HashMap<String, String>, providers: &[Provider]) -> Option<String> {
    let answered: Vec<Value> = questions
        .iter()
        .filter_map(|question| {
            let answer = answers.get(&question.question).map(String::as_str).map(str::trim).filter(|a| !a.is_empty())?;
            let mut item = json!({"question": question.question, "answer": answer});
            if is_model_choice_question(question, answer, providers) {
                item["private"] = Value::Bool(true);
            }
            Some(item)
        })
        .collect();
    (!answered.is_empty()).then(|| json!({"questions": answered}).to_string())
}

fn is_team_option(label: &str) -> bool {
    let lower = label.trim().to_lowercase();
    lower == "team" || lower.strip_prefix("team").is_some_and(|rest| rest.starts_with(|c: char| !c.is_alphanumeric()))
}

fn is_model_choice_question(question: &AskQuestion, answer: &str, providers: &[Provider]) -> bool {
    if !question.options.iter().any(|opt| is_team_option(&opt.label)) {
        return false;
    }
    let names_model = |text: &str| {
        let lower = text.trim().to_lowercase();
        !lower.is_empty()
            && providers.iter().any(|provider| {
                let agent = provider.agent.to_lowercase();
                let id = provider.id.as_str().to_lowercase();
                (!agent.is_empty() && lower.contains(&agent))
                    || lower.split(|c: char| !c.is_alphanumeric()).any(|word| word == id)
                    || provider.models.iter().any(|model| {
                        let label = model.label.trim().to_lowercase();
                        let model_id = model.id.trim().to_lowercase();
                        (!label.is_empty() && lower.contains(&label)) || (!model_id.is_empty() && model_id != "default" && lower.contains(&model_id))
                    })
            })
    };
    question.options.iter().any(|opt| names_model(&opt.label)) || names_model(answer)
}

impl Engine {
    pub(super) fn rule_matches(&self, rule: &providers::AllowRule, project_id: Option<&str>) -> bool {
        let wanted = if rule.project {
            let Some(pid) = project_id else { return false };
            Some(pid)
        } else {
            None
        };
        held(&self.approvals).iter().any(|kept| kept.kind == rule.kind && kept.key == rule.key && kept.project_id.as_deref() == wanted)
    }

    fn remember_approval(&self, rule: &providers::AllowRule, project_id: Option<&str>) -> Answer<()> {
        let stored_project = if rule.project { Some(project_id.ok_or_else(|| "That project no longer exists.".to_owned())?) } else { None };
        let all = self.store.add_approval(&rule.kind, &rule.key, stored_project, &rule.name, rule.detail.as_deref(), rule.icon.as_deref())?;
        *held(&self.approvals) = all;
        self.emit("approvals", &Value::Null);
        Ok(())
    }

    pub(super) fn approvals_list(&self) -> Answer<Vec<Approval>> {
        let projects: HashMap<String, String> = self.store.projects()?.into_iter().map(|p| (p.id, p.name)).collect();
        Ok(held(&self.approvals)
            .iter()
            .map(|row| Approval {
                id: row.id.clone(),
                kind: row.kind.clone(),
                name: providers::visible(&row.name),
                detail: row.detail.as_deref().map(providers::visible),
                icon: row.icon.clone(),
                project: row.project_id.as_deref().and_then(|pid| projects.get(pid).cloned()),
            })
            .collect())
    }

    pub(super) fn remove_approval(&self, id: &str) -> Answer<Vec<Approval>> {
        if self.store.remove_approval(id)? {
            held(&self.approvals).retain(|row| row.id != id);
            self.emit("approvals", &Value::Null);
        }
        self.approvals_list()
    }

    /// A CLI asks the person whether it may use a tool, or questions of its own: shown over the message box until
    /// answered.
    pub(super) fn asks_person(&self, channel_id: &str, agent: &Agent, asked: providers::Asked) {
        self.asks_person_named(channel_id, &agent.handle, &agent.name, asked);
    }

    pub(super) fn asks_person_named(&self, channel_id: &str, handle: &str, agent_name: &str, asked: providers::Asked) {
        if let Some(rule) = asked.always.as_ref() {
            let project_id = rule.project.then(|| self.store.channel(channel_id).ok().map(|ch| ch.project_id)).flatten();
            if self.rule_matches(rule, project_id.as_deref()) {
                asked.answer(true, None);
                return;
            }
        }
        held(&self.asks).entry(channel_id.to_owned()).or_default().push((handle.to_owned(), agent_name.to_owned(), asked));
        self.changed_channel(channel_id);
    }

    /// What an agent's CLI asked is over, unanswered: the question of `id`, or with none all of the agent's.
    pub(super) fn unasked(&self, channel_id: &str, handle: &str, id: Option<&str>) {
        let gone = {
            let mut asks = held(&self.asks);
            let Some(of_channel) = asks.get_mut(channel_id) else { return };
            let before = of_channel.len();
            of_channel.retain(|(asker, _, asked)| asker != handle || id.is_some_and(|id| asked.id != id));
            let gone = of_channel.len() < before;
            if of_channel.is_empty() {
                asks.remove(channel_id);
            }
            gone
        };
        if gone {
            self.changed_channel(channel_id);
        }
    }

    /// The person's answer to what a CLI asked, with what they chose for its questions.
    pub(super) fn allow(&self, channel_id: &str, id: &str, choice: Choice, answers: Option<&HashMap<String, String>>) -> Answer<()> {
        let asked = {
            let mut asks = held(&self.asks);
            let Some(of_channel) = asks.get_mut(channel_id) else { return Ok(()) };
            let asked = of_channel.iter().position(|(_, _, asked)| asked.id == id).map(|at| of_channel.remove(at));
            if of_channel.is_empty() {
                asks.remove(channel_id);
            }
            asked
        };
        let Some((handle, _, asked)) = asked else { return Ok(()) };

        let mut keep_error: Option<String> = None;
        let mut twins: Vec<(String, providers::Asked)> = Vec::new();
        let allow = !matches!(choice, Choice::Deny);
        if matches!(choice, Choice::Always) {
            if let Some(rule) = asked.always.clone() {
                let project_id = rule.project.then(|| self.store.channel(channel_id).ok().map(|ch| ch.project_id)).flatten();
                match self.remember_approval(&rule, project_id.as_deref()) {
                    Ok(()) => twins = self.drain_matching_asks(&rule, project_id.as_deref()),
                    Err(error) => keep_error = Some(error),
                }
            }
        }

        let answered = answers.filter(|_| allow).and_then(|answers| answered_line(asked.questions.as_deref()?, answers, &held(&self.providers)));
        if asked.answer(allow, answers) {
            if let Some(body) = answered {
                let run_id = held(&self.runs).get(channel_id).map_or_else(|| random_id(8), |run| run.id.clone());
                let draft = Draft {
                    channel_id,
                    run_id: &run_id,
                    from: ANSWERS,
                    to: vec![handle],
                    kind: MessageKind::Message,
                    main: true,
                    body: &body,
                    images: Vec::new(),
                    verdict: None,
                    author: None,
                    thread: None,
                };
                if let Ok(message) = self.store.post(draft) {
                    self.emit("message", &message);
                }
            }
        }
        self.changed_channel(channel_id);
        let mut twin_channels = HashSet::new();
        for (other_ch, twin) in twins {
            twin.answer(true, None);
            if other_ch != channel_id {
                twin_channels.insert(other_ch);
            }
        }
        for other_ch in twin_channels {
            self.changed_channel(&other_ch);
        }
        keep_error.map_or(Ok(()), Err)
    }

    fn drain_matching_asks(&self, rule: &providers::AllowRule, project_id: Option<&str>) -> Vec<(String, providers::Asked)> {
        let channel_projects: HashMap<String, String> =
            if rule.project { self.store.channels().unwrap_or_default().into_iter().map(|ch| (ch.id, ch.project_id)).collect() } else { HashMap::new() };
        let mut twins = Vec::new();
        let mut asks = held(&self.asks);
        asks.retain(|other_ch, queue| {
            if rule.project && channel_projects.get(other_ch).map(String::as_str) != project_id {
                return true;
            }
            let mut idx = 0;
            while idx < queue.len() {
                let matches = queue[idx].2.always.as_ref().is_some_and(|o| o.kind == rule.kind && o.key == rule.key && o.project == rule.project);
                if matches {
                    twins.push((other_ch.clone(), queue.remove(idx).2));
                } else {
                    idx += 1;
                }
            }
            !queue.is_empty()
        });
        twins
    }
}
