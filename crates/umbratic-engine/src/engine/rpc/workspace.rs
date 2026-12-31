//! What the engine keeps for the person: projects, automations, settings, the default team, and this Umbratic itself.

use std::sync::Arc;

use serde::Deserialize;
use serde_json::{json, Map, Value};

use super::super::{browse, held, Answer, BoardResult, Engine, BOARD_KEEPS, BOARD_MOST, MOST_NOTES, SETTINGS};
use super::super::{distinct_extra_folders, folder_at, named, random_id};
use super::{reply, said, Reply};
use crate::automations::{self, Schedule};
use crate::model::{Automation, Environment, Project, Settings, TeamSetup};

/// Requests that stand alone, by their whole name.
#[derive(Deserialize)]
#[serde(tag = "verb", content = "params", rename_all = "camelCase", rename_all_fields = "camelCase")]
pub(super) enum Alone {
    Snapshot {
        fast: Option<bool>,
    },
    Board {},
    Browse {
        path: Option<String>,
        files: Option<bool>,
    },
    Steps {
        channel_id: String,
        run_id: String,
        handle: String,
        limit: Option<usize>,
        before_id: Option<i64>,
    },
    Send(super::chats::Said),
    #[serde(rename = "send.now")]
    SendNow {
        channel_id: String,
    },
    #[serde(rename = "send.cancel")]
    SendCancel {
        channel_id: String,
        message_id: Option<String>,
    },
    Stop {
        channel_id: String,
        task_id: Option<String>,
    },
    #[serde(rename = "settings.set")]
    SetSettings(Map<String, Value>),
    #[serde(rename = "team.set")]
    SetTeam(TeamChange),
    #[serde(rename = "images.read")]
    ReadImage {
        path: String,
        max_px: Option<u32>,
    },
    #[serde(rename = "computer.list")]
    Computers {},
    #[serde(rename = "app.reset")]
    Reset {},
    #[serde(rename = "logs.read")]
    ReadLogs {},
    #[serde(rename = "feedback.send")]
    SendFeedback {
        kind: String,
        message: String,
        logs: Option<bool>,
    },
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct NewProject {
    name: String,
    folder: Option<String>,
    #[serde(default)]
    extra_folders: Vec<String>,
    seed: Option<String>,
    picture: Option<String>,
}

/// What is left out stays; null takes a folder or a picture away.
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct ProjectChange {
    id: String,
    name: Option<String>,
    #[serde(default, deserialize_with = "said")]
    folder: Option<Option<String>>,
    extra_folders: Option<Vec<String>>,
    seed: Option<String>,
    #[serde(default, deserialize_with = "said")]
    picture: Option<Option<String>>,
    notes: Option<String>,
}

#[derive(Deserialize)]
#[serde(tag = "verb", content = "params", rename_all = "camelCase", rename_all_fields = "camelCase")]
pub(super) enum Projects {
    Create(NewProject),
    Update(ProjectChange),
    ReadPicture { path: String },
    Remove { id: String },
    Reorder { ids: Vec<String> },
}

/// `schedule` and `model` are read by `automations.rs`, as what an agent writes for them is.
#[derive(Deserialize)]
pub(super) struct AutomationChange {
    id: String,
    title: Option<String>,
    prompt: Option<String>,
    schedule: Option<Value>,
    #[serde(default, deserialize_with = "said")]
    model: Option<Value>,
    paused: Option<bool>,
}

#[derive(Deserialize)]
#[serde(tag = "verb", content = "params", rename_all = "camelCase", rename_all_fields = "camelCase")]
pub(super) enum Automations {
    List {},
    Set(AutomationChange),
    Remove { id: String },
    Run { id: String },
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct TeamChange {
    channel_id: Option<String>,
    #[serde(flatten)]
    setup: TeamSetup,
}

#[derive(Deserialize)]
#[serde(tag = "verb", content = "params", rename_all = "camelCase", rename_all_fields = "camelCase")]
pub(super) enum Approvals {
    List {},
    Remove { id: String },
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) enum UpdateStep {
    Check,
    Prepare,
    Restart,
    Open,
}

/// The window on this computer says where its updater stands; a paired computer reads it and asks it to act.
#[derive(Deserialize)]
#[serde(tag = "verb", content = "params", rename_all = "camelCase", rename_all_fields = "camelCase")]
pub(super) enum Updates {
    Report { state: Option<Value> },
    Get {},
    Ask { r#do: UpdateStep },
}

/// The other computers this one reaches, over SSH through a tunnel for the window here.
#[derive(Deserialize)]
#[serde(tag = "verb", content = "params", rename_all = "camelCase", rename_all_fields = "camelCase")]
pub(super) enum Environments {
    List {},
    Connect {
        id: String,
    },
    ServerUpdate {
        id: String,
    },
    Disconnect {
        id: String,
    },
    Resolve {
        host: String,
    },
    /// What the person answered a question `ssh` asked (`serverprompt`); null for Cancel. `remember` keeps a password
    /// or passphrase in the system's store of passwords.
    Answer {
        id: String,
        answer: Option<String>,
        remember: Option<bool>,
    },
}

impl Engine {
    pub(super) async fn answer_alone(self: &Arc<Self>, request: Alone) -> Reply {
        match request {
            Alone::Snapshot { fast } => {
                if fast != Some(true) {
                    self.ready().await;
                }
                self.reading(|engine| engine.snapshot()).await
            }
            Alone::Board {} => {
                self.reading(|engine| Ok(BoardResult { tasks: engine.store.board_tasks_view(crate::store::now() - BOARD_KEEPS, BOARD_MOST)? })).await
            }
            Alone::Browse { path, files } => self.reading(move |_| browse(path.as_deref(), files == Some(true))).await,
            Alone::Steps { channel_id, run_id, handle, limit, before_id } => {
                self.flush_steps().await;
                self.reading(move |engine| engine.store.steps_page(&channel_id, &run_id, &handle, limit, before_id)).await
            }
            Alone::Send(said) => {
                self.ready().await;
                reply(self.send(&said.channel_id, (&said.body, &said.images.unwrap_or_default()), said.thread_id.as_deref(), said.queue)?)
            }
            Alone::Stop { channel_id, task_id } => {
                self.ready().await;
                reply(self.stop_asked(&channel_id, task_id.as_deref()).await?)
            }
            Alone::SendNow { channel_id } => {
                self.ready().await;
                reply(self.send_now(&channel_id)?)
            }
            Alone::SendCancel { channel_id, message_id } => {
                self.ready().await;
                reply(self.cancel_queued(&channel_id, message_id.as_deref())?)
            }
            Alone::SetSettings(changes) => self.reading(move |engine| engine.set_settings(changes)).await,
            Alone::SetTeam(TeamChange { channel_id, setup }) => {
                // The seats left open are filled from the CLIs that are there.
                self.ready().await;
                self.reading(move |engine| engine.set_team(channel_id.as_deref(), &setup)).await
            }
            Alone::ReadImage { path, max_px } => self.reading(move |engine| engine.store.read_image_resized(&path, max_px.filter(|&px| px > 0))).await,
            Alone::Computers {} => reply(self.computers.list()),
            Alone::Reset {} => reply(self.reset_all(self.ready().await).await?),
            Alone::ReadLogs {} => {
                self.reading(|engine| {
                    let folder = crate::logging::folder(&engine.data_dir);
                    Ok(json!({"path": folder.to_string_lossy(), "text": crate::logging::tail(&folder, 512 * 1024)}))
                })
                .await
            }
            Alone::SendFeedback { kind, message, logs } => reply(crate::feedback::send(&self.data_dir, &kind, &message, logs == Some(true)).await?),
        }
    }

    pub(super) async fn answer_projects(self: &Arc<Self>, request: Projects) -> Reply {
        match request {
            Projects::Create(new) => {
                self.ready().await;
                reply(self.create_project(new)?)
            }
            Projects::Update(change) => {
                self.ready().await;
                reply(self.update_project(change)?)
            }
            Projects::ReadPicture { path } => self.reading(move |engine| engine.store.preview_project_picture(&path)).await,
            Projects::Remove { id } => reply(self.remove_project(&id, self.ready().await).await?),
            Projects::Reorder { ids } => {
                self.reading(move |engine| {
                    engine.store.reorder_projects(&ids)?;
                    engine.changed();
                    Ok(())
                })
                .await
            }
        }
    }

    /// Creates a project, copying its picture file if one is given.
    fn create_project(&self, new: NewProject) -> Answer<Project> {
        let name = named(&new.name, "project")?;
        let folder = new.folder.as_deref().map(folder_at).transpose()?;
        let extra = distinct_extra_folders(folder.as_deref(), &new.extra_folders)?;
        let seed = new.seed.map(|seed| seed.trim().to_owned()).filter(|seed| !seed.is_empty()).unwrap_or_else(|| random_id(8));
        let picture = new.picture.filter(|path| !path.trim().is_empty());
        let stored = self.store.add_project(&name, folder.as_deref(), &extra, &seed, picture.as_deref())?;
        self.changed();
        Ok(Project::from(&stored))
    }

    fn update_project(&self, change: ProjectChange) -> Answer<Project> {
        let kept = self.store.project(&change.id)?;
        let name = change.name.map_or(Ok(kept.name), |name| named(&name, "project"))?;
        let folder = match change.folder {
            Some(folder) => folder.as_deref().map(folder_at).transpose()?,
            None => kept.folder,
        };
        let extra = match change.extra_folders {
            Some(extra) => distinct_extra_folders(folder.as_deref(), &extra)?,
            None => kept.extra_folders.into_iter().filter(|extra| Some(extra) != folder.as_ref()).collect(),
        };
        if change.notes.as_ref().is_some_and(|notes| notes.chars().count() > MOST_NOTES) {
            return Err(format!("Notes can be at most {MOST_NOTES} characters."));
        }
        if change.seed.as_ref().is_some_and(|seed| seed.trim().is_empty()) {
            return Err("A project's picture needs a seed.".to_owned());
        }
        let seed = change.seed.map_or(kept.seed, |seed| seed.trim().to_owned());
        let asked = change.picture.map(|picture| picture.filter(|path| !path.trim().is_empty())).filter(|asked| *asked != kept.picture);
        let picture = match &asked {
            Some(Some(path)) => Some(self.store.save_project_picture(&change.id, path)?),
            Some(None) => None,
            None => kept.picture.clone(),
        };
        let updated = self.store.update_project(&change.id, &name, folder.as_deref(), &extra, &seed, picture.as_deref(), change.notes.as_deref());
        // Of the two pictures, the one the project does not have now goes.
        let unused = if updated.is_ok() { kept.picture } else { picture };
        if let (Some(_), Some(unused)) = (asked, unused) {
            self.store.remove_project_picture(&unused);
        }
        let updated = Project::from(&updated?);
        self.changed();
        Ok(updated)
    }

    pub(super) async fn answer_automations(self: &Arc<Self>, request: Automations) -> Reply {
        if let Automations::List {} = request {
            return self.reading(|engine| engine.store.automations()).await;
        }
        self.ready().await;
        match request {
            Automations::List {} => self.reading(|engine| engine.store.automations()).await,
            Automations::Set(change) => reply(self.set_automation(change)?),
            Automations::Remove { id } => {
                self.delete_automation(&id)?.ok_or_else(|| format!("There is no automation {id}."))?;
                reply(())
            }
            Automations::Run { id } => {
                let automation = self.store.automation(&id)?;
                let _one = held(&self.firing);
                reply(self.run_automation(automation, false)?)
            }
        }
    }

    /// The person pauses, resumes or edits an automation. A new schedule, or one resumed, runs next from now.
    fn set_automation(&self, change: AutomationChange) -> Answer<Automation> {
        let mut automation = self.store.automation(&change.id)?;
        let (title, prompt) = (change.title.as_ref().unwrap_or(&automation.title), change.prompt.as_ref().unwrap_or(&automation.prompt));
        (automation.title, automation.prompt) = automations::check_words(title, prompt)?;
        if let Some(model) = change.model {
            automation.model = automations::read_model(model)?;
        }
        let schedule = change.schedule.map(automations::read).transpose()?.filter(|schedule| *schedule != automation.schedule);
        let resumed = automation.paused && change.paused == Some(false);
        automation.paused = change.paused.unwrap_or(automation.paused);
        let rescheduled = schedule.is_some();
        automation.schedule = schedule.unwrap_or(automation.schedule);
        if rescheduled || resumed {
            let now = (self.clock)();
            automation.next_run = match automation.schedule {
                // A one-time run resumed after its time runs now.
                Schedule::Once { at, until } if !rescheduled && until.is_none_or(|end| end <= now) => at,
                Schedule::Once { .. } | Schedule::Daily { .. } | Schedule::Weekly { .. } | Schedule::Every { .. } => {
                    automations::next_run_after(&automation.schedule, now, automation.last_run).ok_or("That time has passed.")?
                }
            };
        }
        self.store.put_automation(&automation)?;
        self.automations_changed();
        Ok(automation)
    }

    /// Changes the settings the interface names and leaves the others as they are.
    fn set_settings(self: &Arc<Self>, changes: Map<String, Value>) -> Answer<Settings> {
        let before = self.settings()?;
        let mut merged = serde_json::to_value(&before).map_err(|error| error.to_string())?;
        for (name, value) in changes {
            match (merged.get_mut(&name), value) {
                // Access is set for one CLI at a time.
                (Some(Value::Object(kept)), Value::Object(each)) if name == "browser" || name == "computer" => kept.extend(each),
                (Some(kept), value) => *kept = value,
                // A newer interface may name a setting this engine has not.
                (None, _) => {}
            }
        }
        let settings: Settings = serde_json::from_value(merged).map_err(|_| "Those settings cannot be kept.".to_owned())?;
        settings.check()?;
        self.store.set_settings(SETTINGS, &settings)?;
        self.emit("settings", &settings);
        if settings.browser.chosen != before.browser.chosen {
            // The browser in effect is in the snapshot.
            self.changed();
        }
        if self.local.configure(&settings.local_models) {
            // What each model needs follows its settings at once; its server takes them as it next starts.
            self.local_changed(true);
        }
        Ok(settings)
    }

    pub(super) fn answer_approvals(&self, request: Approvals) -> Reply {
        match request {
            Approvals::List {} => reply(self.approvals_list()?),
            Approvals::Remove { id } => reply(self.remove_approval(&id)?),
        }
    }

    pub(super) fn answer_updates(&self, request: Updates) -> Reply {
        match request {
            Updates::Report { state } => {
                self.emit("updatestate", &state);
                *held(&self.app_update) = state;
            }
            Updates::Get {} => return reply(held(&self.app_update).as_ref()),
            Updates::Ask { r#do: step } => {
                if held(&self.app_update).is_none() {
                    return Err("Open Umbratic on that computer to update it from here.".to_owned());
                }
                let step = match step {
                    UpdateStep::Check => "check",
                    UpdateStep::Prepare => "prepare",
                    UpdateStep::Restart => "restart",
                    UpdateStep::Open => "open",
                };
                self.emit("updateasked", &json!({"do": step}));
            }
        }
        reply(json!({}))
    }

    fn environment(&self, id: &str) -> Answer<Environment> {
        self.environments.list().into_iter().find(|kept| kept.id == id).ok_or_else(|| "That computer is not here anymore.".to_owned())
    }

    /// Changes the other computers this one reaches, and tells the windows on this computer the list as it is after.
    pub(in crate::engine) fn change_environments(&self, method: &str, params: &Value) -> Answer<Vec<Environment>> {
        if let ("environments.remove", Some(id)) = (method, params["id"].as_str()) {
            self.servers.forget(id);
        }
        let list = self.environments.call(method, params)?;
        self.emit("environments", &list);
        Ok(list)
    }

    pub(super) async fn answer_environments(self: &Arc<Self>, request: Environments) -> Reply {
        match request {
            Environments::List {} => reply(self.environments.list()),
            Environments::Connect { id } => reply(self.servers.open(&self.environment(&id)?).await?),
            Environments::ServerUpdate { id } => reply(self.servers.update(&self.environment(&id)?).await?),
            Environments::Disconnect { id } => {
                self.servers.close(&id);
                reply(json!({}))
            }
            Environments::Resolve { host } => reply(json!({"ip": self.environments.resolve_host(&host).await})),
            Environments::Answer { id, answer, remember } => reply(json!({"waiting": self.servers.answer(&id, answer, remember == Some(true))})),
        }
    }
}
