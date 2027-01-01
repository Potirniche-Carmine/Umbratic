//! Executing one agent turn (lead, worker, reviewer) or compacting a session, plus live activity and message posting.

use super::*;

/// Where an agent works for a turn, decided once.
pub(super) enum Place {
    /// The channel's own folder (channel lead, non-git task, or DM without worktrees).
    Folder(PathBuf),
    /// The channel's shared team worktree (DM with worktrees, read-only task on a git channel, or reviewer).
    TeamWorktree(PathBuf),
    /// A writing task's isolated worker worktree.
    TaskWorktree(PathBuf),
}

impl Place {
    pub fn cwd(&self) -> &Path {
        match self {
            Self::Folder(path) | Self::TeamWorktree(path) | Self::TaskWorktree(path) => path,
        }
    }

    pub async fn for_task(engine: &Engine, context: &Context, kept: &StoredTask) -> (Self, Access) {
        if !kept.task.writes {
            let cwd = if context.want_worktrees {
                worktrees::existing_team_cwd(engine.paths(), &engine.data_dir, &context.folder, &context.channel_id).await
            } else {
                None
            };
            return (cwd.map_or_else(|| Self::Folder(context.folder.clone()), Self::TeamWorktree), Access::Read);
        }
        (kept.worktree.as_ref().map_or_else(|| Self::Folder(context.folder.clone()), |p| Self::TaskWorktree(PathBuf::from(p))), context.access)
    }
}

/// What a completed turn produced: its reply, session id, generation speed, and optional next-message suggestion.
#[derive(Default)]
pub(super) struct Turned {
    pub reply: String,
    pub session: Option<String>,
    pub speed: Option<f64>,
    pub suggestion: Option<String>,
}

/// Every way an agent turn can end.
pub(super) enum TurnOutcome {
    Answered(Turned),
    Asks(Turned),
    Stopped,
    Limited { until: i64, error: String },
    Failed(String),
}

/// What differs between a lead turn, a worker turn, and a reviewer turn.
pub(super) enum TurnKind<'a> {
    Lead { interrupt: &'a Notify },
    Task { task_id: &'a str, access: Access, session: Option<&'a str>, is_review: bool },
}

/// The lead's turn while its CLI reads what the person writes as it goes. When the turn is over, what was written
/// and never read is what the lead reads next.
struct Live<'a> {
    engine: &'a Engine,
    channel_id: &'a str,
    run_id: &'a str,
    steering: Arc<Steering>,
}

impl<'a> Live<'a> {
    /// Each message the CLI reads updates the channel, so the person sees it read.
    fn start(engine: &'a Arc<Engine>, context: &'a Context) -> Self {
        let (weak, channel_id) = (Arc::downgrade(engine), context.channel_id.clone());
        let steering = Arc::new(Steering::told(move || {
            if let Some(engine) = weak.upgrade() {
                engine.changed_channel(&channel_id);
            }
        }));
        if let Some(run) = held(&engine.runs).get_mut(&context.channel_id).filter(|run| run.id == context.run_id) {
            run.live = Some(steering.clone());
        }
        Self { engine, channel_id: &context.channel_id, run_id: &context.run_id, steering }
    }
}

impl Drop for Live<'_> {
    fn drop(&mut self) {
        let (unread, read) = self.steering.end();
        let mut runs = held(&self.engine.runs);
        let Some(run) = runs.get_mut(self.channel_id).filter(|run| run.id == self.run_id) else { return };
        run.live = None;
        run.read.extend(read);
        run.waiting.splice(0..0, unread.into_iter().map(|w| Item::steered(w.body, w.images, w.id)));
    }
}

/// An agent shown as working for as long as its turn lasts, however the turn ends.
struct Working<'a> {
    engine: &'a Engine,
    channel_id: &'a str,
    handle: &'a str,
}

impl<'a> Working<'a> {
    fn start(engine: &'a Engine, channel_id: &'a str, handle: &'a str) -> Self {
        engine.doing(channel_id, handle, Some("Working".to_owned()));
        Self { engine, channel_id, handle }
    }
}

impl Drop for Working<'_> {
    fn drop(&mut self) {
        self.engine.emit_stream(self.channel_id, self.handle, "");
        self.engine.doing(self.channel_id, self.handle, None);
    }
}

/// What an agent's CLI asks the person in a turn, asked no longer once the turn is over, however it ends.
pub(super) struct Asks<'a> {
    pub engine: &'a Engine,
    pub channel_id: &'a str,
    pub handle: &'a str,
}

impl Drop for Asks<'_> {
    fn drop(&mut self) {
        self.engine.unasked(self.channel_id, self.handle, None);
    }
}

struct CompactingGuard<'a> {
    engine: &'a Engine,
    channel_id: String,
    active: bool,
}

impl Drop for CompactingGuard<'_> {
    fn drop(&mut self) {
        if !self.active {
            return;
        }
        let updated = held(&self.engine.contexts).get_mut(&self.channel_id).map(|entry| {
            entry.usage.compacting = false;
            entry.usage.clone()
        });
        if let Some(usage) = updated {
            self.engine.emit_context(&self.channel_id, &usage);
        }
    }
}

struct TurnEnv<'a> {
    _browser_lease: Option<crate::browser::BrowserLease>,
    browser: Option<McpCommand>,
    computer_guard: Option<ComputerGrantGuard>,
    claude_mcp: Option<PathBuf>,
    bridge: Option<providers::BridgeEnv<'a>>,
    allow_subagents: bool,
}

struct LeadSession {
    session: Option<String>,
    pending_handoff: Option<String>,
    command: bool,
    unbriefed: bool,
    notes: String,
    retold: Option<String>,
    heard_roster: String,
}

pub(super) fn draft<'a>(channel_id: &'a str, run_id: &'a str, from: &'a str, to: Vec<String>, body: &'a str) -> Draft<'a> {
    Draft { channel_id, run_id, from, to, kind: MessageKind::Message, main: false, body, images: Vec::new(), verdict: None, author: None, thread: None }
}

type SavedSession = Mutex<Option<(String, String)>>;

fn filter_lead_steps(batch: &mut Vec<providers::Did>, direct: bool) {
    batch.retain_mut(|did| {
        if did.kind != crate::model::StepKind::Text {
            return true;
        }
        did.body = team::suggestion(&did.body).0;
        if !direct {
            did.body = team::spoken(&did.body);
        }
        !did.body.is_empty()
    });
}

impl Engine {
    /// Serializes turns for one agent in one channel: its CLI session is one conversation.
    pub(super) fn turn_lock(&self, channel_id: &str, handle: &str) -> Arc<tokio::sync::Mutex<()>> {
        held(&self.turns).entry((channel_id.to_owned(), handle.to_owned())).or_default().clone()
    }

    /// Runs one turn for a lead, worker, or reviewer: shares session handling, tool leases, step streaming,
    /// lost-session retry, limit detection, and auth rechecks.
    pub(super) async fn execute_turn(
        self: &Arc<Self>,
        context: &Context,
        kind: TurnKind<'_>,
        (place, agent, cancel): (&Place, &Agent, &Notify),
        (prompt, images): (&str, &[MessageImage]),
    ) -> TurnOutcome {
        let is_lead = matches!(kind, TurnKind::Lead { .. });
        let pause_on_limit = !is_lead || !context.direct;
        if is_lead && pause_on_limit {
            if let Some(until) = self.limited_until(agent.provider) {
                return TurnOutcome::Limited { until, error: String::new() };
            }
            self.fresh_lead(context);
        }
        let access = match kind {
            TurnKind::Lead { .. } => context.access,
            TurnKind::Task { access, .. } => access,
        };
        let cwd = place.cwd();
        let turn_lock = self.turn_lock(&context.channel_id, &agent.handle);
        let _turn = turn_lock.lock().await;
        let _working = Working::start(self, &context.channel_id, &agent.handle);
        let _asking = Asks { engine: self, channel_id: &context.channel_id, handle: &agent.handle };
        let live = (is_lead && Steering::takes(agent.provider)).then(|| Live::start(self, context));
        let env = match self.prepare_turn_env(context, agent, (access, cwd, is_lead)).await {
            Ok(env) => env,
            Err(error) => return TurnOutcome::Failed(error),
        };
        let mut lead_session = match is_lead.then(|| self.prepare_lead_session(context, agent, prompt)).transpose() {
            Ok(state) => state,
            Err(error) => return TurnOutcome::Failed(error),
        };
        let mut session = match (&kind, &lead_session) {
            (TurnKind::Lead { .. }, Some(state)) => state.session.clone(),
            (TurnKind::Task { session, .. }, _) => session.filter(|s| self.kept(agent, s)).map(str::to_owned),
            _ => None,
        };
        if is_lead {
            self.resumes(context, session.is_some());
        }
        let (after, told, saved_session) = (AtomicI64::new(self.store.newest(&context.channel_id).unwrap_or(0)), AtomicBool::new(false), Mutex::new(None));
        let (mut first_error, mut burst_retries) = (None, 0u8);
        let reply = loop {
            let steering = live.as_ref().map(|l| l.steering.as_ref());
            let args = (cwd, agent, prompt, images, session.as_deref());
            match self.run_attempt((context, &kind, &env, lead_session.as_ref()), args, (steering, cancel), (&after, &told, &saved_session)).await {
                None => return TurnOutcome::Stopped,
                Some(Ok(None)) => return TurnOutcome::Answered(Turned::default()),
                // Some CLIs return a quota notice as a successful, one-line answer.
                Some(Ok(Some(reply))) if pause_on_limit && providers::limit_notice(agent.provider, &reply.text) => break Err(reply.text),
                Some(Ok(Some(reply))) => break Ok(reply),
                // Transient 429 burst throttling (e.g. parallel workers starting together): back off briefly and retry
                // instead of locking the account for an hour.
                Some(Err(error)) if providers::is_burst_rate_limit(agent.provider, &error) && burst_retries < 2 => {
                    burst_retries += 1;
                    let mut jitter = [0u8; 1];
                    let _ = getrandom::fill(&mut jitter);
                    let wait = Duration::from_millis(2_000 * u64::from(burst_retries) + u64::from(jitter[0]) * 12);
                    crate::log_warn!(
                        "engine",
                        "{} ({}) hit transient 429 burst (retry {burst_retries}/2 in {}ms): {}",
                        agent.provider.as_str(),
                        agent.model,
                        wait.as_millis(),
                        providers::clip_end(&error)
                    );
                    tokio::select! {
                        biased;
                        _ = cancel.notified() => return TurnOutcome::Stopped,
                        _ = tokio::time::sleep(wait) => {}
                    }
                }
                Some(Err(error)) if session.take().is_some() && !providers::is_auth_error(&error) => {
                    if let Some(until) = pause_on_limit.then(|| self.hit_limit(agent.provider, &agent.model, &error)).flatten() {
                        self.flush_steps().await;
                        self.recheck_signed_in(agent.provider, &error);
                        return TurnOutcome::Limited { until, error };
                    }
                    if is_lead {
                        self.resumes(context, false);
                    }
                    first_error = Some(error);
                }
                Some(Err(error)) => break Err(first_error.unwrap_or(error)),
            }
        };
        self.flush_steps().await;
        if !told.load(Ordering::Relaxed) {
            self.ask_limits(agent.provider);
        }
        match reply {
            Ok(reply) => self.finish_turn_reply((context, &kind, agent), (lead_session.as_ref(), session.is_none(), &saved_session), reply),
            Err(error) => {
                if let Some(summary) = lead_session.as_mut().and_then(|s| s.pending_handoff.take()) {
                    held(&self.handoffs).insert(context.channel_id.clone(), summary);
                }
                self.recheck_signed_in(agent.provider, &error);
                match pause_on_limit.then(|| self.hit_limit(agent.provider, &agent.model, &error)).flatten() {
                    Some(until) => TurnOutcome::Limited { until, error },
                    None => TurnOutcome::Failed(error),
                }
            }
        }
    }

    /// Runs one CLI attempt. Returns `None` on cancel, `Some(Ok(None))` on lead interrupt, else `Some(Ok(Some(reply)))` or `Some(Err(err))`.
    async fn run_attempt(
        self: &Arc<Self>,
        (context, kind, env, lead_session): (&Context, &TurnKind<'_>, &TurnEnv<'_>, Option<&LeadSession>),
        (cwd, agent, prompt, images, session): (&Path, &Agent, &str, &[MessageImage], Option<&str>),
        (steering, cancel): (Option<&Steering>, &Notify),
        (after, told, saved_session): (&AtomicI64, &AtomicBool, &SavedSession),
    ) -> Option<Answer<Option<providers::Reply>>> {
        let is_lead = matches!(kind, TurnKind::Lead { .. });
        let (access, run_id) = match kind {
            TurnKind::Lead { .. } => (context.access, context.run_id.clone()),
            TurnKind::Task { task_id, access, .. } => (*access, tasks::task_run(task_id)),
        };
        let (effort, fast) = self.takes(agent);
        let (built_brief, with_handoff, decorated);
        let (final_prompt, system, early_roster) = match (kind, lead_session) {
            (TurnKind::Lead { .. }, Some(state)) => {
                let owed = session.is_none() || state.unbriefed;
                let early = if state.command && owed { team::UNBRIEFED } else { state.heard_roster.as_str() };
                let effective = match state.pending_handoff.as_deref().filter(|_| !state.command) {
                    Some(summary) => {
                        with_handoff = format!("Summary of earlier session:\n{summary}\n\n{prompt}");
                        with_handoff.as_str()
                    }
                    None => prompt,
                };
                if owed {
                    built_brief = self.build_lead_brief(context, (cwd, agent), env, state);
                    if state.command {
                        (effective, Some(built_brief.as_str()), early)
                    } else {
                        decorated = format!("{built_brief}\n\n{effective}");
                        (decorated.as_str(), None, early)
                    }
                } else {
                    (state.retold.as_deref().unwrap_or(effective), None, early)
                }
            }
            _ if session.is_none() => {
                let writes = writable(cwd, &context.extra_folders, access);
                let b = team::with_computer(team::with_browser(prompt.to_owned(), env.browser.is_some()), env.computer_guard.is_some());
                decorated = team::with_sandbox(b, sandboxed(agent, access, &writes, context.internet));
                (decorated.as_str(), None, "")
            }
            _ => (prompt, None, ""),
        };
        let turn = Turn {
            provider: agent.provider,
            model: &agent.model,
            effort,
            fast,
            access,
            folder: cwd,
            extra_folders: &context.extra_folders,
            session,
            prompt: final_prompt,
            images,
            browser: env.browser.as_ref(),
            browser_mcp_config: env.claude_mcp.as_deref(),
            bridge: env.bridge,
            computer: env.computer_guard.as_ref().map(ComputerGrantGuard::env),
            live: steering,
            teammates: is_lead && !context.direct,
            system,
            replies: if is_lead { providers::Replies::Apart } else { providers::Replies::Together },
            asks: true,
            sandbox: Some(self.bounds(context)),
        };
        let fut = providers::run(self.paths(), turn, |heard| {
            self.on_heard((context, &run_id, agent, is_lead), (early_roster, after, told, saved_session), heard);
        });
        match kind {
            TurnKind::Lead { interrupt } => tokio::select! {
                biased;
                _ = cancel.notified() => None,
                _ = interrupt.notified() => Some(Ok(None)),
                outcome = fut => Some(outcome.map(Some)),
            },
            TurnKind::Task { .. } => tokio::select! {
                biased;
                _ = cancel.notified() => None,
                outcome = fut => Some(outcome.map(Some)),
            },
        }
    }

    async fn prepare_turn_env<'a>(self: &Arc<Self>, context: &'a Context, agent: &Agent, (access, cwd, is_lead): (Access, &Path, bool)) -> Answer<TurnEnv<'a>> {
        let base_browser = context.browser_for(agent.provider, access);
        let browser_lease = self.prepare_browser(&context.channel_id, &agent.handle, base_browser);
        let browser = browser_lease.as_ref().map(|lease| lease.command().clone()).or_else(|| base_browser.cloned());
        let computer_guard = self.prepare_computer(context, agent, access, cwd).await;
        let allow_subagents = !context.direct || self.local_subagents_allowed(agent);
        let bridge = is_lead
            .then(|| {
                context.bridge.as_ref().map(|(port, token)| providers::BridgeEnv { port: *port, token: token.as_str(), lead: !context.direct, allow_subagents })
            })
            .flatten();
        let claude_mcp = if agent.provider == ProviderId::Claude && (is_lead || browser.is_some() || computer_guard.is_some()) {
            let dir = browser_lease.as_ref().map_or(self.data_dir.as_path(), crate::browser::BrowserLease::dir);
            providers::ensure_claude_mcp_config(dir, browser.as_ref(), bridge, computer_guard.as_ref().map(ComputerGrantGuard::env))?
        } else {
            None
        };
        Ok(TurnEnv { _browser_lease: browser_lease, browser, computer_guard, claude_mcp, bridge, allow_subagents })
    }

    fn prepare_lead_session(&self, context: &Context, agent: &Agent, prompt: &str) -> Answer<LeadSession> {
        let (session, told) = self
            .store
            .session(&context.channel_id, &agent.handle, agent.provider)?
            .filter(|(session, _)| self.kept(agent, session))
            .map_or((None, None), |(session, told)| (Some(session), told));
        // If a prior compaction produced a handoff summary for the lead, fold it into the first turn of the fresh session.
        let pending_handoff = if session.is_none() { held(&self.handoffs).remove(&context.channel_id) } else { None };
        // A prompt that opens with a command of the CLI's (`/goal …`) keeps it first, where the CLI takes it: what would
        // go before it is told apart, added to the CLI's system prompt, by a CLI that takes that.
        let command = team::is_command(prompt) && providers::takes_system(agent.provider);
        let roster = roster_of(agent, (!context.direct).then_some(&context.team), context.access, context.internet);
        // A session that opened with a command had its brief in the system prompt of that turn only: its CLI is
        // started anew for each turn, so the brief, which names the team, goes with the first prompt that is none.
        let unbriefed = told.as_deref() == Some(team::UNBRIEFED);
        let notes = self.notes_for(&context.channel_id);
        let (told_roster, told_notes) = team::split_heard(told.as_deref().unwrap_or_default());
        let mut news = Vec::new();
        if !unbriefed {
            if !roster.is_empty() && told_roster != roster {
                news.push(roster.clone());
            }
            if told_notes != notes.trim() {
                news.push(team::notes_changed(&notes));
            }
        }
        let retell = !news.is_empty();
        let retold = (retell && !command).then(|| format!("{}\n\n{prompt}", news.join("\n\n")));
        let heard_roster = if retell && command { told.unwrap_or_default() } else { team::heard(&roster, &notes) };
        Ok(LeadSession { session, pending_handoff, command, unbriefed, notes, retold, heard_roster })
    }

    fn build_lead_brief(&self, context: &Context, (cwd, agent): (&Path, &Agent), env: &TurnEnv<'_>, state: &LeadSession) -> String {
        let brief = if context.direct {
            let providers = held(&self.providers);
            let connected: Vec<&'static str> =
                providers.iter().filter(|provider| provider.installed && provider.connection.signed_in).map(|provider| provider.id.as_str()).collect();
            let brief = team::direct_brief(
                &cwd.display().to_string(),
                &context.extra_folders,
                &context.person,
                env.allow_subagents.then_some(&connected),
                (agent.provider.as_str(), &agent.model),
            ) + &team::project_notes(&state.notes);
            let writes = writable(cwd, &context.extra_folders, context.access);
            let brief = team::with_sandbox(brief, sandboxed(agent, context.access, &writes, true));
            let reach = roster_of(agent, None, context.access, context.internet);
            if reach.is_empty() {
                brief
            } else {
                format!("{brief}\n\n{reach}")
            }
        } else {
            self.lead_brief(context, cwd)
        };
        let brief = match state.pending_handoff.as_deref().filter(|_| state.command) {
            Some(summary) => format!("{brief}\n\nSummary of earlier session:\n{summary}"),
            None => brief,
        };
        team::with_computer(team::with_browser(brief, env.browser.is_some()), env.computer_guard.is_some())
    }

    fn on_heard(
        &self,
        (context, run_id, agent, is_lead): (&Context, &str, &Agent, bool),
        (early_roster, after, told, saved_session): (&str, &AtomicI64, &AtomicBool, &SavedSession),
        heard: Heard,
    ) {
        match heard {
            Heard::Doing(note) => self.doing(&context.channel_id, &agent.handle, Some(note)),
            Heard::Did(mut batch) => {
                if is_lead {
                    filter_lead_steps(&mut batch, context.direct);
                }
                self.enqueue_steps((&context.channel_id, run_id), &agent.handle, after.load(Ordering::Relaxed), batch);
            }
            Heard::Limits(limits) => {
                told.store(true, Ordering::Relaxed);
                self.limits(agent.provider, limits, false);
            }
            Heard::Usage(usage) if is_lead => self.record_lead_usage(&context.channel_id, agent, usage),
            Heard::Speed(rate) => self.speed_note(&context.channel_id, &agent.handle, rate),
            Heard::Said(answer) if is_lead => {
                let (answer, suggestion) = team::suggestion(&answer);
                let answer = team::spoken(&answer);
                if answer.is_empty() {
                    return;
                }
                if let Some(message) = self.say_lead(context, MessageKind::Message, &answer, None) {
                    self.changed_channel(&context.channel_id);
                    after.store(message.seq, Ordering::Relaxed);
                    if let Some(suggestion) = suggestion {
                        let _ = self.store.set_suggestion(&context.channel_id, message.seq, &suggestion);
                    }
                }
            }
            Heard::Said(text) => {
                self.enqueue_steps((&context.channel_id, run_id), &agent.handle, after.load(Ordering::Relaxed), vec![providers::Did::wrote(text)])
            }
            Heard::Asks(asked) => self.asks_person(&context.channel_id, agent, *asked),
            Heard::Unasked(id) => self.unasked(&context.channel_id, &agent.handle, Some(&id)),
            Heard::Session(sid) if is_lead => {
                if self.store.set_session(&context.channel_id, &agent.handle, agent.provider, Some(&sid), &agent.model, early_roster).is_ok() {
                    *held(saved_session) = Some((sid, early_roster.to_owned()));
                    self.mark_has_session(&context.channel_id, agent);
                    self.resumes(context, true);
                }
            }
            // A reply on its way to `NOTHING` is not shown as it is written, as it is not shown once written.
            Heard::Stream(text) if is_lead => {
                let text = team::before_suggestion(&text);
                if text.trim().is_empty() || !team::NOTHING.starts_with(text.trim()) {
                    self.emit_stream(&context.channel_id, &agent.handle, text);
                }
            }
            Heard::Usage(_) | Heard::Session(_) | Heard::Stream(_) => {}
        }
    }

    fn finish_turn_reply(
        &self,
        (context, kind, agent): (&Context, &TurnKind<'_>, &Agent),
        (lead_session, fresh, saved_session): (Option<&LeadSession>, bool, &SavedSession),
        reply: providers::Reply,
    ) -> TurnOutcome {
        let (TurnKind::Lead { .. }, Some(state)) = (kind, lead_session) else {
            let asks = matches!(kind, TurnKind::Task { is_review: false, .. }) && team::asks(&reply.text);
            let turned = Turned { reply: reply.text, session: reply.session, speed: reply.speed, suggestion: None };
            return if asks { TurnOutcome::Asks(turned) } else { TurnOutcome::Answered(turned) };
        };
        let roster = if state.command && (fresh || state.unbriefed) { team::UNBRIEFED.to_owned() } else { state.heard_roster.clone() };
        let already_saved = reply.session.as_deref().is_some_and(|sid| held(saved_session).as_ref().is_some_and(|(s, r)| s == sid && r == &roster));
        if !already_saved {
            if let Err(error) = self.store.set_session(&context.channel_id, &agent.handle, agent.provider, reply.session.as_deref(), &agent.model, &roster) {
                return TurnOutcome::Failed(error);
            }
        }
        if reply.session.is_some() {
            self.mark_has_session(&context.channel_id, agent);
        }
        // For a channel lead whose live CLI emitted multiple `result` events in one turn,
        // filter `NOTHING` out of each answer before joining them so a quiet answer never leaks.
        let mut suggestion = None;
        let mut said = |answer: &str| {
            let (said, suggested) = team::suggestion(answer);
            suggestion = suggested;
            said
        };
        let text = if reply.answers.is_empty() {
            said(&reply.text)
        } else {
            reply
                .answers
                .iter()
                .map(|a| {
                    let s = said(a);
                    if context.direct {
                        s
                    } else {
                        team::spoken(&s)
                    }
                })
                .filter(|s| !s.trim().is_empty())
                .collect::<Vec<_>>()
                .join("\n\n")
        };
        let asks = team::waiting(MessageKind::Message, &text).is_some();
        let turned = Turned { reply: text, session: reply.session, speed: reply.speed, suggestion };
        if asks {
            TurnOutcome::Asks(turned)
        } else {
            TurnOutcome::Answered(turned)
        }
    }

    /// Compacts the lead's saved CLI session for a channel and updates live context usage.
    pub(super) async fn compact_channel(self: &Arc<Self>, id: &str, paths: &Paths) -> Answer<ContextUsage> {
        if held(&self.runs).contains_key(id) {
            return Err("Wait for the team to finish before compacting.".to_owned());
        }
        let stored = self.store.channel(id)?;
        let team = self.team_now(&stored);
        let lead = team.agents[0].clone();
        let Some((session, _)) = self.store.session(id, LEAD, lead.provider)? else {
            return Err("There is no active lead session to compact yet.".to_owned());
        };
        let fallback_window = self.context_window(lead.provider, &lead.model);
        let starting = {
            let mut map = held(&self.contexts);
            let fresh = || ContextUsage { used: 0, window: fallback_window, cached: 0, compacting: false, has_session: true };
            let entry = map.entry(id.to_owned()).or_insert_with(|| KeptContext { provider: lead.provider, model: lead.model.clone(), usage: fresh() });
            if entry.usage.compacting {
                return Err("The lead session is already compacting.".to_owned());
            }
            if entry.provider != lead.provider {
                (entry.provider, entry.model, entry.usage) = (lead.provider, lead.model.clone(), fresh());
            } else if entry.usage.window == 0 {
                entry.usage.window = fallback_window;
            }
            (entry.usage.compacting, entry.usage.has_session) = (true, true);
            entry.usage.clone()
        };
        self.emit_context(id, &starting);
        let mut guard = CompactingGuard { engine: self, channel_id: id.to_owned(), active: true };

        let turn_lock = self.turn_lock(id, LEAD);
        let _turn = turn_lock.lock().await;
        if held(&self.runs).contains_key(id) {
            return Err("Wait for the team to finish before compacting.".to_owned());
        }
        let (effort, _) = self.takes(&lead);
        let folder = self.folder_of(&stored);
        let place = if stored.kind == ChannelKind::Dm && Self::isolated(&stored) {
            worktrees::existing_team_cwd(paths, &self.data_dir, &folder, id).await.map_or(Place::Folder(folder), Place::TeamWorktree)
        } else {
            Place::Folder(folder)
        };
        let bounds = crate::sandbox::Bounds { data: &self.data_dir, internet: self.settings()?.local_internet };
        let reply = providers::compact(paths, (lead.provider, &lead.model, effort), (team.access, place.cwd()), &session, Some(bounds)).await?;

        let roster = roster_of(&lead, (stored.kind != ChannelKind::Dm).then_some(&team.agents), team.access, bounds.internet);
        if let Some(handoff) = reply.handoff {
            self.store.set_session(id, LEAD, lead.provider, None, "", "")?;
            held(&self.handoffs).insert(id.to_owned(), handoff);
        } else if let Some(new_session) = reply.session.as_deref() {
            self.store.set_session(id, LEAD, lead.provider, Some(new_session), &lead.model, &roster)?;
        }

        let has_session = self.store.has_session(id, LEAD, lead.provider).unwrap_or(false) || held(&self.handoffs).contains_key(id);
        let (used, cached, window) = reply.usage.map_or((0, 0, None), |r| (r.context_tokens, r.cached_tokens, r.context_window.filter(|w| *w > 0)));
        guard.active = false;
        let updated = self.update_context(id, &lead, |u| {
            (u.compacting, u.has_session, u.used, u.cached) = (false, has_session, used, cached);
            u.window = window.unwrap_or(u.window);
        });
        self.emit_context(id, &updated);
        Ok(updated)
    }

    fn update_context(&self, id: &str, agent: &Agent, update: impl FnOnce(&mut ContextUsage)) -> ContextUsage {
        let fallback_window = self.context_window(agent.provider, &agent.model);
        let mut map = held(&self.contexts);
        let entry = map.entry(id.to_owned()).or_insert_with(|| KeptContext {
            provider: agent.provider,
            model: agent.model.clone(),
            usage: ContextUsage { used: 0, window: fallback_window, cached: 0, compacting: false, has_session: false },
        });
        update(&mut entry.usage);
        entry.usage.clone()
    }

    fn mark_has_session(&self, channel_id: &str, agent: &Agent) {
        let mut changed = false;
        let updated = self.update_context(channel_id, agent, |usage| {
            if !usage.has_session {
                usage.has_session = true;
                changed = true;
            }
        });
        if changed {
            self.emit_context(channel_id, &updated);
        }
    }

    /// The effort and fast mode an agent's turn runs with: an effort the seat's model does not take, because the
    /// model was changed since, is left to the model, and fast mode is only for a model its CLI lists one for.
    pub(super) fn takes<'a>(&self, agent: &'a Agent) -> (&'a str, bool) {
        let providers = held(&self.providers);
        let listed = providers.iter().find(|provider| provider.id == agent.provider).and_then(|provider| crate::model::listed(&provider.models, &agent.model));
        let effort = if listed.is_some_and(|model| model.efforts.contains(&agent.effort)) { agent.effort.as_str() } else { DEFAULT };
        (effort, agent.fast && listed.is_some_and(|model| model.fast))
    }

    /// Whether `agent`'s CLI still has `session`. An OpenCode session on a local model, on a Mac, lives in Umbratic's
    /// data folder: one begun before it did is not there, and is started afresh, with its brief, as any session lost.
    pub(super) fn kept(&self, agent: &Agent, session: &str) -> bool {
        !crate::sandbox::private(agent.provider, &agent.model) || crate::local::opencode_keeps(&self.data_dir, session)
    }

    /// What the sandbox of a turn of `context`'s, and the folders OpenCode keeps for local models, are made from.
    pub(super) fn bounds<'a>(&'a self, context: &Context) -> crate::sandbox::Bounds<'a> {
        crate::sandbox::Bounds { data: &self.data_dir, internet: context.internet }
    }

    /// Says whether the lead's turn under way goes on in a kept session, and so whether Send now can end it early.
    pub(super) fn resumes(&self, context: &Context, resumes: bool) {
        let waits = {
            let mut runs = held(&self.runs);
            let Some(run) = runs.get_mut(&context.channel_id).filter(|run| run.id == context.run_id) else { return };
            let changed = run.resumes != resumes;
            run.resumes = resumes;
            if resumes && run.interrupt_when_ready && run.waiting.iter().any(|item| item.message.is_some()) {
                run.interrupt_when_ready = false;
                run.interrupt.notify_waiters();
            }
            changed && (run.waiting.iter().any(|item| item.message.is_some()) || run.live.as_ref().is_some_and(|live| !live.written().0.is_empty()))
        };
        if waits {
            self.changed_channel(&context.channel_id);
        }
    }

    /// A CLI whose turn failed for want of a sign-in is looked at again, so the interface shows it signed out.
    pub(super) fn recheck_signed_in(self: &Arc<Self>, provider: ProviderId, error: &str) {
        if !providers::is_auth_error(error) {
            return;
        }
        let engine = self.clone();
        tokio::spawn(async move {
            if held(&engine.jobs).busy(provider) {
                return;
            }
            let found = providers::detect(provider, engine.paths()).await;
            if !held(&engine.jobs).busy(provider) {
                engine.found(found);
            }
        });
    }

    /// Shows what an agent is doing, or with no note that it is done.
    pub(super) fn doing(&self, channel_id: &str, handle: &str, note: Option<String>) {
        self.doing_as(channel_id, handle, note, None);
    }

    /// Shows what an agent is doing and, for one without a seat on the team, who it is. Once said, who it is stays
    /// with what it does next.
    pub(super) fn doing_as(&self, channel_id: &str, handle: &str, note: Option<String>, author: Option<Author>) {
        let mut now = Activity {
            channel_id: channel_id.to_owned(),
            handle: handle.to_owned(),
            working: note.is_some(),
            note: note.unwrap_or_default(),
            author,
            speed: None,
        };
        {
            let mut activity = held(&self.activity);
            if let Some(at) = activity.iter().position(|doing| doing.channel_id == now.channel_id && doing.handle == now.handle) {
                if now.working && activity[at].note == now.note {
                    return;
                }
                let before = activity.remove(at);
                now.author = now.author.or(before.author);
                if now.working {
                    now.speed = before.speed;
                }
            }
            if now.working {
                activity.push(now.clone());
            }
        }
        self.emit_activity(&now);
    }

    /// Updates live generation speed (`tok/s`) for an already active agent without changing its activity note.
    pub(super) fn speed_note(&self, channel_id: &str, handle: &str, speed: f64) {
        let updated = {
            let mut activity = held(&self.activity);
            let Some(item) = activity.iter_mut().find(|doing| doing.channel_id == channel_id && doing.handle == handle && doing.working) else {
                return;
            };
            if item.speed == Some(speed) {
                return;
            }
            item.speed = Some(speed);
            item.clone()
        };
        self.emit_activity(&updated);
    }

    /// Stores a message and emits it.
    pub(super) fn post_message(&self, draft: Draft<'_>) -> Option<Message> {
        let message = self.store.post(draft).ok()?;
        self.emit("message", &message);
        Some(message)
    }

    /// Keeps a message from the lead to the person and shows it.
    pub(super) fn say_lead(&self, context: &Context, kind: MessageKind, body: &str, speed: Option<f64>) -> Option<Message> {
        let images = if kind == MessageKind::Message { self.shown_in(context, body) } else { Vec::new() };
        let author = context.agent(LEAD).map(|agent| Author::from(agent).at(speed));
        self.post_message(Draft { kind, main: true, images, author, ..draft(&context.channel_id, &context.run_id, LEAD, vec![USER.to_owned()], body) })
    }

    pub(super) fn post_internal_message(&self, context: &Context, (from, to): (&str, &str), (kind, body): (MessageKind, &str), author: Option<Author>) {
        let to = vec![to.to_owned()];
        let _ = self.post_message(Draft { kind, author, ..draft(&context.channel_id, &context.run_id, from, to, body) });
    }
}
