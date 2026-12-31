//! Umbratic's own skills and scheduled automations.

use std::path::PathBuf;
use std::sync::{Arc, Weak};
use std::time::Duration;

use serde_json::{json, Value};

use super::{chat_name, held, Answer, Context, Engine, Item, AUTOMATIONS_NAP, NEW_CHAT};
use crate::automations::{self, Schedule};
use crate::model::{Automation, Channel, ChannelKind, Message, MessageKind, Seat, SkillText, AUTOMATION, DEFAULT, LEAD, USER};
use crate::skills;
use crate::store::{random_id, Draft};
use crate::team;

/// How long the scheduler leaves an automation whose next time could not be saved.
const AUTOMATIONS_RETRY: Duration = Duration::from_secs(5);

fn automation_trigger_id(body: &str) -> Option<String> {
    serde_json::from_str::<Value>(body).ok().and_then(|v| v["id"].as_str().map(str::to_owned))
}

impl Engine {
    // ---- Skills

    pub(super) fn skills_folder(&self) -> PathBuf {
        skills::folder(&self.data_dir)
    }

    /// Tells every window what saved skills there are now.
    pub(super) fn skills_changed(&self) {
        self.emit("skills", &skills::list(&self.skills_folder()));
    }

    /// The lead keeps a skill, in place of the one of its name if there is one, and the channel shows a quiet line.
    pub(super) fn lead_saves_skill(&self, context: &Context, name: &str, description: &str, body: &str) -> Answer<String> {
        let saved = skills::save(&self.skills_folder(), name, description, body)?;
        self.skills_changed();
        self.say_lead(context, MessageKind::Skill, &saved.name, None);
        Ok(format!("Saved skill {}.", saved.name))
    }

    /// The skills a task's worker is given, by name, each once.
    pub(super) fn task_skills(&self, names: &[String]) -> Answer<Vec<SkillText>> {
        let folder = self.skills_folder();
        let mut out: Vec<SkillText> = Vec::new();
        for name in names.iter().map(|n| n.trim()).filter(|n| !n.is_empty()) {
            if !out.iter().any(|skill| skill.name == name) {
                out.push(skills::get(&folder, name)?);
            }
        }
        Ok(out)
    }

    // ---- Automations

    fn post_automation(&self, channel_id: &str, run_id: &str, kind: MessageKind, body: &str) -> Answer<Message> {
        let to = if kind == MessageKind::Automation { LEAD } else { USER };
        self.store.post(Draft {
            channel_id,
            run_id,
            from: AUTOMATION,
            to: vec![to.to_owned()],
            kind,
            main: true,
            body,
            images: Vec::new(),
            verdict: None,
            author: None,
            thread: None,
        })
    }

    /// Tells every window what automations there are now, and wakes the scheduler.
    pub(super) fn automations_changed(&self) {
        if let Ok(all) = self.store.automations() {
            self.emit("automations", &all);
        }
        self.automations_changed.notify_one();
    }

    /// Runs automations as they become due; a run missed while asleep or closed runs once on wake.
    pub(super) async fn keep_time(engine: Weak<Engine>) {
        let Some((changed, clock)) = engine.upgrade().map(|e| (e.automations_changed.clone(), e.clock.clone())) else { return };
        if let Some(engine) = engine.upgrade() {
            engine.ready().await;
        }
        loop {
            let next = {
                let Some(engine) = engine.upgrade() else { return };
                engine.run_due_automations();
                engine.store.automations().unwrap_or_default().iter().filter(|kept| !kept.paused).map(|kept| kept.next_run).min()
            };
            // One still due is one whose next time could not be saved, as on a full disk.
            let wait = next.map_or(AUTOMATIONS_NAP, |at| match u64::try_from(at - clock()) {
                Ok(left) if left > 0 => Duration::from_millis(left).min(AUTOMATIONS_NAP),
                _ => AUTOMATIONS_RETRY,
            });
            tokio::select! {
                _ = tokio::time::sleep(wait) => {}
                _ = changed.notified() => {}
            }
        }
    }

    /// Runs every automation that is due and not paused.
    pub(super) fn run_due_automations(self: &Arc<Self>) {
        let _one = held(&self.firing);
        let now = (self.clock)();
        let due = self.store.automations().unwrap_or_default().into_iter().filter(|kept| !kept.paused && kept.next_run <= now);
        for automation in due {
            let id = automation.id.clone();
            if let Err(error) = self.run_automation(automation, true) {
                crate::log_warn!("engine", "automation {id} could not run: {error}");
            }
        }
    }

    /// Whether `dm_id` is exclusively dedicated to `automation.id`.
    fn is_dedicated_automation_dm(&self, automation: &Automation, dm_id: &str) -> bool {
        let shared = self
            .store
            .automations()
            .ok()
            .is_some_and(|list| list.iter().any(|other| other.id != automation.id && other.last_channel_id.as_deref() == Some(dm_id)));
        if shared {
            return false;
        }
        let Ok(messages) = self.store.messages(dm_id) else { return false };
        let mut main = messages.iter().filter(|m| m.main);
        if let Some(first) = main.next() {
            if first.kind != MessageKind::Automation || automation_trigger_id(&first.body).as_deref() != Some(automation.id.as_str()) {
                return false;
            }
        }
        !main.any(|m| m.kind == MessageKind::Automation && automation_trigger_id(&m.body).filter(|id| !id.is_empty()).is_some_and(|id| id != automation.id))
    }

    /// Reuses this automation's dedicated direct chat when it still matches, or creates a fresh one.
    fn ensure_automation_dm(&self, automation: &Automation, project_id: &str, seat: &Seat, folder: Option<&str>) -> Answer<Channel> {
        if let Some(existing) = automation.last_channel_id.as_deref().and_then(|id| self.store.channel(id).ok()) {
            if existing.kind == ChannelKind::Dm
                && existing.project_id == project_id
                && Self::chats_with(&existing, seat.provider, &seat.model)
                && existing.folder.as_deref() == folder
                && self.is_dedicated_automation_dm(automation, &existing.id)
            {
                let mut kept_seat = existing.model.clone().unwrap_or_else(|| Seat {
                    provider: seat.provider,
                    model: seat.model.clone(),
                    effort: DEFAULT.to_owned(),
                    fast: false,
                });
                let before = kept_seat.clone();
                if !seat.effort.is_empty() {
                    kept_seat.effort = seat.effort.clone();
                }
                kept_seat.fast = seat.fast;
                if kept_seat != before {
                    self.store.set_channel_model(&existing.id, &kept_seat)?;
                }
                return self.single_channel(&existing.id);
            }
        }
        let effort = if !seat.effort.is_empty() {
            seat.effort.clone()
        } else {
            self.settings()?.efforts.get(&format!("{}/{}", seat.provider.as_str(), seat.model)).cloned().unwrap_or_else(|| DEFAULT.to_owned())
        };
        let dm_seat = Seat { provider: seat.provider, model: seat.model.clone(), effort, fast: seat.fast };
        let name = chat_name(&automation.title).unwrap_or_else(|| NEW_CHAT.to_owned());
        let created = self.store.add_automation_chat(project_id, &name, folder, &dm_seat)?;
        self.changed();
        self.single_channel(&created.id)
    }

    fn make_automation_files(&self, channel_id: &str) -> Answer<String> {
        let folder = self.store.automation_files(channel_id);
        std::fs::create_dir_all(&folder).map_err(|error| format!("Could not make a folder for the automation's files: {error}."))?;
        Ok(folder.display().to_string())
    }

    /// Deletes an automation and the skills it follows that no other automation uses.
    pub(super) fn delete_automation(&self, id: &str) -> Answer<Option<Vec<String>>> {
        let Ok(automation) = self.store.automation(id) else { return Ok(None) };
        self.store.remove_automation(id)?;
        self.automations_changed();
        let others = self.store.automations()?;
        if !others.iter().any(|other| other.channel_id == automation.channel_id) {
            let _ = std::fs::remove_dir(self.store.automation_files(&automation.channel_id));
        }
        let mut gone = Vec::new();
        for skill in automation.skills.iter().filter(|skill| !others.iter().any(|other| other.skills.contains(skill))) {
            if skills::remove(&self.skills_folder(), skill)? {
                gone.push(skill.clone());
            }
        }
        if !gone.is_empty() {
            self.skills_changed();
        }
        Ok(Some(gone))
    }

    /// Runs an automation on its schedule or on demand.
    pub(super) fn run_automation(self: &Arc<Self>, mut automation: Automation, scheduled: bool) -> Answer<()> {
        let now = (self.clock)();
        let once = matches!(automation.schedule, Schedule::Once { .. });
        if scheduled {
            match automations::next_run_after(&automation.schedule, now, Some(now)).filter(|_| !once) {
                Some(next) => automation.next_run = next,
                None => automation.paused = true,
            }
            self.store.put_automation(&automation)?;
        }
        let started = self.start_automation(&mut automation);
        if started.is_ok() && once {
            self.store.remove_automation(&automation.id)?;
        } else {
            if started.is_ok() {
                automation.last_run = Some(now);
            }
            self.store.put_automation(&automation)?;
        }
        if let (Err(error), true) = (&started, scheduled) {
            let after = if once { " It is paused." } else { "" };
            let body = format!("The automation '{}' could not start: {error}{after}", automation.title);
            if let Ok(message) = self.post_automation(&automation.channel_id, &random_id(8), MessageKind::Error, &body) {
                self.emit("message", &message);
                self.changed_channel(&automation.channel_id);
            }
        }
        self.automations_changed();
        started
    }

    fn start_automation(self: &Arc<Self>, automation: &mut Automation) -> Answer<()> {
        let stored = self.store.channel(&automation.channel_id)?;
        let (fallback_note, notice_line) = match &automation.model {
            Some(seat) => {
                let providers = held(&self.providers);
                let provider = providers.iter().find(|p| p.id == seat.provider);
                let available = providers.is_empty() || provider.is_some_and(|p| p.installed && p.connection.signed_in);
                if available {
                    (None, None)
                } else {
                    let label = provider.and_then(|p| p.models.iter().find(|m| m.id == seat.model).map(|m| m.label.as_str())).unwrap_or(&seat.model);
                    let reason = if provider.is_some_and(|p| !p.installed) { "isn't installed" } else { "isn't signed in" };
                    (
                        Some("The model chosen for this automation isn't available, so the team runs it.".to_owned()),
                        Some(format!("{label} {reason}, so the team ran this.")),
                    )
                }
            }
            None => (None, None),
        };
        let mut body_json = json!({"id": automation.id, "title": automation.title, "prompt": automation.prompt, "skills": automation.skills});
        if let Some(seat) = &automation.model {
            body_json["model"] = serde_json::to_value(seat).unwrap_or(Value::Null);
        }
        let body = body_json.to_string();

        if let Some(seat) = automation.model.clone().filter(|_| fallback_note.is_none()) {
            let dm = self.ensure_automation_dm(automation, &stored.project_id, &seat, stored.folder.as_deref())?;
            automation.last_channel_id = Some(dm.id.clone());
            match self.task_skills(&automation.skills) {
                Err(error) => {
                    if let Ok(message) = self.post_automation(&dm.id, &random_id(8), MessageKind::Error, &error) {
                        self.emit("message", &message);
                        self.changed_channel(&dm.id);
                    }
                }
                Ok(skills) => {
                    let keep = self.make_automation_files(&dm.id)?;
                    let prompt = team::automation_model_prompt(&automation.title, &stored.name, &automation.prompt, &skills, &keep);
                    self.send_automation_to_dm(&dm.id, &automation.title, &body, &prompt)?;
                }
            }
            return Ok(());
        }

        automation.last_channel_id = None;
        let prompt_text = fallback_note.map_or_else(|| automation.prompt.clone(), |note| format!("{note}\n\n{}", automation.prompt));
        let keep = self.make_automation_files(&stored.id)?;
        let item = Item::plain(team::from_automation(&automation.title, &stored.name, &prompt_text, &automation.skills, &keep), Vec::new(), true, None);
        let mut runs = held(&self.runs);
        let run_id = runs.get(&stored.id).map_or_else(|| random_id(8), |run| run.id.clone());
        let message = self.post_automation(&automation.channel_id, &run_id, MessageKind::Automation, &body)?;
        let notice = notice_line.and_then(|text| self.post_automation(&automation.channel_id, &run_id, MessageKind::Message, &text).ok());
        match runs.get_mut(&stored.id) {
            Some(run) => run.waiting.push(item),
            // A lead paused at a usage limit reads it when it goes on.
            None if stored.paused_until.is_some() => {
                let mut waiting = stored.paused_items.clone();
                waiting.push((item.text, true));
                self.store.set_channel_paused(&stored.id, stored.paused_until, &stored.paused_by, &waiting)?;
            }
            None => {
                let settings = self.settings()?;
                let folder = self.folder_of(&stored);
                if stored.folder.is_none() {
                    std::fs::create_dir_all(&folder).map_err(|error| format!("Could not make a scratch folder: {error}."))?;
                }
                self.start_run(&mut runs, self.context(stored, folder, &settings, run_id), vec![item]);
            }
        }
        drop(runs);
        self.emit("message", &message);
        if let Some(notice) = notice {
            self.emit("message", &notice);
        }
        self.changed_channel(&automation.channel_id);
        Ok(())
    }

    fn send_automation_to_dm(self: &Arc<Self>, dm_id: &str, title: &str, trigger_body: &str, prompt_text: &str) -> Answer<()> {
        let stored = self.store.channel(dm_id)?;
        let settings = self.settings()?;
        if stored.archived {
            self.store.set_archived(std::slice::from_ref(&stored.id), false)?;
            self.changed_channel(dm_id);
        }
        if self.store.newest(dm_id)? == 0 {
            let name = (stored.name == NEW_CHAT).then(|| chat_name(title)).flatten();
            self.store.begin_chat(dm_id, name.as_deref())?;
        }
        let folder = self.folder_of(&stored);
        if stored.folder.is_none() {
            std::fs::create_dir_all(&folder).map_err(|error| format!("Could not make a scratch folder: {error}."))?;
        }
        let mut runs = held(&self.runs);
        let run_id = runs.get(dm_id).map_or_else(|| random_id(8), |run| run.id.clone());
        let message = self.post_automation(dm_id, &run_id, MessageKind::Automation, trigger_body)?;
        match runs.get_mut(dm_id) {
            Some(run) => run.waiting.push(Item::plain(prompt_text.to_owned(), Vec::new(), true, Some(message.id.clone()))),
            None => {
                let mut items: Vec<Item> = stored.paused_items.iter().map(|(text, person)| Item::plain(text.clone(), Vec::new(), *person, None)).collect();
                if stored.paused_until.is_some() {
                    self.store.set_channel_paused(dm_id, None, &[], &[])?;
                }
                items.push(Item::plain(prompt_text.to_owned(), Vec::new(), true, None));
                self.start_run(&mut runs, self.context(stored, folder, &settings, run_id), items);
            }
        }
        drop(runs);
        self.emit("message", &message);
        self.changed_channel(dm_id);
        Ok(())
    }

    /// Keeps a new automation of a channel, its next run worked out from now.
    pub(super) fn add_automation(
        &self,
        channel_id: &str,
        (title, prompt): (&str, &str),
        schedule: Schedule,
        (skills, model): (Vec<String>, Option<Seat>),
    ) -> Answer<Automation> {
        if self.store.channel(channel_id)?.kind != ChannelKind::Channel {
            return Err("Only a channel's lead runs automations.".to_owned());
        }
        let (title, prompt) = automations::check_words(title, prompt)?;
        let schedule = schedule.checked()?;
        let now = (self.clock)();
        let next_run = automations::next_run(&schedule, now).ok_or_else(|| "That time has passed.".to_owned())?;
        let automation = Automation {
            id: random_id(4),
            channel_id: channel_id.to_owned(),
            title,
            prompt,
            schedule,
            skills,
            model,
            last_channel_id: None,
            next_run,
            last_run: None,
            paused: false,
            created_at: now,
        };
        self.store.put_automation(&automation)?;
        self.automations_changed();
        Ok(automation)
    }

    pub(super) fn lead_schedules(
        &self,
        context: &Context,
        words: (&str, &str),
        schedule: Value,
        (skills, model): (&[String], Option<Value>),
    ) -> Answer<String> {
        let schedule = automations::read(schedule)?;
        let model = model.map(automations::read_model).transpose()?.flatten();
        let skills: Vec<String> = self.task_skills(skills)?.into_iter().map(|s| s.name).collect();
        let automation = self.add_automation(&context.channel_id, words, schedule, (skills, model))?;
        let line = json!({"id": automation.id, "title": automation.title}).to_string();
        self.say_lead(context, MessageKind::Scheduled, &line, None);
        Ok(format!("Scheduled {}.", automations::line(&automation)))
    }

    pub(super) fn lead_unschedules(&self, context: &Context, id: &str) -> Answer<String> {
        let automation = self
            .store
            .automation(id)
            .ok()
            .filter(|kept| kept.channel_id == context.channel_id)
            .ok_or_else(|| format!("There is no automation {id} in this channel."))?;
        let skills = self.delete_automation(id)?.unwrap_or_default();
        let also = if skills.is_empty() { String::new() } else { format!(" and its skills {}", skills.join(", ")) };
        Ok(format!("Removed '{}'{also}.", automation.title))
    }

    pub(super) fn lead_lists_schedules(&self, context: &Context) -> Answer<String> {
        let lines: Vec<String> = self
            .store
            .automations()?
            .iter()
            .filter(|kept| kept.channel_id == context.channel_id)
            .map(|kept| format!("- {}", automations::line(kept)))
            .collect();
        Ok(if lines.is_empty() { "This channel has no automations.".to_owned() } else { lines.join("\n") })
    }

    pub(super) fn lead_schedule_models(&self) -> String {
        let mut lines = vec!["- Team (omit `model`)".to_owned()];
        for provider in held(&self.providers).iter().filter(|p| p.installed && p.connection.signed_in) {
            for model in &provider.models {
                lines.push(format!("- {} (provider: {}, model: {})", model.label, provider.id.as_str(), model.id));
            }
        }
        lines.join("\n")
    }
}
