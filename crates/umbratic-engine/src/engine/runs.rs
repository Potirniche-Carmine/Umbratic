//! Channel and DM runs: inbox queuing, steering, starting/stopping runs, lead prompt assembly, and the main lead loop.

use super::*;
use turns::{Place, TurnKind, TurnOutcome, Turned};

/// What reaches a lead for its next turn.
pub(super) struct Item {
    /// As the lead reads it: in a DM what the person wrote, in a channel worded by `team`.
    pub text: String,
    pub images: Vec<MessageImage>,
    /// Written by the person to the lead. A turn on nothing of the person's posts only what the person needs to hear.
    pub person: bool,
    /// The id of the person's message it is, while it waits for the lead's next turn.
    pub message: Option<String>,
    /// True when the person sent this message to steer (not queue) a turn that is being interrupted or drained.
    pub steered: bool,
    /// Optional oneshot channel waiting for this turn's final reply (from `umbratic_message_peer`).
    pub peer_reply: Option<tokio::sync::oneshot::Sender<Result<String, String>>>,
    /// Chain of peer channel IDs that led to this turn, used to prevent cycles and bound hop depth.
    pub peer_chain: Vec<String>,
}

impl Item {
    pub fn plain(text: String, images: Vec<MessageImage>, person: bool, message: Option<String>) -> Self {
        Self { text, images, person, message, steered: false, peer_reply: None, peer_chain: Vec::new() }
    }

    pub fn steered(text: String, images: Vec<MessageImage>, message: String) -> Self {
        Self { text, images, person: true, message: Some(message), steered: true, peer_reply: None, peer_chain: Vec::new() }
    }
}

pub(super) struct Run {
    pub id: String,
    pub task: JoinHandle<()>,
    /// What reached the lead since its turn started, for its next turn.
    pub waiting: Vec<Item>,
    /// The lead's turn, while its CLI reads what the person writes as it goes.
    pub live: Option<Arc<Steering>>,
    /// What the person wrote to a Direct agent's subagent, by its handle, for the subagent's next turn. A handle is
    /// here only while its subagent can still read what is put under it.
    pub asked: HashMap<String, Vec<(String, Vec<MessageImage>)>>,
    /// The tasks the lead started in its turn under way: their threads hang from what it says at the end of it.
    pub started: Vec<String>,
    /// The ids of the person's messages written while the lead worked that it has read since, oldest first.
    pub read: Vec<String>,
    /// Signals deterministic cancellation so Stop interrupts active turns promptly.
    pub cancel: Arc<Notify>,
    /// Ends the lead's turn under way, its CLI stopped, so that its next turn starts at once on what waits.
    pub interrupt: Arc<Notify>,
    /// The lead's turn under way goes on in a session its CLI keeps: ended early, its next turn goes on in it.
    pub resumes: bool,
    /// A steering message or Send now arrived before the first turn's session id was reported; interrupt as soon as it is.
    pub interrupt_when_ready: bool,
}

impl Run {
    // A CLI without live stdin intake can be interrupted as soon as its session can resume.
    pub(super) fn steer(&mut self) {
        if self.resumes {
            self.interrupt.notify_waiters();
        } else {
            self.interrupt_when_ready = true;
        }
    }
}

/// What a run knows from its start: a team changed meanwhile applies to the next one.
#[derive(Clone)]
pub(super) struct Context {
    pub channel_id: String,
    pub run_id: String,
    pub folder: PathBuf,
    /// The channel's folders besides `folder`, handed to every agent's CLI as they are.
    pub extra_folders: Vec<String>,
    pub team_cwd: PathBuf,
    pub worktree: Option<ActiveWorktree>,
    pub team: Vec<Agent>,
    /// A DM: its one agent works alone, and spawns subagents over the MCP bridge.
    pub direct: bool,
    pub access: Access,
    pub browser: BrowserSettings,
    /// The command that starts the browser agents use, or None when it is not ready: no CLI gets browser access then.
    pub browser_command: Option<McpCommand>,
    pub computer: ComputerSettings,
    pub copy_ignored: Vec<String>,
    pub want_worktrees: bool,
    pub channel_name: String,
    /// The person's `@`-mention handle so the lead can address them directly.
    pub person: String,
    /// Ephemeral `(port, token)` for the MCP bridge of a DM's agent or a channel's lead, while it runs.
    pub bridge: Option<(u16, String)>,
    /// Agents on local models may use the internet.
    pub internet: bool,
}

impl Context {
    /// The command that starts the browser for `id`'s agents on `access`: None without browser access, before it is
    /// ready, or in OpenCode's sandbox, where Playwright's server cannot start (npx may not write its cache there).
    pub fn browser_for(&self, id: ProviderId, access: Access) -> Option<&McpCommand> {
        self.browser_command.as_ref().filter(|_| self.browser.access.active_for(id) && !crate::sandbox::applies(id, access))
    }

    /// Whether `id`'s agents on `access` get background computer-use tools (`umbratic_computer`).
    pub fn computer_for(&self, id: ProviderId, access: Access) -> bool {
        access != Access::Read && self.computer.active_for(id) && !crate::sandbox::applies(id, access)
    }

    pub fn agent(&self, handle: &str) -> Option<&Agent> {
        self.team.iter().find(|agent| agent.handle == handle)
    }
}

/// Clears the active run entry if the run task exits or unwinds unexpectedly, so a channel never stays stuck working.
struct RunGuard {
    engine: Arc<Engine>,
    channel_id: String,
    cancel: Arc<Notify>,
}

impl Drop for RunGuard {
    fn drop(&mut self) {
        let removed = {
            let mut runs = held(&self.engine.runs);
            if runs.get(&self.channel_id).is_some_and(|run| Arc::ptr_eq(&run.cancel, &self.cancel)) {
                runs.remove(&self.channel_id)
            } else {
                None
            }
        };
        if removed.is_some() {
            self.engine.changed_channel(&self.channel_id);
        }
    }
}

fn take_channel<T>(map: &Mutex<HashMap<TaskKey, T>>, channel_id: &str) -> Vec<T> {
    let mut map = held(map);
    let keys: Vec<TaskKey> = map.keys().filter(|(ch, _)| ch == channel_id).cloned().collect();
    keys.iter().filter_map(|key| map.remove(key)).collect()
}

type PeerWaiters = Vec<tokio::sync::oneshot::Sender<Result<String, String>>>;

/// What the person wrote, ready to be kept. It is the lead they write to.
pub(super) fn written<'a>(channel_id: &'a str, run_id: &'a str, body: &'a str, images: Vec<MessageImage>) -> Draft<'a> {
    Draft { main: true, images, ..turns::draft(channel_id, run_id, USER, vec![LEAD.to_owned()], body) }
}

pub(super) fn split_waiting(waiting: Vec<(String, Vec<MessageImage>)>) -> (Vec<String>, Vec<MessageImage>) {
    let mut bodies = Vec::with_capacity(waiting.len());
    let mut images = Vec::new();
    for (body, mut imgs) in waiting {
        if !body.is_empty() {
            bodies.push(body);
        }
        images.append(&mut imgs);
    }
    if bodies.is_empty() && !images.is_empty() {
        bodies.push("See attached image(s).".to_owned());
    }
    (bodies, images)
}

impl Engine {
    /// The person writes in a channel, or with `thread` in the thread of one of its tasks. While the lead is at work,
    /// `queue` says whether the message waits for the lead's answer (`true`) or steers the lead as it works (`false`);
    /// without it the `queueMessages` setting says.
    pub(super) fn send(
        self: &Arc<Self>,
        channel_id: &str,
        (body, attachments): (&str, &[ImageAttachment]),
        thread: Option<&str>,
        queue: Option<bool>,
    ) -> Answer<Message> {
        let body = body.trim();
        if body.is_empty() && attachments.is_empty() {
            return Err("There is nothing to send.".to_owned());
        }
        let mut stored = self.store.channel(channel_id)?;
        if let Some(task_id) = thread {
            return self.send_to_task(stored, task_id, body, attachments);
        }
        let settings = self.settings()?;
        let images = self.store.save_images(channel_id, attachments)?;
        // Writing in an archived chat brings it back.
        if stored.archived {
            self.store.set_archived(std::slice::from_ref(&stored.id), false)?;
            self.changed_channel(channel_id);
        }
        // A chat begins with its first message, which names it: one opened and left empty a day ago is from now.
        if self.store.newest(channel_id)? == 0 {
            let name = if stored.name == NEW_CHAT { chat_name(body) } else { None };
            self.store.begin_chat(channel_id, name.as_deref())?;
            if let Some(name) = name {
                stored.name = name;
            }
        }
        let folder = self.folder_of(&stored);
        if stored.folder.is_none() {
            std::fs::create_dir_all(&folder).map_err(|error| format!("Could not make a scratch folder: {error}."))?;
        }
        let direct = stored.kind == ChannelKind::Dm;
        // What the lead reads of it: a DM's agent the words themselves, a channel's lead who wrote them and where. A
        // command of its CLI's goes as written, as the CLI takes it only first.
        let text =
            if direct || team::is_command(body) { body.to_owned() } else { team::from_person(&team::user_handle(&settings.user_name), &stored.name, body) };

        let mut runs = held(&self.runs);
        let message = if let Some(run) = runs.get_mut(channel_id) {
            let want_queue = queue.unwrap_or(settings.composer.queue_messages);
            let mut draft = written(channel_id, &run.id, body, images.clone());
            let subagent = team::addressed(body).filter(|handle| run.asked.contains_key(handle));
            if let Some(handle) = &subagent {
                draft.to = vec![handle.clone()];
            }
            let message = self.store.post(draft)?;
            if let Some(inbox) = subagent.and_then(|handle| run.asked.get_mut(&handle)) {
                inbox.push((body.to_owned(), images));
            } else if want_queue
                || !run.live.as_ref().is_some_and(|live| {
                    let said = if direct { team::followup_prompt(&[body.to_owned()]) } else { text.clone() };
                    live.write(&message.id, &said, &text, &images)
                })
            {
                let item = if want_queue { Item::plain(text, images, true, Some(message.id.clone())) } else { Item::steered(text, images, message.id.clone()) };
                run.waiting.push(item);
                if !want_queue {
                    run.steer();
                }
            }
            message
        } else {
            let run_id = random_id(8);
            let message = self.store.post(written(channel_id, &run_id, body, images.clone()))?;
            // Writing to a lead paused at a usage limit has it try again, with what it was to read.
            let mut items: Vec<Item> = stored.paused_items.iter().map(|(t, person)| Item::plain(t.clone(), Vec::new(), *person, None)).collect();
            if stored.paused_until.is_some() {
                self.store.set_channel_paused(channel_id, None, &[], &[])?;
            }
            items.push(Item::plain(text, images, true, None));
            self.start_run(&mut runs, self.context(stored, folder, &settings, run_id), items);
            message
        };
        drop(runs);
        self.emit("message", &message);
        self.changed_channel(channel_id);
        Ok(message)
    }

    /// The person's messages that wait for the lead's next turn go to it now: written to its CLI, in order, while it
    /// reads as it works; otherwise (or when steered messages are still unread on a live CLI) its turn under way ends
    /// early and the next starts on them in the same session. Tasks' workers work on.
    pub(super) fn send_now(&self, channel_id: &str) -> Answer<()> {
        let direct = self.store.channel(channel_id)?.kind == ChannelKind::Dm;
        let mut runs = held(&self.runs);
        let Some(run) = runs.get_mut(channel_id) else { return Ok(()) };
        let has_waiting = run.waiting.iter().any(|item| item.message.is_some());
        match run.live.clone() {
            Some(live) if has_waiting => {
                let (mut writing, mut wrote_any) = (true, false);
                run.waiting.retain(|item| {
                    let Some(id) = item.message.as_deref().filter(|_| writing) else { return true };
                    let said = if direct { team::followup_prompt(std::slice::from_ref(&item.text)) } else { item.text.clone() };
                    writing = live.write(id, &said, &item.text, &item.images);
                    wrote_any |= writing;
                    !writing
                });
                if !wrote_any && run.resumes {
                    run.interrupt.notify_waiters();
                }
            }
            Some(live) if !live.written().0.is_empty() && run.resumes => {
                // Unread steered messages are waiting in Claude's stdin: interrupt the current turn so
                // `Live::drop` moves them into `run.waiting` and the next turn starts on them immediately.
                run.interrupt.notify_waiters();
            }
            Some(_) => return Ok(()),
            None if !has_waiting => return Ok(()),
            None => run.steer(),
        }
        drop(runs);
        self.changed_channel(channel_id);
        Ok(())
    }

    /// Removes one queued user message before the lead reads it, deletes its chat entry, and returns its original body
    /// so the UI can optionally place it back in the composer for editing.
    pub(super) fn cancel_queued(&self, channel_id: &str, message_id: Option<&str>) -> Answer<Option<String>> {
        let removed_id = {
            let mut runs = held(&self.runs);
            let Some(run) = runs.get_mut(channel_id) else { return Ok(None) };
            let index = match message_id {
                Some(wanted) => run.waiting.iter().position(|item| item.message.as_deref() == Some(wanted)),
                None => run.waiting.iter().rposition(|item| item.message.is_some()),
            };
            let Some(index) = index else { return Ok(None) };
            let removed = run.waiting.remove(index);
            if !run.waiting.iter().any(|item| item.message.is_some()) {
                run.interrupt_when_ready = false;
            }
            removed.message
        };
        let Some(id) = removed_id else { return Ok(None) };
        let body = self.store.delete_message(channel_id, &id)?;
        self.emit("messageremoved", &json!({"channelId": channel_id, "messageId": id}));
        self.changed_channel(channel_id);
        Ok(body)
    }

    /// The person writes in a task's thread: its worker reads it in its session, and the lead hears of it.
    fn send_to_task(self: &Arc<Self>, stored: StoredChannel, task_id: &str, body: &str, attachments: &[ImageAttachment]) -> Answer<Message> {
        let kept = self.task_to_go_on(&stored.id, task_id)?;
        let settings = self.settings()?;
        let person = team::user_handle(&settings.user_name);
        let images = self.store.save_images(&stored.id, attachments)?;
        let run_id = tasks::task_run(&kept.task.id);
        let draft =
            Draft { images: images.clone(), thread: Some(&kept.task.id), ..turns::draft(&stored.id, &run_id, USER, vec![kept.task.handle.clone()], body) };
        let message = self.store.post(draft)?;
        self.emit("message", &message);
        self.task_changed(&stored.id, &kept.task.id);
        let named = team::named_task(&kept.task.id, &kept.task.title);
        let channel_id = stored.id.clone();
        let folder = self.folder_of(&stored);
        let context = self.context(stored, folder, &settings, run_id);
        self.tell_worker(context, &kept, (team::task_message(&person, body), images, false));
        self.tell_lead(&channel_id, Item::plain(team::from_person_in_task(&person, &named, body), Vec::new(), false, None));
        Ok(message)
    }

    /// Starts a channel's lead, or a DM's agent, on what reached it. Called with `runs` held, so the run is there
    /// before it can end.
    pub(super) fn start_run(self: &Arc<Self>, runs: &mut HashMap<String, Run>, context: Arc<Context>, items: Vec<Item>) {
        let channel_id = context.channel_id.clone();
        let run_id = context.run_id.clone();
        let (cancel, interrupt) = (Arc::new(Notify::new()), Arc::new(Notify::new()));
        let task = tokio::spawn(self.clone().run(context, items, cancel.clone(), interrupt.clone()));
        runs.insert(
            channel_id,
            Run {
                id: run_id,
                task,
                waiting: Vec::new(),
                live: None,
                asked: HashMap::new(),
                started: Vec::new(),
                read: Vec::new(),
                cancel,
                interrupt,
                resumes: false,
                interrupt_when_ready: false,
            },
        );
    }

    /// The run a lead goes on with when no new request starts it: the one of the chat's newest message, so what it does
    /// with its workers' reports stays with the request they are for.
    pub(super) fn run_to_go_on(&self, channel_id: &str) -> String {
        self.store.newest_main_run(channel_id).ok().flatten().unwrap_or_else(|| random_id(8))
    }

    /// Puts what reached a channel's lead in its inbox, and starts the lead on it when it is not at work.
    pub(super) fn tell_lead(self: &Arc<Self>, channel_id: &str, item: Item) {
        let mut runs = held(&self.runs);
        if let Some(run) = runs.get_mut(channel_id) {
            run.waiting.push(item);
            return;
        }
        let (Ok(stored), Ok(settings)) = (self.store.channel(channel_id), self.settings()) else { return };
        let folder = self.folder_of(&stored);
        let run_id = self.run_to_go_on(channel_id);
        self.start_run(&mut runs, self.context(stored, folder, &settings, run_id), vec![item]);
        drop(runs);
        self.changed_channel(channel_id);
    }

    /// Puts a line in a channel's lead's inbox without waking it: it reads it in its next turn.
    pub(super) fn tell_lead_later(&self, channel_id: &str, text: String) {
        if let Some(run) = held(&self.runs).get_mut(channel_id) {
            run.waiting.push(Item::plain(text, Vec::new(), false, None));
            return;
        }
        held(&self.later).entry(channel_id.to_owned()).or_default().push(text);
    }

    /// What the lead told the person after the message `seq`.
    pub(super) fn told_since(&self, channel_id: &str, seq: i64) -> String {
        self.store
            .main_messages_between(channel_id, seq, i64::MAX, 50)
            .unwrap_or_default()
            .into_iter()
            .filter(|message| message.from == LEAD && message.kind == MessageKind::Message)
            .map(|message| message.body)
            .collect::<Vec<_>>()
            .join("\n\n")
    }

    /// What a run knows from its start: the team as it is now, and the settings it works by.
    pub(super) fn context(&self, stored: StoredChannel, folder: PathBuf, settings: &Settings, run_id: String) -> Arc<Context> {
        let Team { agents: team, access } = self.team_now(&stored);
        let mut extra_folders = stored.extra_folders.clone();
        let kept = self.store.automation_files(&stored.id);
        if kept.is_dir() {
            extra_folders.push(kept.display().to_string());
        }
        Arc::new(Context {
            direct: stored.kind == ChannelKind::Dm,
            want_worktrees: Self::isolated(&stored),
            channel_id: stored.id,
            run_id,
            team_cwd: folder.clone(),
            folder,
            extra_folders,
            worktree: None,
            team,
            access,
            browser: settings.browser.clone(),
            browser_command: self.browser_command(&settings.browser),
            computer: settings.computer.clone(),
            copy_ignored: settings.copy_ignored.clone(),
            channel_name: stored.name,
            person: team::user_handle(&settings.user_name),
            bridge: None,
            internet: settings.local_internet,
        })
    }

    /// Stops a channel's lead and every task of it. `say` leaves a line in the chat where the work was cut off.
    pub(super) async fn stop(&self, channel_id: &str, say: bool) {
        let run = held(&self.runs).remove(channel_id);
        let workers = take_channel(&self.workers, channel_id);
        let reviews = take_channel(&self.reviews, channel_id);
        let open: Vec<StoredTask> = self.store.tasks(channel_id).unwrap_or_default().into_iter().filter(|kept| tasks::unfinished(kept.task.status)).collect();
        let stored = self.store.channel(channel_id).ok();
        let paused = stored.as_ref().is_some_and(|s| s.paused_until.is_some());
        if paused {
            let _ = self.store.set_channel_paused(channel_id, None, &[], &[]);
        }
        if run.is_none() && workers.is_empty() && reviews.is_empty() && open.is_empty() && !paused {
            return;
        }
        let lead_author = stored.filter(|_| say).and_then(|s| self.team_now(&s).agents.first().map(Author::from));
        held(&self.bridge_grants).retain(|_, grant| grant.context.channel_id != channel_id);
        let run_id = run.as_ref().map(|run| run.id.clone()).unwrap_or_else(|| random_id(8));
        let mut stopping: Vec<JoinHandle<()>> = Vec::new();
        for (cancel, task) in run
            .into_iter()
            .map(|r| (r.cancel, r.task))
            .chain(workers.into_iter().map(|w| (w.cancel, w.task)))
            .chain(reviews.into_iter().map(|r| (r.cancel, r.task)))
        {
            cancel.notify_waiters();
            task.abort();
            stopping.push(task);
        }
        // Bound the wait so Stop can never hang the interface even if a subprocess takes a moment to unwind.
        let _ = tokio::time::timeout(Duration::from_secs(3), join_all(stopping)).await;
        let mut cleared = Vec::new();
        held(&self.activity).retain(|item| {
            if item.channel_id != channel_id {
                return true;
            }
            cleared.push(Activity { working: false, note: String::new(), author: None, speed: None, ..item.clone() });
            false
        });
        for idle in cleared {
            self.emit_activity(&idle);
        }
        for kept in &open {
            self.end_task(kept, TaskStatus::Stopped);
        }
        if let Some(author) = lead_author {
            let _ = self.post_message(Draft {
                kind: MessageKind::Error,
                main: true,
                author: Some(author),
                ..turns::draft(channel_id, &run_id, LEAD, vec![USER.to_owned()], team::STOPPED)
            });
        }
        self.changed_channel(channel_id);
    }

    /// Ends a run, unless something reached the lead meanwhile: then that is what it reads next.
    pub(super) fn finish(self: &Arc<Self>, channel_id: &str) -> Vec<Item> {
        let (waiting, finished) = {
            let mut runs = held(&self.runs);
            let waiting = match runs.get_mut(channel_id) {
                Some(run) => {
                    let waiting = std::mem::take(&mut run.waiting);
                    run.interrupt_when_ready = false;
                    run.read.extend(waiting.iter().filter_map(|item| item.message.clone()));
                    waiting
                }
                None => Vec::new(),
            };
            let finished = if waiting.is_empty() { runs.remove(channel_id) } else { None };
            (waiting, finished)
        };
        if waiting.is_empty() {
            held(&self.bridge_grants).retain(|_, grant| grant.context.channel_id != channel_id);
            let (engine, ch, keep_run) = (self.clone(), channel_id.to_owned(), finished.map(|run| run.id));
            let prune = move || {
                engine.flush_steps_sync(Duration::from_secs(2));
                let _ = engine.store.prune_steps(&ch, keep_run.as_deref(), 4_000);
            };
            if let Ok(handle) = tokio::runtime::Handle::try_current() {
                handle.spawn_blocking(prune);
            } else {
                prune();
            }
        }
        waiting
    }

    /// What the person wrote to a subagent since it last looked. With nothing there it stops listening: what is
    /// written to it from then on is the lead's to read.
    pub(super) fn asked(&self, channel_id: &str, run_id: &str, handle: &str) -> Vec<(String, Vec<MessageImage>)> {
        let mut runs = held(&self.runs);
        let Some(run) = runs.get_mut(channel_id).filter(|run| run.id == run_id) else { return Vec::new() };
        match run.asked.get_mut(handle) {
            Some(inbox) if !inbox.is_empty() => std::mem::take(inbox),
            _ => {
                run.asked.remove(handle);
                Vec::new()
            }
        }
    }

    fn has_waiting(&self, channel_id: &str) -> bool {
        held(&self.runs).get(channel_id).is_some_and(|run| !run.waiting.is_empty())
    }

    /// Snapshots uncommitted changes a DM's agent made in its worktree under `merge_lock` -> `turns[(ws_id, lead)]`.
    async fn snapshot_team(&self, context: &Context) -> Answer<()> {
        let Some(wt) = &context.worktree else { return Ok(()) };
        let merge_lock = self.merge_lock(&context.channel_id);
        let _merge = merge_lock.lock().await;
        let lead_turn = self.turn_lock(&context.channel_id, LEAD);
        let _lead = lead_turn.lock().await;
        worktrees::snapshot_seat(self.paths(), &wt.team_dir, None, "umbratic: lead edits", &context.copy_ignored).await.map(|_| ())
    }

    pub(super) fn worktrees(&self) -> worktrees::Worktrees<'_> {
        worktrees::Worktrees { paths: self.paths(), store: &self.store, data_dir: &self.data_dir }
    }

    /// The channel's worktree on its branch: made for `access` that writes, and only found for one that reads.
    /// `None` for a folder that is not a git repository, or one whose channel has no branch yet to read.
    pub(super) async fn team_worktree(&self, context: &Context, access: Access) -> Answer<Option<ActiveWorktree>> {
        let stored = self.store.channel(&context.channel_id)?;
        let repo_lock = self.repo_lock_for_folder(self.paths(), &context.folder).await;
        let _repo = repo_lock.lock().await;
        worktrees::ensure_team_worktree(self.worktrees(), &context.folder, &stored, access, &context.copy_ignored).await
    }

    /// Starts the lead of a channel on a fresh session when its seat changed (another CLI or model).
    pub(super) fn fresh_lead(&self, context: &Context) {
        let lead = &context.team[0];
        let id = &context.channel_id;
        let Ok(data) = self.store.snapshot_data(SETTINGS, CURRENT) else { return };
        let Some(kept) = data.lead_sessions.get(id) else { return };
        let other_cli = kept.iter().any(|provider| provider != lead.provider.as_str());
        let other_model = self.store.session_info(id, LEAD, lead.provider).ok().flatten().is_some_and(|info| info.model != lead.model);
        if !(other_cli || other_model) {
            return;
        }
        let _ = self.store.clear_session(id, LEAD);
        held(&self.handoffs).remove(id);
        let usage = ContextUsage { used: 0, window: self.context_window(lead.provider, &lead.model), cached: 0, compacting: false, has_session: false };
        held(&self.contexts).insert(id.clone(), KeptContext { provider: lead.provider, model: lead.model.clone(), usage: usage.clone() });
        self.emit_context(id, &usage);
    }

    /// What a channel's lead is told at the start of a session: its role, its open tasks and the conversation so far.
    pub(super) fn lead_brief(&self, context: &Context, cwd: &Path) -> String {
        let id = &context.channel_id;
        let boundary = self.store.channel(id).ok().map_or(0, |stored| stored.session_boundary_seq);
        let newest = self.store.newest(id).unwrap_or(0);
        let messages = self.store.main_messages_between(id, boundary, newest, 24).unwrap_or_default();
        let recent = handoff::build_bounded_handoff(None, &messages, None);
        let open_tasks: Vec<String> = self
            .store
            .tasks(id)
            .unwrap_or_default()
            .iter()
            .filter(|kept| tasks::unfinished(kept.task.status))
            .map(|kept| {
                let status = match kept.task.status {
                    TaskStatus::Waiting => "waiting",
                    TaskStatus::Paused => "paused at a usage limit",
                    TaskStatus::Queued => "queued",
                    TaskStatus::Reviewing => "reviewing",
                    TaskStatus::Working | TaskStatus::Done | TaskStatus::Failed | TaskStatus::Stopped => "working",
                };
                format!("- {}: {}, {status}", team::named_task(&kept.task.id, &kept.task.title), kept.task.handle)
            })
            .collect();
        team::lead_brief(&team::LeadBrief {
            person: &context.person,
            channel: &context.channel_name,
            folder: &cwd.display().to_string(),
            extra_folders: &context.extra_folders,
            team: &context.team,
            open_tasks: &open_tasks,
            recent: &recent,
            skills: &skills::list(&self.skills_folder()),
            offline: &offline(&context.team, context.access, context.internet),
            notes: &self.notes_for(id),
            big_jobs: self.settings().map(|settings| settings.big_jobs).unwrap_or_default(),
        })
    }

    /// The notes of the project a chat is in, as they are now.
    pub(super) fn notes_for(&self, channel_id: &str) -> String {
        self.store.channel(channel_id).and_then(|stored| self.store.project(&stored.project_id)).map(|project| project.notes).unwrap_or_default()
    }

    /// The pictures a reply shows, each kept with it: files named from the folder the agent works in, or in full.
    pub(super) fn shown_in(&self, context: &Context, body: &str) -> Vec<MessageImage> {
        let home = providers::home();
        team::pictures(body)
            .into_iter()
            .take(MOST_SHOWN)
            .filter_map(|address| {
                let from_home = address.strip_prefix("~/").map(|rest| home.join(rest));
                let mut places = from_home.into_iter().chain([&context.team_cwd, &context.folder].into_iter().map(|folder| folder.join(&address)));
                let path = places.find(|path| path.is_file())?;
                if crate::videos::is_video(&path) {
                    return self.store.keep_video(&context.channel_id, &path, &address);
                }
                self.store.keep_shown(&context.channel_id, path, &address)
            })
            .collect()
    }

    /// What the person asked of a channel's lead that its tasks worked on, oldest first.
    pub(super) fn requested(&self, channel_id: &str) -> Vec<String> {
        let asked_at = self.store.latest_main_seq_before(channel_id, USER, i64::MAX).unwrap_or(0);
        let newest = self.store.newest(channel_id).unwrap_or(0);
        let since =
            held(&self.asked_since).get(channel_id).copied().unwrap_or_else(|| self.store.latest_main_seq_before(channel_id, LEAD, asked_at).unwrap_or(0));
        let asked = |since: i64, upto: i64| -> Vec<String> {
            self.store
                .main_messages_between(channel_id, since, upto, 24)
                .unwrap_or_default()
                .into_iter()
                .filter_map(|message| {
                    if message.kind == MessageKind::Message && message.from == USER {
                        Some(message.body)
                    } else if message.kind == MessageKind::Automation {
                        serde_json::from_str::<Value>(&message.body).ok().and_then(|body| body["prompt"].as_str().map(str::to_owned))
                    } else {
                        None
                    }
                })
                .collect()
        };
        let found = asked(since, newest);
        if found.is_empty() {
            asked(asked_at - 1, asked_at)
        } else {
            found
        }
    }

    /// The lead at work: one turn on everything that reached it, then another on what reached it meanwhile, until
    /// nothing is left. `interrupt` ends a turn early: the next one starts on what waits, in the same session.
    async fn run(self: Arc<Self>, context: Arc<Context>, mut items: Vec<Item>, cancel: Arc<Notify>, interrupt: Arc<Notify>) {
        let _run_guard = RunGuard { engine: self.clone(), channel_id: context.channel_id.clone(), cancel: cancel.clone() };
        let context = if context.direct && context.want_worktrees {
            match self.team_worktree(&context, context.access).await {
                Ok(Some(wt)) => Arc::new(Context { team_cwd: wt.team_cwd(), worktree: Some(wt), ..(*context).clone() }),
                Ok(None) => context,
                Err(error) => {
                    self.say_lead(&context, MessageKind::Error, &error, None);
                    let _ = self.finish(&context.channel_id);
                    return self.changed_channel(&context.channel_id);
                }
            }
        } else {
            context
        };
        let grant_peer_chain: Arc<Mutex<Vec<String>>> = Arc::new(Mutex::new(Vec::new()));
        let port = match self.ensure_bridge_listener().await {
            Ok(port) => port,
            Err(error) => {
                self.say_lead(&context, MessageKind::Error, &error, None);
                let _ = self.finish(&context.channel_id);
                return self.changed();
            }
        };
        let token = crate::link::fresh_token();
        let mut context = Arc::new(Context { bridge: Some((port, token.clone())), ..(*context).clone() });
        let grant =
            BridgeGrant { context: context.clone(), cancel: cancel.clone(), subagent_seq: Arc::new(AtomicUsize::new(0)), peer_chain: grant_peer_chain.clone() };
        held(&self.bridge_grants).insert(token.clone(), grant);
        let bridge_guard = BridgeGrantGuard { engine: self.clone(), token };

        let mut first = true;
        loop {
            let (prompt, images, mut pending, mut peer_waiters) = self.assemble_lead_turn(&context, items, first, &grant_peer_chain);
            first = false;
            let newest_before = self.store.newest(&context.channel_id).unwrap_or(0);
            if !context.direct {
                let team = self.fresh_team(&context);
                if team != context.team {
                    context = Arc::new(Context { team, ..(*context).clone() });
                    held(&self.bridge_grants).entry(bridge_guard.token.clone()).and_modify(|g| g.context = context.clone());
                }
            }
            let lead = context.team[0].clone();
            let place = if context.worktree.is_some() { Place::TeamWorktree(context.team_cwd.clone()) } else { Place::Folder(context.team_cwd.clone()) };
            let outcome = self.execute_turn(&context, TurnKind::Lead { interrupt: &interrupt }, (&place, &lead, &cancel), (&prompt, &images)).await;
            *held(&grant_peer_chain) = Vec::new();
            match outcome {
                TurnOutcome::Stopped => return,
                TurnOutcome::Limited { until, .. } => {
                    pending.extend(self.finish(&context.channel_id).into_iter().map(|item| (item.text, item.person)));
                    return self.pause_lead(&context.channel_id, lead.provider, until, pending);
                }
                TurnOutcome::Answered(turned) => self.finish_lead_reply(&context, turned, (false, newest_before), &mut peer_waiters).await,
                TurnOutcome::Asks(turned) => self.finish_lead_reply(&context, turned, (true, newest_before), &mut peer_waiters).await,
                TurnOutcome::Failed(error) => {
                    for tx in peer_waiters.drain(..) {
                        let _ = tx.send(Err(error.clone()));
                    }
                    self.say_lead(&context, MessageKind::Error, &error, None);
                }
            }
            items = self.finish(&context.channel_id);
            if items.is_empty() {
                return self.changed_channel(&context.channel_id);
            }
            self.changed_channel(&context.channel_id);
        }
    }

    fn assemble_lead_turn(
        &self,
        context: &Context,
        mut items: Vec<Item>,
        first: bool,
        grant_peer_chain: &Arc<Mutex<Vec<String>>>,
    ) -> (String, Vec<MessageImage>, Vec<(String, bool)>, PeerWaiters) {
        let told = held(&self.later).remove(&context.channel_id).unwrap_or_default();
        items.splice(0..0, told.into_iter().map(|text| Item::plain(text, Vec::new(), false, None)));
        let (mut person, mut pending, mut peer_waiters, mut turn_chain, mut raw_items) =
            (false, Vec::with_capacity(items.len()), Vec::new(), Vec::new(), Vec::with_capacity(items.len()));
        for item in items {
            person |= item.person;
            pending.push((item.text.clone(), item.person));
            peer_waiters.extend(item.peer_reply);
            for hop in item.peer_chain {
                if !turn_chain.contains(&hop) {
                    turn_chain.push(hop);
                }
            }
            raw_items.push((item.text, item.images));
        }
        *held(grant_peer_chain) = turn_chain;
        let (texts, images) = split_waiting(raw_items);
        let prompt = if context.direct {
            if first {
                texts.join("\n\n")
            } else {
                team::followup_prompt(&texts)
            }
        } else if person {
            // Asked with no task open, it is new work: what the person writes from here on is what it is for.
            let open = self.store.tasks(&context.channel_id).unwrap_or_default().iter().any(|kept| tasks::unfinished(kept.task.status));
            if !open {
                let said = self.store.latest_main_seq_before(&context.channel_id, LEAD, i64::MAX).unwrap_or(0);
                held(&self.asked_since).insert(context.channel_id.clone(), said);
            }
            texts.join("\n\n")
        } else {
            let active_handles: HashSet<String> =
                held(&self.activity).iter().filter(|d| d.channel_id == context.channel_id && d.working).map(|d| d.handle.clone()).collect();
            let still_working: Vec<String> = self
                .store
                .tasks(&context.channel_id)
                .unwrap_or_default()
                .into_iter()
                .filter_map(|kept| {
                    let tail = match kept.task.status {
                        TaskStatus::Queued => "queued",
                        TaskStatus::Reviewing => "reviewing",
                        TaskStatus::Paused => &kept.task.handle,
                        TaskStatus::Working if active_handles.contains(&kept.task.handle) => &kept.task.handle,
                        TaskStatus::Working | TaskStatus::Waiting | TaskStatus::Done | TaskStatus::Failed | TaskStatus::Stopped => return None,
                    };
                    Some(format!("- {}: {tail}", team::named_task(&kept.task.id, &kept.task.title)))
                })
                .collect();
            let asked = if still_working.is_empty() { self.requested(&context.channel_id) } else { Vec::new() };
            team::wake_prompt(&texts.join("\n\n"), &context.person, &still_working, &asked)
        };
        (prompt, images, pending, peer_waiters)
    }

    async fn finish_lead_reply(
        &self,
        context: &Context,
        Turned { reply, speed, suggestion, .. }: Turned,
        (waits, newest_before): (bool, i64),
        peer_waiters: &mut PeerWaiters,
    ) {
        // With its answers told as they came, the reply may be empty: they are what the peer hears.
        if !peer_waiters.is_empty() {
            let answer = if reply.trim().is_empty() { self.told_since(&context.channel_id, newest_before) } else { reply.clone() };
            for tx in peer_waiters.drain(..) {
                let _ = tx.send(Ok(answer.clone()));
            }
        }
        if context.direct {
            let _ = self.snapshot_team(context).await;
        }
        // A channel's lead says only what the person needs to hear: `NOTHING` is not shown.
        let spoken = if context.direct { reply.trim().to_owned() } else { team::spoken(&reply) };
        let said = if spoken.is_empty() { None } else { self.say_lead(context, MessageKind::Message, &spoken, speed) };
        if let (Some(said), Some(suggestion)) = (&said, &suggestion) {
            let _ = self.store.set_suggestion(&context.channel_id, said.seq, suggestion);
        }
        let started = held(&self.runs)
            .get_mut(&context.channel_id)
            .filter(|run| run.id == context.run_id)
            .map(|run| std::mem::take(&mut run.started))
            .unwrap_or_default();
        let root = said
            .as_ref()
            .map(|said| said.seq)
            .or_else(|| self.store.latest_main_seq_before(&context.channel_id, LEAD, i64::MAX).ok().filter(|seq| *seq > newest_before));
        if let Some(root) = root {
            for id in started {
                let _ = self.store.set_task_root(&context.channel_id, &id, root);
                self.task_changed(&context.channel_id, &id);
            }
        }
        if let (true, false, Some(wt)) = (context.direct, waits || self.has_waiting(&context.channel_id), &context.worktree) {
            self.finalize_run_landing(&context.channel_id, &context.run_id, wt).await;
        }
    }
}
