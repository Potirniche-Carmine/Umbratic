//! Chats: a project's channels and direct chats, what is said in them, and their tasks.

use std::collections::HashMap;
use std::sync::atomic::Ordering;
use std::sync::Arc;

use serde::Deserialize;

use super::super::{
    distinct_extra_folders, folder_at, held, named, Answer, Choice, EarlierMessagesResult, Engine, Item, OpenChannelResult, CURRENT, NEW_CHAT, SETTINGS,
    STILL_BUSY,
};
use super::{reply, Reply};
use crate::model::{Channel, ChannelKind, ImageAttachment, LandingAction, ProviderId, Seat, DEFAULT};
use crate::store::{SnapshotData, StoredChannel};
use crate::team;

/// How many messages one request reads at most.
const MOST_MESSAGES: usize = 2000;
/// The longest unsent message kept, in bytes; of a longer one its first `KEPT_DRAFT` characters are.
const MOST_DRAFT: usize = 262_144;
const KEPT_DRAFT: usize = 65_536;

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct Opening {
    id: String,
    include_last: Option<bool>,
    set_current: Option<bool>,
    after_seq: Option<i64>,
    limit: Option<usize>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct Folders {
    id: String,
    folder: Option<String>,
    extra_folders: Option<Vec<String>>,
}

#[derive(Deserialize)]
#[serde(tag = "verb", content = "params", rename_all = "camelCase", rename_all_fields = "camelCase")]
pub(super) enum Channels {
    Create { project_id: String },
    Open(Opening),
    Earlier { id: String, before_seq: i64, limit: Option<usize> },
    Read { id: String },
    Rename { id: String, name: String },
    Remove { id: String },
    SetFolder(Folders),
    SetDraft { id: String, body: String },
    SetDraftImages { id: String, images: Vec<ImageAttachment> },
    DraftImages { id: String },
    AutoContinue { id: String, on: bool },
    Continue { id: String },
    Land { id: String, action: LandingAction },
    Git { id: String },
    Compact { id: String },
    Allow { channel_id: String, id: String, allow: bool, always: Option<bool>, answers: Option<HashMap<String, String>> },
}

/// The model a direct chat is asked to run on; what is left out is chosen for the person.
#[derive(Deserialize)]
pub(super) struct AskedSeat {
    provider: Option<ProviderId>,
    model: Option<String>,
    effort: Option<String>,
    fast: Option<bool>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct NewDirect {
    project_id: String,
    #[serde(flatten)]
    seat: AskedSeat,
}

#[derive(Deserialize)]
pub(super) struct DirectModel {
    id: String,
    #[serde(flatten)]
    seat: AskedSeat,
}

#[derive(Deserialize)]
#[serde(tag = "verb", content = "params", rename_all = "camelCase", rename_all_fields = "camelCase")]
pub(super) enum Dms {
    Create(NewDirect),
    SetModel(DirectModel),
    SetEffort { id: String, effort: Option<String>, fast: Option<bool> },
    SetWorkspace { id: String, worktree: bool },
    Archive { ids: Vec<String> },
    Unarchive { ids: Vec<String> },
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct Said {
    pub channel_id: String,
    pub body: String,
    pub images: Option<Vec<ImageAttachment>>,
    pub thread_id: Option<String>,
    pub queue: Option<bool>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct OfTask {
    channel_id: String,
    task_id: String,
}

#[derive(Deserialize)]
#[serde(tag = "verb", content = "params", rename_all = "camelCase")]
pub(super) enum Tasks {
    Apply(OfTask),
    Undo(OfTask),
    Push(OfTask),
    OpenPr(OfTask),
    Diff(OfTask),
}

/// When a chat was last answered, or made.
fn last_used(chat: &StoredChannel) -> (i64, i64) {
    (chat.replied_at.unwrap_or(chat.created_at), chat.created_at)
}

/// The chats of a kind the person made.
fn made(data: &SnapshotData, kind: ChannelKind) -> impl Iterator<Item = &StoredChannel> {
    data.channels.iter().map(AsRef::as_ref).filter(move |chat: &&StoredChannel| chat.kind == kind && !chat.automation)
}

/// A chat nothing was said in or written for yet.
fn untouched(chat: &StoredChannel) -> bool {
    !chat.archived && chat.name == NEW_CHAT && chat.last_seq == 0 && !chat.draft_images && chat.draft.as_deref().is_none_or(|draft| draft.trim().is_empty())
}

impl Engine {
    pub(super) async fn answer_channels(self: &Arc<Self>, request: Channels) -> Reply {
        match request {
            Channels::Create { project_id } => {
                self.ready().await;
                reply(self.create_team_chat(&project_id)?)
            }
            Channels::Open(opening) => self.open_chat(opening).await,
            Channels::Earlier { id, before_seq, limit } => {
                let limit = limit.unwrap_or(100).clamp(1, MOST_MESSAGES);
                self.reading(move |engine| {
                    engine.store.messages_before(&id, before_seq, limit).map(|(messages, has_more)| EarlierMessagesResult { messages, has_more })
                })
                .await
            }
            Channels::Read { id } => self.changing(id, |engine, id| engine.store.mark_read(id)).await,
            Channels::Rename { id, name } => self.changing(id, move |engine, id| engine.store.rename_channel(id, &named(&name, "chat")?).map(|()| true)).await,
            Channels::Remove { id } => {
                self.remove_channel(&id, self.ready().await).await?;
                reply(())
            }
            Channels::SetFolder(folders) => reply(self.set_folders(folders).await?),
            Channels::SetDraft { id, body } => {
                let body = if body.len() > MOST_DRAFT { body.chars().take(KEPT_DRAFT).collect() } else { body };
                self.reading(move |engine| engine.store.set_draft(&id, &body)).await
            }
            Channels::SetDraftImages { id, images } => self.reading(move |engine| engine.store.set_draft_images(&id, &images)).await,
            Channels::DraftImages { id } => self.reading(move |engine| engine.store.draft_images(&id)).await,
            Channels::AutoContinue { id, on } => {
                // What goes on runs a CLI.
                self.ready().await;
                self.changing(id, move |engine, id| {
                    engine.store.set_auto_continue(id, on)?;
                    if on {
                        engine.go_on(engine.store.channel(id)?, crate::store::now());
                    }
                    Ok(true)
                })
                .await
            }
            Channels::Continue { id } => {
                self.ready().await;
                self.changing(id, |engine, id| {
                    engine.go_on(engine.store.channel(id)?, i64::MAX);
                    Ok(true)
                })
                .await
            }
            Channels::Land { id, action } => reply(self.land_channel(&id, action, self.ready().await).await?),
            Channels::Git { id } => reply(self.git_state(&id, self.ready().await).await?),
            Channels::Compact { id } => reply(self.compact_channel(&id, self.ready().await).await?),
            Channels::Allow { channel_id, id, allow, always, answers } => {
                self.ready().await;
                let choice = if !allow {
                    Choice::Deny
                } else if always == Some(true) {
                    Choice::Always
                } else {
                    Choice::Once
                };
                reply(self.allow(&channel_id, &id, choice, answers.as_ref())?)
            }
        }
    }

    /// Changes one chat, and tells every window how it is now when the change says there is something to tell.
    async fn changing(self: &Arc<Self>, id: String, change: impl FnOnce(&Arc<Engine>, &str) -> Answer<bool> + Send + 'static) -> Reply {
        self.reading(move |engine| {
            if change(engine, &id)? {
                engine.changed_channel(&id);
            }
            Ok(())
        })
        .await
    }

    /// Reads a chat, and only then marks it read and current: switching chats never waits for the database's writer.
    async fn open_chat(self: &Arc<Self>, opening: Opening) -> Reply {
        let include_last = opening.include_last != Some(false);
        if include_last {
            self.flush_steps().await;
        }
        let (wire, write) = self
            .blocking(move |engine| {
                let Opening { id, set_current, after_seq, limit, .. } = opening;
                let limit = limit.map(|most| most.clamp(1, MOST_MESSAGES));
                let (opened, write) = engine.store.read_channel_since(&id, CURRENT, include_last, set_current != Some(false), after_seq, limit)?;
                let activity = held(&engine.activity).iter().filter(|doing| doing.channel_id == id).cloned().collect();
                let shown = OpenChannelResult { messages: opened.messages, has_more: opened.has_more, activity, last: opened.last, tasks: opened.tasks };
                Ok((reply(shown)?, write))
            })
            .await?;
        let Some(mut write) = write else { return Ok(wire) };
        let ticket = write.need_current.then(|| self.open_write_seq.fetch_add(1, Ordering::AcqRel) + 1);
        let engine = self.clone();
        tokio::task::spawn_blocking(move || {
            // Of chats opened one after the other, the last is the current one.
            write.need_current = ticket.is_some_and(|ticket| engine.open_write_seq.load(Ordering::Acquire) == ticket);
            let id = write.id.clone();
            if engine.store.finish_open_channel(CURRENT, write) == Ok(true) && engine.paths.initialized() {
                engine.changed_channel(&id);
            }
        });
        Ok(wire)
    }

    /// Moves a chat to other folders. In another one its agents start over; more folders beside it change nothing else.
    async fn set_folders(self: &Arc<Self>, folders: Folders) -> Answer<Channel> {
        let paths = self.ready().await;
        let Folders { id, folder, extra_folders } = folders;
        let folder = folder.as_deref().map(folder_at).transpose()?;
        let stored = self.store.channel(&id)?;
        if self.busy(&id) {
            return Err(STILL_BUSY.to_owned());
        }
        let moved = stored.folder != folder;
        if moved && stored.kind == ChannelKind::Dm && self.store.newest(&id)? > 0 {
            return Err("A direct chat keeps the folder it started in. Start a new direct chat for another one.".to_owned());
        }
        let extra = distinct_extra_folders(folder.as_deref(), extra_folders.as_ref().unwrap_or(&stored.extra_folders))?;
        if moved {
            self.let_go(&stored, paths).await;
            self.store.clear_sessions(&id)?;
            self.store.set_channel_folder(&id, folder.as_deref())?;
        }
        if stored.extra_folders != extra {
            self.store.set_extra_folders(&id, &extra)?;
            if !moved {
                self.tell_lead_later(&id, team::folders_updated(&extra));
            }
        }
        self.emit_channel(&id)
    }

    pub(super) async fn answer_dms(self: &Arc<Self>, request: Dms) -> Reply {
        self.ready().await;
        match request {
            Dms::Create(new) => reply(self.create_direct_chat(new)?),
            Dms::SetModel(DirectModel { id, seat }) => {
                self.unbegun_direct(&id, "model")?;
                let seat = self.asked_seat(seat)?.ok_or("Choose a model.")?;
                self.store.set_channel_model(&id, &seat)?;
                reply(self.emit_channel(&id)?)
            }
            Dms::SetEffort { id, effort, fast } => {
                let stored = self.store.channel(&id)?;
                let mut seat = stored.model.filter(|_| stored.kind == ChannelKind::Dm).ok_or("Only a DM has a model of its own.")?;
                seat.effort = effort.unwrap_or(seat.effort);
                seat.fast = fast.unwrap_or(seat.fast);
                self.store.set_channel_model(&id, &seat)?;
                reply(self.emit_channel(&id)?)
            }
            Dms::SetWorkspace { id, worktree } => {
                self.unbegun_direct(&id, "workspace")?;
                self.store.set_channel_worktree(&id, worktree)?;
                reply(self.emit_channel(&id)?)
            }
            Dms::Archive { ids } => reply(self.archive(&ids, true)?),
            Dms::Unarchive { ids } => reply(self.archive(&ids, false)?),
        }
    }

    /// Refuses to change `what` of a chat that is not a direct one, or that has begun.
    fn unbegun_direct(&self, id: &str, what: &str) -> Answer<()> {
        if self.store.channel(id)?.kind != ChannelKind::Dm {
            return Err(format!("Only a direct chat has a {what} of its own."));
        }
        if self.store.newest(id)? > 0 {
            return Err(format!("A direct chat keeps the {what} it started with. Start a new direct chat for another one."));
        }
        Ok(())
    }

    /// The effort the person last chose for a model.
    fn usual_effort(&self, provider: ProviderId, model: &str) -> Answer<String> {
        let kept = self.settings()?.efforts.get(&format!("{}/{model}", provider.as_str())).cloned();
        Ok(kept.unwrap_or_else(|| DEFAULT.to_owned()))
    }

    /// The seat asked for, or None when no model was named.
    fn asked_seat(&self, asked: AskedSeat) -> Answer<Option<Seat>> {
        let (provider, model) = match (asked.provider, asked.model) {
            (None, None) => return Ok(None),
            (Some(provider), Some(model)) if !model.trim().is_empty() => (provider, model),
            _ => return Err("Choose a model.".to_owned()),
        };
        let effort = asked.effort.map_or_else(|| self.usual_effort(provider, &model), Ok)?;
        Ok(Some(Seat { provider, model, effort, fast: asked.fast == Some(true) }))
    }

    /// The seat a new direct chat sits on when the person names none: that of the project's newest direct chat, else of
    /// the newest anywhere, else the default model of the first signed-in CLI.
    fn usual_seat(&self, data: &SnapshotData, project_id: &str) -> Answer<Seat> {
        let newest = made(data, ChannelKind::Dm).filter(|chat| chat.model.is_some()).max_by_key(|chat| (chat.project_id == project_id, last_used(chat)));
        if let Some(seat) = newest.and_then(|chat| chat.model.clone()) {
            return Ok(seat);
        }
        let (provider, model) = {
            let providers = held(&self.providers);
            // The first of those that share the best key.
            let cli = providers.iter().filter(|cli| cli.connection.signed_in).min_by_key(|cli| !cli.installed).ok_or("Sign in to a CLI first.")?;
            let model = cli.models.iter().find(|model| model.default).or(cli.models.first());
            (cli.id, model.map_or_else(|| DEFAULT.to_owned(), |model| model.id.clone()))
        };
        Ok(Seat { provider, effort: self.usual_effort(provider, &model)?, model, fast: false })
    }

    /// A new direct chat on its project's folders. One that is still empty is given again, on the seat asked for.
    fn create_direct_chat(&self, new: NewDirect) -> Answer<Channel> {
        let NewDirect { project_id, seat: asked } = new;
        let data = self.store.snapshot_data(SETTINGS, CURRENT)?;
        let (effort, fast) = (asked.effort.clone(), asked.fast);
        let seat = match self.asked_seat(asked)? {
            Some(seat) => seat,
            None => {
                let usual = self.usual_seat(&data, &project_id)?;
                Seat { effort: effort.unwrap_or(usual.effort), fast: fast.unwrap_or(usual.fast), ..usual }
            }
        };
        let same = |chat: &&StoredChannel| chat.model.as_ref().is_some_and(|kept| kept.provider == seat.provider && kept.model == seat.model);
        let empty = made(&data, ChannelKind::Dm).filter(|chat| chat.project_id == project_id && untouched(chat)).find(same);
        if let Some(empty) = empty {
            if empty.model.as_ref() != Some(&seat) {
                self.store.set_channel_model(&empty.id, &seat)?;
                self.changed_channel(&empty.id);
            }
            return self.single_channel(&empty.id);
        }
        let last = made(&data, ChannelKind::Dm).filter(|chat| chat.project_id == project_id).max_by_key(|chat| last_used(chat));
        self.add_chat(&project_id, Some(&seat), last)
    }

    /// A new team chat on its project's folders, with the team of the project's newest one. One that is still empty is
    /// given again.
    fn create_team_chat(&self, project_id: &str) -> Answer<Channel> {
        let data = self.store.snapshot_data(SETTINGS, CURRENT)?;
        let teams = || made(&data, ChannelKind::Channel).filter(|chat| chat.project_id == project_id);
        if let Some(empty) = teams().find(|chat| untouched(chat)) {
            return self.single_channel(&empty.id);
        }
        self.add_chat(project_id, None, teams().max_by_key(|chat| last_used(chat)))
    }

    /// Adds a chat, direct on `seat` or else a team's, that goes on as the `last` one of its kind does.
    fn add_chat(&self, project_id: &str, seat: Option<&Seat>, last: Option<&StoredChannel>) -> Answer<Channel> {
        let project = self.store.project(project_id)?;
        let kind = if seat.is_some() { ChannelKind::Dm } else { ChannelKind::Channel };
        let created = self.store.add_channel(project_id, kind, NEW_CHAT, project.folder.as_deref(), seat, false)?;
        if !project.extra_folders.is_empty() {
            self.store.set_extra_folders(&created.id, &project.extra_folders)?;
        }
        if let Some(team) = last.and_then(|chat| chat.team.as_ref()) {
            self.store.set_channel_team(&created.id, team)?;
        }
        if last.is_some_and(|chat| !chat.auto_continue) {
            self.store.set_auto_continue(&created.id, false)?;
        }
        self.changed();
        self.single_channel(&created.id)
    }

    pub(super) async fn answer_tasks(self: &Arc<Self>, request: Tasks) -> Reply {
        self.ready().await;
        match request {
            Tasks::Apply(of) => reply(self.apply_task(&of.channel_id, &of.task_id).await?),
            Tasks::Undo(of) => reply(self.undo_task(&of.channel_id, &of.task_id).await?),
            Tasks::Push(of) => reply(self.push_task(&of.channel_id, &of.task_id).await?),
            Tasks::OpenPr(of) => reply(self.open_task_pr(&of.channel_id, &of.task_id).await?),
            Tasks::Diff(of) => reply(self.task_diff(&of.channel_id, &of.task_id).await?),
        }
    }

    /// Stops all of a chat's agents, or one task, which its lead hears of.
    pub(super) async fn stop_asked(self: &Arc<Self>, channel_id: &str, task_id: Option<&str>) -> Answer<()> {
        let Some(task_id) = task_id else {
            self.stop(channel_id, true).await;
            return Ok(());
        };
        let kept = self.stop_task(channel_id, task_id).await?;
        let person = team::user_handle(&self.settings()?.user_name);
        let line = team::person_stopped(&person, &team::named_task(&kept.task.id, &kept.task.title));
        self.tell_lead(channel_id, Item::plain(line, Vec::new(), false, None));
        Ok(())
    }
}
