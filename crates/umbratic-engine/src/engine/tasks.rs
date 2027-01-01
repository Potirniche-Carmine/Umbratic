//! Background tasks: starting, queuing, dispatching, worker loop, finishing, background review, messaging, and stopping.

use super::*;
use turns::{Place, TurnKind, TurnOutcome};

/// A task's worker at work.
pub(super) struct Worker {
    pub task: JoinHandle<()>,
    /// What was written to it since its turn started, for its next turn in the same session.
    pub queued: Vec<(String, Vec<MessageImage>)>,
    pub cancel: Arc<Notify>,
}

pub(super) struct ActiveReview {
    pub task: JoinHandle<()>,
    pub cancel: Arc<Notify>,
}

/// The run a task's thread and its agents' logs are kept under.
pub(super) fn task_run(id: &str) -> String {
    format!("task-{id}")
}

/// Whether a task is still to be finished (running, waiting, paused, queued, or being reviewed).
pub(super) fn unfinished(status: TaskStatus) -> bool {
    matches!(status, TaskStatus::Working | TaskStatus::Waiting | TaskStatus::Paused | TaskStatus::Queued | TaskStatus::Reviewing)
}

/// Whether a task currently holds a worker seat. Queued tasks have not claimed a seat yet, and Reviewing tasks have
/// already released their worker seat so the next queued task can start immediately.
pub(super) fn occupies_seat(status: TaskStatus) -> bool {
    matches!(status, TaskStatus::Working | TaskStatus::Waiting | TaskStatus::Paused)
}

/// Frees a task's seat in `workers` however its work ends, unless another worker took the task since.
struct Done<'a> {
    engine: &'a Engine,
    key: &'a TaskKey,
    cancel: &'a Arc<Notify>,
}

impl Done<'_> {
    fn take(&self, free: bool) -> Vec<(String, Vec<MessageImage>)> {
        let mut workers = held(&self.engine.workers);
        let Some(worker) = workers.get_mut(self.key).filter(|w| Arc::ptr_eq(&w.cancel, self.cancel)) else { return Vec::new() };
        let queued = std::mem::take(&mut worker.queued);
        if free && queued.is_empty() {
            workers.remove(self.key);
            drop(workers);
            self.engine.changed_channel(&self.key.0);
        }
        queued
    }
}

impl Drop for Done<'_> {
    fn drop(&mut self) {
        while !self.take(true).is_empty() {}
    }
}

struct ReviewGuard<'a> {
    engine: &'a Engine,
    key: &'a TaskKey,
    cancel: &'a Arc<Notify>,
}

impl Drop for ReviewGuard<'_> {
    fn drop(&mut self) {
        let removed = {
            let mut reviews = held(&self.engine.reviews);
            if reviews.get(self.key).is_some_and(|entry| Arc::ptr_eq(&entry.cancel, self.cancel)) {
                reviews.remove(self.key);
                true
            } else {
                false
            }
        };
        if removed {
            self.engine.changed_channel(&self.key.0);
        }
    }
}

async fn abort_entry(cancel: Arc<Notify>, task: JoinHandle<()>) {
    cancel.notify_waiters();
    task.abort();
    let _ = tokio::time::timeout(Duration::from_secs(3), task).await;
}

impl Engine {
    /// Shows a task as it is now.
    pub(super) fn task_changed(&self, channel_id: &str, id: &str) {
        if self.events.receiver_count() == 0 {
            return;
        }
        if let Ok(Some(kept)) = self.store.task(channel_id, id) {
            self.emit("task", &kept.task);
        }
        self.changed_channel(channel_id);
    }

    /// A task that can still be worked on: one not done and not stopped.
    pub(super) fn task_to_go_on(&self, channel_id: &str, id: &str) -> Answer<StoredTask> {
        let id = id.trim().trim_start_matches('#');
        let kept = self.store.task(channel_id, id)?.ok_or_else(|| format!("There is no task {id} in this channel."))?;
        if matches!(kept.task.status, TaskStatus::Done | TaskStatus::Stopped) {
            return Err(format!("{} is over: start a new task for more.", team::named_task(&kept.task.id, &kept.task.title)));
        }
        Ok(kept)
    }

    /// Keeps a message in a task's thread and shows it.
    fn say_in_task(
        &self,
        kept: &StoredTask,
        (from, to): (&str, &str),
        (kind, body): (MessageKind, &str),
        (verdict, author): (Option<Verdict>, Option<Author>),
    ) {
        let run_id = task_run(&kept.task.id);
        let draft =
            Draft { kind, verdict, author, thread: Some(&kept.task.id), ..turns::draft(&kept.task.channel_id, &run_id, from, vec![to.to_owned()], body) };
        if self.post_message(draft).is_some() {
            self.task_changed(&kept.task.channel_id, &kept.task.id);
        }
    }

    /// Ends a task: its seat is free again, and what a writing one left in its seat's worktree goes with its next task.
    pub(super) fn end_task(&self, kept: &StoredTask, status: TaskStatus) {
        let channel_id = &kept.task.channel_id;
        if status != TaskStatus::Done && kept.task.writes && kept.worktree.is_some() {
            let _ = self.store.set_seat_state(channel_id, &kept.task.handle, SeatState::Clean, None);
        }
        held(&self.baselines).remove(&(channel_id.clone(), kept.task.id.clone()));
        let _ = self.store.set_task_status(channel_id, &kept.task.id, status);
        self.task_changed(channel_id, &kept.task.id);
    }

    /// What a worker on a task is told in a fresh session, on a CLI that has not seen the task: its brief, the thread
    /// so far, and what is changed in its folder already.
    pub(super) async fn task_handoff(&self, context: &Context, kept: &StoredTask) -> String {
        let (brief, stands) = self.task_so_far(context, kept).await;
        team::carry_on(&brief, &stands)
    }

    fn task_brief(&self, context: &Context, kept: &StoredTask, cwd: &Path, skills: &[SkillText]) -> String {
        let folder = cwd.display().to_string();
        let place = if !kept.task.writes {
            team::TaskFolder::Read(&folder)
        } else if kept.worktree.is_some() {
            team::TaskFolder::Worktree(&folder)
        } else {
            team::TaskFolder::Shared(&folder)
        };
        team::worker_brief(&kept.task.handle, place, &context.extra_folders, &self.notes_for(&context.channel_id), (&kept.task.request, skills))
    }

    /// A task's brief, and where it stands: the thread so far and what is changed in its folder already.
    async fn task_so_far(&self, context: &Context, kept: &StoredTask) -> (String, String) {
        let (place, _) = Place::for_task(self, context, kept).await;
        let cwd = place.cwd();
        // A skill removed since the task started is left out.
        let folder = self.skills_folder();
        let given: Vec<SkillText> = kept.skills.iter().filter_map(|name| skills::get(&folder, name).ok()).collect();
        let brief = self.task_brief(context, kept, cwd, &given);
        let thread: Vec<Message> = self
            .store
            .thread_messages(&context.channel_id, &kept.task.id)
            .unwrap_or_default()
            .into_iter()
            .filter(|message| !matches!(message.kind, MessageKind::Moved | MessageKind::Task))
            .collect();
        let stat = if kept.task.writes {
            let since: Vec<&str> = ["diff", "--stat"].into_iter().chain(kept.base.as_deref()).collect();
            self.paths().git(cwd, &since).await.ok().filter(|out| out.success).map(|out| out.stdout).filter(|s| !s.trim().is_empty())
        } else {
            None
        };
        (brief, handoff::build_bounded_handoff(None, &thread, stat.as_deref()))
    }

    fn fail_task(&self, context: &Context, kept: &StoredTask, error: &str, author: Option<Author>) -> Item {
        self.say_in_task(kept, (&kept.task.handle, LEAD), (MessageKind::Error, error), (None, author));
        self.end_task(kept, TaskStatus::Failed);
        Item::plain(team::worker_failed(&kept.task.handle, &team::named_task(&kept.task.id, &kept.task.title), &context.person), Vec::new(), false, None)
    }

    fn record_started_task(&self, context: &Context, task_id: &str) {
        if let Some(run) = held(&self.runs).get_mut(&context.channel_id).filter(|run| run.id == context.run_id) {
            run.started.push(task_id.to_owned());
        }
    }

    fn enqueue_task(
        &self,
        context: &Context,
        agent: &Agent,
        (title, prompt, writes, root): (&str, &str, bool, i64),
        skill_names: &[String],
    ) -> Answer<StoredTask> {
        let kept = self.store.add_queued_task(&context.channel_id, &agent.handle, title, writes, prompt, &Author::from(agent), root, skill_names)?;
        self.record_started_task(context, &kept.task.id);
        self.task_changed(&context.channel_id, &kept.task.id);
        Ok(kept)
    }

    /// The lead starts a task: picks a free worker seat immediately, or enqueues the task when all seats are busy
    /// (with `worker` omitted) so it dispatches automatically as soon as any worker finishes.
    pub(super) async fn start_task(
        self: &Arc<Self>,
        context: &Arc<Context>,
        (title, prompt): (&str, &str),
        (writes, worker): (bool, Option<&str>),
        skill_names: &[String],
    ) -> Answer<String> {
        let title: String = title.trim().chars().take(80).collect::<String>().trim().to_owned();
        let prompt = prompt.trim();
        if title.is_empty() || prompt.is_empty() {
            return Err("A task needs a title and a prompt.".to_owned());
        }
        let length = prompt.chars().count();
        if length > MAX_TASK_PROMPT {
            return Err(format!(
                "That prompt is {length} characters, and a task's prompt can be at most {MAX_TASK_PROMPT}: keep the context pack focused on the files and lines needed."
            ));
        }
        let team = self.fresh_team(context);
        let workers: Vec<&Agent> = team.iter().filter(|agent| agent.role == Role::Worker).collect();
        if workers.is_empty() {
            return Err("This team has no workers, so it cannot start tasks.".to_owned());
        }
        if writes && context.access == Access::Read {
            return Err("This team only reads, so a task cannot write.".to_owned());
        }
        let task_skills = self.task_skills(skill_names)?;
        let skill_names: Vec<String> = task_skills.iter().map(|skill| skill.name.clone()).collect();
        let tasks = self.store.tasks(&context.channel_id)?;
        let open: Vec<&StoredTask> = tasks.iter().filter(|kept| unfinished(kept.task.status)).collect();
        let seat_busy = |handle: &str| open.iter().find(|kept| kept.task.handle == handle && occupies_seat(kept.task.status));
        let named = |kept: &StoredTask| team::named_task(&kept.task.id, &kept.task.title);

        let chosen = match worker.map(|name| name.trim().trim_start_matches('@').to_ascii_lowercase()) {
            Some(name) => {
                let Some(agent) = workers.iter().find(|agent| agent.handle == name) else {
                    let handles: Vec<&str> = workers.iter().map(|agent| agent.handle.as_str()).collect();
                    return Err(format!("There is no {name} on this team. Its workers are {}.", handles.join(", ")));
                };
                if let Some(kept) = seat_busy(&agent.handle) {
                    return Err(format!("{name} is busy with {}.", named(kept)));
                }
                Some(*agent)
            }
            None => workers.iter().find(|agent| seat_busy(&agent.handle).is_none()).copied(),
        };

        let root = self.store.latest_main_seq_before(&context.channel_id, LEAD, i64::MAX)?;
        let Some(agent) = chosen else {
            let provisional = workers[open.iter().filter(|kept| kept.task.status == TaskStatus::Queued).count() % workers.len()];
            let kept = self.enqueue_task(context, provisional, (&title, prompt, writes, root), &skill_names)?;
            return Ok(format!("Queued {} (all workers busy; it will start automatically as soon as a worker is free).", named(&kept)));
        };

        let wt = if writes { self.team_worktree(context, context.access).await? } else { None };
        if writes && wt.is_none() {
            if let Some(existing) = open.iter().find(|kept| kept.task.writes && kept.task.status != TaskStatus::Queued) {
                if worker.is_some() {
                    return Err(format!(
                        "{} is not a git repository, so one writing task works in it at a time, and {} is writing there now.",
                        context.folder.display(),
                        named(existing)
                    ));
                }
                let kept = self.enqueue_task(context, agent, (&title, prompt, writes, root), &skill_names)?;
                return Ok(format!("Queued {} (waiting for {} to finish writing in this non-git folder).", named(&kept), named(existing)));
            }
        }

        let kept = self.store.add_task(&context.channel_id, &agent.handle, &title, writes, prompt, &Author::from(agent), root, &skill_names)?;
        self.record_started_task(context, &kept.task.id);
        if let Err(error) = self.launch_task(context, kept.clone(), agent, (wt, &task_skills)).await {
            self.end_task(&kept, TaskStatus::Failed);
            return Err(error);
        }
        Ok(format!("Started {} on {}.", named(&kept), agent.handle))
    }

    /// Prepares a task's worktree (if writing), posts its prompt to the task thread, and starts its worker turn.
    async fn launch_task(
        self: &Arc<Self>,
        context: &Arc<Context>,
        mut kept: StoredTask,
        agent: &Agent,
        (wt, task_skills): (Option<ActiveWorktree>, &[SkillText]),
    ) -> Answer<()> {
        if kept.task.writes {
            if let Some(wt) = wt {
                let dir = {
                    let merge_lock = self.merge_lock(&context.channel_id);
                    let _merge = merge_lock.lock().await;
                    let repo_lock = self.repo_lock(&wt.repo_root);
                    let _repo = repo_lock.lock().await;
                    // What the lead or the person committed since the last task is there for this one to build on.
                    worktrees::catch_up(self.paths(), &wt.team_dir, &format!("refs/heads/{}", wt.base_branch)).await;
                    worktrees::prepare_worker_worktree(self.worktrees(), &wt, &context.channel_id, &agent.handle, &context.copy_ignored).await?
                };
                let head = self.paths().git(&dir, &["rev-parse", "HEAD"]).await?;
                let (cwd, base) = (wt.seat_cwd(&dir).display().to_string(), head.stdout.trim().to_owned());
                self.store.set_task_worktree(&context.channel_id, &kept.task.id, Some(&cwd), Some(&base))?;
                (kept.worktree, kept.base) = (Some(cwd), Some(base));
            } else {
                let baseline = worktrees::capture_direct_baseline(self.paths(), &context.folder).await;
                held(&self.baselines).insert((context.channel_id.clone(), kept.task.id.clone()), baseline);
            }
        }
        let lead_author = self.fresh_team(context).first().map(Author::from);
        self.task_changed(&context.channel_id, &kept.task.id);
        self.say_in_task(&kept, (LEAD, &agent.handle), (MessageKind::Task, &kept.task.request), (None, lead_author));
        let (place, _) = Place::for_task(self, context, &kept).await;
        let brief = self.task_brief(context, &kept, place.cwd(), task_skills);
        self.tell_worker(context.clone(), &kept, (brief, Vec::new(), true));
        Ok(())
    }

    /// Dispatches any queued tasks in `context.channel_id` onto newly freed worker seats, FIFO.
    pub(super) async fn dispatch_queued(self: &Arc<Self>, context: &Arc<Context>) {
        let workers: Vec<Agent> = self.fresh_team(context).into_iter().filter(|agent| agent.role == Role::Worker).collect();
        if workers.is_empty() {
            return;
        }
        loop {
            let Ok(tasks) = self.store.tasks(&context.channel_id) else { return };
            let open: Vec<&StoredTask> = tasks.iter().filter(|kept| unfinished(kept.task.status)).collect();
            let Some(free_agent) =
                workers.iter().find(|agent| !open.iter().any(|kept| kept.task.handle == agent.handle && occupies_seat(kept.task.status))).cloned()
            else {
                return;
            };
            let has_direct_writer = open.iter().any(|kept| kept.task.writes && kept.task.status != TaskStatus::Queued);
            let mut cached_wt: Option<Option<ActiveWorktree>> = None;
            let mut next_pick = None;
            for candidate in open.iter().copied().filter(|kept| kept.task.status == TaskStatus::Queued) {
                if !candidate.task.writes {
                    next_pick = Some((candidate.clone(), None));
                    break;
                }
                let wt = match &cached_wt {
                    Some(wt) => wt.clone(),
                    None => cached_wt.insert(self.team_worktree(context, context.access).await.ok().flatten()).clone(),
                };
                if wt.is_some() || !has_direct_writer {
                    next_pick = Some((candidate.clone(), wt));
                    break;
                }
            }
            let Some((mut picked, wt)) = next_pick else { return };
            let author = Author::from(&free_agent);
            if self.store.assign_task_worker(&context.channel_id, &picked.task.id, &free_agent.handle, &author).is_err() {
                return;
            }
            (picked.task.handle, picked.task.author, picked.task.status) = (free_agent.handle.clone(), author, TaskStatus::Working);
            let task_skills = self.task_skills(&picked.skills).unwrap_or_default();
            if let Err(error) = self.launch_task(context, picked.clone(), &free_agent, (wt, &task_skills)).await {
                let item = self.fail_task(context, &picked, &error, Some(Author::from(&free_agent)));
                self.tell_lead(&context.channel_id, item);
            }
        }
    }

    /// Gives a task's worker what was written to it: in the turn after the one under way, or in a turn of its own
    /// in the task's session. `briefed` when the text holds the task's brief. True when it waits for the turn under way.
    pub(super) fn tell_worker(self: &Arc<Self>, context: Arc<Context>, kept: &StoredTask, (text, images, briefed): (String, Vec<MessageImage>, bool)) -> bool {
        let key = (kept.task.channel_id.clone(), kept.task.id.clone());
        let mut workers = held(&self.workers);
        if let Some(worker) = workers.get_mut(&key) {
            worker.queued.push((text, images));
            return true;
        }
        if kept.task.status != TaskStatus::Working {
            let _ = self.store.set_task_status(&key.0, &key.1, TaskStatus::Working);
        }
        let cancel = Arc::new(Notify::new());
        let task = tokio::spawn(self.clone().work(context, key.1.clone(), (text, images, briefed), cancel.clone()));
        workers.insert(key.clone(), Worker { task, queued: Vec::new(), cancel });
        drop(workers);
        self.task_changed(&key.0, &key.1);
        self.changed_channel(&key.0);
        false
    }

    /// The lead can change workers during a turn. The old worker's session cannot follow the task to another CLI.
    pub(super) fn worker_now(&self, context: &Context, kept: &mut StoredTask) -> Answer<Agent> {
        let task = &mut kept.task;
        let agent =
            self.fresh_team(context).into_iter().find(|a| a.handle == task.handle).ok_or_else(|| format!("{} is no longer on the team.", task.handle))?;
        if let Some(seat) = &kept.seat {
            return Ok(Agent {
                name: providers::agent_name(seat.provider),
                provider: seat.provider,
                model: seat.model.clone(),
                effort: seat.effort.clone(),
                fast: seat.fast,
                ..agent
            });
        }
        let author = Author::from(&agent);
        if (author.provider, &author.model, &author.effort) != (task.author.provider, &task.author.model, &task.author.effort) {
            self.store.set_task_session(&task.channel_id, &task.id, None)?;
            self.store.set_task_seat(&task.channel_id, &task.id, None, &author)?;
            kept.session = None;
            task.author = author;
            self.task_changed(&task.channel_id, &task.id);
        }
        Ok(agent)
    }

    /// A task's worker at work: a turn on what it was given, then one on what was written to it meanwhile, until
    /// nothing is left. Its last reply is its report to the lead.
    async fn work(
        self: Arc<Self>,
        context: Arc<Context>,
        task_id: String,
        (mut prompt, mut images, mut briefed): (String, Vec<MessageImage>, bool),
        cancel: Arc<Notify>,
    ) {
        let channel_id = context.channel_id.clone();
        let key = (channel_id.clone(), task_id.clone());
        let done = Done { engine: &self, key: &key, cancel: &cancel };
        loop {
            let Ok(Some(mut kept)) = self.store.task(&channel_id, &task_id) else { return };
            let named = team::named_task(&kept.task.id, &kept.task.title);
            let agent = match self.worker_now(&context, &mut kept) {
                Ok(agent) => agent,
                Err(error) => {
                    let item = self.fail_task(&context, &kept, &error, None);
                    self.tell_lead(&channel_id, item);
                    return;
                }
            };
            // A worker with no session of the task, as when its first turn failed, does not know what it was asked.
            if !briefed && kept.session.as_deref().is_none_or(|session| !self.kept(&agent, session)) {
                let (brief, stands) = self.task_so_far(&context, &kept).await;
                prompt = team::start_over(&brief, &stands, &prompt);
            }
            let (place, access) = Place::for_task(&self, &context, &kept).await;
            let kind = TurnKind::Task { task_id: &kept.task.id, access, session: kept.session.as_deref(), is_review: false };
            let (turned, asks) = match self.execute_turn(&context, kind, (&place, &agent, &cancel), (&prompt, &images)).await {
                TurnOutcome::Stopped => return,
                TurnOutcome::Limited { until, error } => return self.pause_task(&kept, until, &error),
                TurnOutcome::Failed(error) => {
                    let item = self.fail_task(&context, &kept, &error, Some(Author::from(&agent)));
                    self.dispatch_queued(&context).await;
                    self.tell_lead(&channel_id, item);
                    return;
                }
                TurnOutcome::Answered(turned) => (turned, false),
                TurnOutcome::Asks(turned) => (turned, true),
            };
            if let Some(session) = turned.session.as_deref() {
                let _ = self.store.set_task_session(&channel_id, &task_id, Some(session));
            }
            self.say_in_task(&kept, (&agent.handle, LEAD), (MessageKind::Report, &turned.reply), (None, Some(Author::from(&agent).at(turned.speed))));
            let mut queued = done.take(false);
            if queued.is_empty() {
                let _ = self.store.set_task_status(&channel_id, &task_id, TaskStatus::Waiting);
                self.task_changed(&channel_id, &task_id);
                self.tell_lead(&channel_id, Item::plain(team::worker_report(&agent.handle, &named, &turned.reply, asks), Vec::new(), false, None));
                queued = done.take(true);
                if queued.is_empty() {
                    return;
                }
                let _ = self.store.set_task_status(&channel_id, &task_id, TaskStatus::Working);
                self.task_changed(&channel_id, &task_id);
            }
            let (texts, next_images) = split_waiting(queued);
            (prompt, images, briefed) = (texts.join("\n\n"), next_images, false);
        }
    }

    /// The lead finishes a task: merges a writing task's work into the channel's branch and frees its worker seat
    /// immediately (auto-dispatching any queued task). If the team has a reviewer and there is a diff, review runs in
    /// the background and notifies the lead when it completes; otherwise the task lands and completes immediately.
    pub(super) async fn finish_task(self: &Arc<Self>, context: &Arc<Context>, task_id: &str) -> Answer<String> {
        let kept = self.task_to_go_on(&context.channel_id, task_id)?;
        let (channel_id, handle) = (&context.channel_id, &kept.task.handle);
        let named = team::named_task(&kept.task.id, &kept.task.title);
        if kept.task.status == TaskStatus::Queued {
            return Err(format!("{named} is still queued and has not started yet."));
        }
        if kept.task.status == TaskStatus::Reviewing {
            return Err(format!("{named} is already being reviewed in the background."));
        }
        if held(&self.workers).contains_key(&(channel_id.clone(), kept.task.id.clone())) {
            return Err(format!("{handle} is still working on {named}: finish it once it reports."));
        }
        let (mut diff, merged, brought) = self.collect_task_changes(context, &kept, &named).await?;
        let direct = if kept.worktree.is_none() { diff.clone() } else { None };
        // A task whose changes git refused, with nothing new since, was reviewed already: it only lands again.
        if kept.task.landing.as_ref().is_some_and(|landing| landing.status == TaskLandingStatus::Blocked) && !brought {
            diff = None;
        }
        if let (Some(_), Some(diff)) = (self.reviewer_now(context), diff) {
            let round = kept.reviews + 1;
            let _ = self.store.set_task_reviews(channel_id, &kept.task.id, round);
            let _ = self.store.set_task_status(channel_id, &kept.task.id, TaskStatus::Reviewing);
            self.task_changed(channel_id, &kept.task.id);
            let cwd = merged.as_ref().map_or_else(|| context.folder.clone(), ActiveWorktree::team_cwd);
            let key = (channel_id.clone(), kept.task.id.clone());
            let cancel = Arc::new(Notify::new());
            let review_task = tokio::spawn(self.clone().run_review(context.clone(), kept.clone(), (cwd, diff, direct, round), cancel.clone()));
            held(&self.reviews).insert(key, ActiveReview { task: review_task, cancel });
            self.changed_channel(channel_id);
            self.dispatch_queued(context).await;
            return Ok(format!("Merged {named} and sent its diff to {REVIEWER} in the background. {handle} is free for the next task."));
        }
        let mut said = format!("{named} is done.");
        self.conclude_task_landing(context, &kept, direct.as_ref(), &mut said).await?;
        Ok(said)
    }

    async fn collect_task_changes(
        &self,
        context: &Context,
        kept: &StoredTask,
        named: &str,
    ) -> Answer<(Option<worktrees::DiffReport>, Option<ActiveWorktree>, bool)> {
        if !kept.task.writes {
            return Ok((None, None, false));
        }
        let (channel_id, handle) = (&context.channel_id, &kept.task.handle);
        if kept.worktree.is_none() {
            let key = (channel_id.clone(), kept.task.id.clone());
            let mut diff = None;
            let baseline = held(&self.baselines).remove(&key);
            if let Some(baseline) = baseline {
                diff = worktrees::direct_changes_since(self.paths(), &context.folder, &baseline).await.ok().flatten();
                held(&self.baselines).insert(key, baseline);
            }
            return Ok((diff, None, false));
        }
        let wt = self.team_worktree(context, context.access).await?.ok_or_else(|| "The channel's worktree is gone.".to_owned())?;
        let dir = worktrees::seat_dir(&self.data_dir, channel_id, handle);
        let worker_ref = worktrees::seat_ref(channel_id, handle);
        let (outcome, before) = {
            let merge_lock = self.merge_lock(channel_id);
            let _merge = merge_lock.lock().await;
            let before = self.paths().git(&wt.team_dir, &["rev-parse", "HEAD"]).await?.stdout.trim().to_owned();
            worktrees::snapshot_seat(self.paths(), &dir, Some(&worker_ref), &format!("umbratic: {handle} work"), &context.copy_ignored).await?;
            let merged = worktrees::merge_worker_into_team(self.paths(), &wt, &dir, (handle, &worker_ref), &context.copy_ignored).await?;
            (merged, before)
        };
        let brought = match outcome {
            MergeOutcome::Conflict { files } => {
                let _ = self.store.set_seat_state(channel_id, handle, SeatState::Dirty, None);
                let _ = self.store.set_task_status(channel_id, &kept.task.id, TaskStatus::Waiting);
                self.task_changed(channel_id, &kept.task.id);
                return Err(format!(
                    "Bringing in {named} hit merge conflicts in {}. {handle}'s worktree has the channel's work merged into it, with conflict markers. \
                     The task is waiting: ask {handle} with `message_task` to resolve them, then call `finish_task` again.",
                    files.join(", ")
                ));
            }
            MergeOutcome::NoChanges => {
                let _ = self.store.set_seat_state(channel_id, handle, SeatState::Clean, None);
                false
            }
            MergeOutcome::Merged { head } => {
                let _ = self.store.set_seat_state(channel_id, handle, SeatState::Clean, Some(&head));
                self.store.set_task_land_range(channel_id, &kept.task.id, &before, &head)?;
                true
            }
        };
        let diff = match kept.base.as_deref() {
            Some(base) => worktrees::diff_since(self.paths(), &dir, base).await.ok().flatten(),
            None => None,
        };
        Ok((diff, Some(wt), brought))
    }

    /// Runs a task's review in the background while its worker seat is already free for queued work. Lands the task
    /// on PASS (or final check) and wakes the lead with a concise verdict. A reviewer changed meanwhile starts the
    /// check over; one turned off ends it, and the task lands unchecked.
    async fn run_review(
        self: Arc<Self>,
        context: Arc<Context>,
        kept: StoredTask,
        (cwd, diff, direct, round): (PathBuf, worktrees::DiffReport, Option<worktrees::DiffReport>, u32),
        cancel: Arc<Notify>,
    ) {
        let channel_id = context.channel_id.clone();
        let key = (channel_id.clone(), kept.task.id.clone());
        let named = team::named_task(&kept.task.id, &kept.task.title);
        let _guard = ReviewGuard { engine: &self, key: &key, cancel: &cancel };

        let prompt = format!(
            "{}\n\n{}",
            team::reviewer_brief(&cwd.display().to_string(), &context.extra_folders) + &team::project_notes(&self.notes_for(&channel_id)),
            team::completion_review_prompt(&kept.task.request, &diff.stat, &diff.diff, round as usize)
        );
        let place = if kept.worktree.is_some() { Place::TeamWorktree(cwd) } else { Place::Folder(cwd) };
        let reviewed = loop {
            let Some(reviewer) = self.reviewer_now(&context) else { break None };
            let kind = TurnKind::Task { task_id: &kept.task.id, access: Access::Read, session: None, is_review: true };
            tokio::select! {
                biased;
                _ = cancel.notified() => return,
                _ = self.reviewer_replaced(&context, &reviewer) => {}
                outcome = self.execute_turn(&context, kind, (&place, &reviewer, &cancel), (&prompt, &[])) => break Some((reviewer, outcome)),
            }
        };

        let mut said = match reviewed {
            None => format!("{named} is done; {REVIEWER} was turned off before it had checked it."),
            Some((_, TurnOutcome::Stopped)) => return,
            Some((reviewer, TurnOutcome::Answered(review) | TurnOutcome::Asks(review))) => {
                let verdict = team::verdict(&review.reply);
                self.say_in_task(
                    &kept,
                    (REVIEWER, LEAD),
                    (MessageKind::Review, &review.reply),
                    (Some(verdict), Some(Author::from(&reviewer).at(review.speed))),
                );
                if verdict == Verdict::Fail && round < REVIEW_ROUNDS {
                    let _ = self.store.set_task_status(&channel_id, &kept.task.id, TaskStatus::Waiting);
                    self.task_changed(&channel_id, &kept.task.id);
                    self.dispatch_queued(&context).await;
                    self.tell_lead(&channel_id, Item::plain(team::completion_rework_prompt(&review.reply, &kept.task.handle, &named), Vec::new(), false, None));
                    return;
                }
                match verdict {
                    // Keep the lead's context lean on PASS: full review prose stays in the task thread.
                    Verdict::Pass => format!("PASS: {named} is done."),
                    Verdict::Fail => format!("{named} is done after {round} checks, with what {REVIEWER} still found open:\n\n{}", review.reply),
                }
            }
            Some((reviewer, TurnOutcome::Limited { error, .. } | TurnOutcome::Failed(error))) => {
                self.say_in_task(&kept, (REVIEWER, LEAD), (MessageKind::Error, &error), (None, Some(Author::from(&reviewer))));
                format!("{named} is done; {REVIEWER} could not check it.")
            }
        };

        if let Err(error) = self.conclude_task_landing(&context, &kept, direct.as_ref(), &mut said).await {
            self.block_task_landing(&context, &kept, &error, &mut said);
        }
        self.tell_lead(&channel_id, Item::plain(said, Vec::new(), false, None));
    }

    /// Stops a task and its worker (or active background review).
    pub(super) async fn stop_task(&self, channel_id: &str, task_id: &str) -> Answer<StoredTask> {
        let kept = self.task_to_go_on(channel_id, task_id)?;
        let key = (channel_id.to_owned(), kept.task.id.clone());
        let handles = [held(&self.workers).remove(&key).map(|w| (w.cancel, w.task)), held(&self.reviews).remove(&key).map(|r| (r.cancel, r.task))];
        for (cancel, task) in handles.into_iter().flatten() {
            abort_entry(cancel, task).await;
        }
        self.end_task(&kept, TaskStatus::Stopped);
        self.changed_channel(channel_id);
        Ok(kept)
    }

    /// The lead writes to a task's worker.
    pub(super) async fn message_task(self: &Arc<Self>, context: &Arc<Context>, task_id: &str, body: &str) -> Answer<String> {
        let body = body.trim();
        if body.is_empty() {
            return Err("There is nothing to send.".to_owned());
        }
        let kept = self.task_to_go_on(&context.channel_id, task_id)?;
        let named = team::named_task(&kept.task.id, &kept.task.title);
        if kept.task.status == TaskStatus::Queued {
            return Err(format!("{named} is still queued and has not started yet."));
        }
        if kept.task.status == TaskStatus::Reviewing {
            return Err(format!("{named} is currently being reviewed: wait for the review to finish."));
        }
        let handle = &kept.task.handle;
        if kept.task.writes && kept.worktree.is_some() {
            let tasks = self.store.tasks(&context.channel_id)?;
            if let Some(other) = tasks.iter().find(|t| t.task.id != kept.task.id && t.task.handle == *handle && occupies_seat(t.task.status)) {
                return Err(format!(
                    "{handle} is currently busy with {}: wait for it to finish or start a new task on a free worker.",
                    team::named_task(&other.task.id, &other.task.title)
                ));
            }
            // Only re-sync the seat worktree if a previous `finish_task` already merged & cleaned it (reviewer rework).
            // Never reset while the worker has uncommitted in-progress edits (e.g., answering a mid-task `QUESTION:`).
            if kept.reviews > 0 {
                if let Some(wt) = self.team_worktree(context, context.access).await? {
                    let repo_lock = self.repo_lock(&wt.repo_root);
                    let _repo = repo_lock.lock().await;
                    let _ = worktrees::prepare_worker_worktree(self.worktrees(), &wt, &context.channel_id, handle, &context.copy_ignored).await?;
                }
            }
        }
        self.say_in_task(&kept, (LEAD, handle), (MessageKind::Message, body), (None, context.team.first().map(Author::from)));
        Ok(if self.tell_worker(context.clone(), &kept, (team::task_message(LEAD, body), Vec::new(), false)) {
            format!("{handle} is mid-turn: it reads this when its turn ends.")
        } else {
            format!("Sent to {handle}.")
        })
    }
}
