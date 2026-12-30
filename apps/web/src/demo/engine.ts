// The engine of the website's demo. The interface's `useEngine` takes this in place of `packages/app/src/engine.ts`
// (`apps/web/build.mjs --demo` swaps it in): the same calls and events, answered in the page from the sample world in
// `world.ts`, with each run played from a script. Nothing is stored and nothing goes over the network.
import type {Activity, Agent, Automation, Browser, BrowserState, Channel, Events, Extensions, FileView, Found, ImageAttachment, LocalModels, Message, MessageKind, Methods, Project, ProviderId, Role, Schedule, Seat, Settings,
  Snapshot, Step, Task, Team, TeamSetup} from '../../../../packages/app/src/protocol';
import {baseName, rank} from '../../../../packages/app/src/lookup';
import {question} from '../../../../packages/app/src/runs';
import {beats, followUp, type Beat, type Changes, type Script} from './script';
import {anything, AUTOMATIONS, CHANNELS, chatAnswer, DICTATED, DISK, DRAFT, FILES, HOME, KV_TOKEN, LOCAL, place, PROJECTS as START_PROJECTS, PROVIDERS, receipt, type Start, weeklyUpdate} from './world';

export type EngineStatus = 'connecting' | 'open' | 'reconnecting';

/** What the page that holds the demo sets before it starts: the widths that fit its frame. */
const shown: Partial<Settings> = {};
export function configure(settings: Partial<Settings>) { Object.assign(shown, settings); }

const STOPPED = 'Stopped before the team finished.';
const PROJECTS_DIR = `${HOME}/Projects`;

const providerOf = (id: ProviderId) => PROVIDERS.find(item => item.id === id)!;

function defaultSeat(): Seat {
  const first = PROVIDERS.find(item => item.signedIn && item.models.length) ?? PROVIDERS[0];
  const model = first.models.find(item => item.default) ?? first.models[0];
  return {provider: first.id, model: model.id, effort: 'default', fast: false};
}

const WEEK = ['sun', 'mon', 'tue', 'wed', 'thu', 'fri', 'sat'];

/** When a schedule runs next after now, in local time. */
function nextRun(schedule: Schedule): number {
  const now = Date.now();
  if (schedule.kind === 'once') return schedule.at;
  if (schedule.kind === 'every') return now + schedule.minutes * 60_000;
  const [hour, minute] = schedule.time.split(':').map(Number);
  const days = schedule.kind === 'weekly' ? schedule.days : WEEK;
  for (let ahead = 0; ahead <= 7; ahead++) {
    const at = new Date(now);
    at.setDate(at.getDate() + ahead);
    at.setHours(hour, minute, 0, 0);
    if (at.getTime() > now && days.includes(WEEK[at.getDay()])) return at.getTime();
  }
  return now;
}

function teamOf(setup: TeamSetup): Team {
  const lead = setup.lead ?? defaultSeat();
  const agent = (handle: string, role: Role, chosen: Seat): Agent =>
    ({...chosen, handle, role, name: providerOf(chosen.provider).agent});
  return {access: setup.access, agents: [
    agent('lead', 'lead', lead),
    ...setup.workers.slice(0, 8).map((chosen, index) => agent(`worker-${index + 1}`, 'worker', chosen ?? lead)),
    ...(setup.review ? [agent('reviewer', 'reviewer', setup.reviewer ?? lead)] : []),
  ]};
}

/** A channel as the demo keeps it: what the interface sees, its chat and log, its tasks, and the run it is playing. */
/** A channel's extra folders as the engine keeps them: each once, and none the folder it works in. */
function distinctExtraFolders(folder: string | null, extra: string[]): string[] {
  return [...new Set(extra)].filter(path => path !== folder);
}

type Kept = Omit<Channel, 'context'> & {
  messages: Message[]; steps: Step[]; activity: Map<string, Activity>; seq: number; tasks: Task[];
  /** What is still to come in each task, by its id: what stopping it calls off. */
  taskTimers: Map<string, ReturnType<typeof setTimeout>[]>;
  /** The tasks the run's lead started in its turn: they hang under what it says as the turn ends. */
  started: string[];
  timers: ReturnType<typeof setTimeout>[]; run: string | null;
  /** What waits for the run to end; `id` is the person's message it is. */
  queue: {body: string; runId: string; id?: string}[];
  /** The script for what the person writes next here, when there is one: the draft's, or the rest of a question's. */
  next: ((body: string) => Script | null) | null;
};

const empty = (provider: ProviderId): Extensions => ({provider, plugins: [], offered: 0, pluginsError: null, connectors: [], connectorsError: null,
  skills: provider === 'claude' ? [{name: 'review', description: 'Review the changes on this branch', kind: 'command'},
    {name: 'release-notes', description: 'Write release notes from the commits since the last tag', kind: 'skill'}] : [],
  switchesPlugins: false, switchesConnectors: false});

export class Engine {
  status: EngineStatus = 'connecting';
  private listeners = new Map<keyof Events, Set<(data: never) => void>>();
  private statusListeners = new Set<(status: EngineStatus) => void>();
  private projects: Project[] = [];
  private channels: Kept[] = [];
  /** What each done task changed, by channel and task. */
  private diffs = new Map<string, string>();
  private team: Team = teamOf({
    lead: {provider: 'claude', model: 'opus', effort: 'default', fast: false},
    workers: [
      {provider: 'codex', model: 'gpt-6.2-sol', effort: 'default', fast: false},
      {provider: 'codex', model: 'gpt-6.2-sol', effort: 'default', fast: false},
    ],
    reviewer: {provider: 'antigravity', model: 'gemini-4-hydrogen', effort: 'default', fast: false},
    review: true,
    access: 'auto',
  });
  private current: string | null = CHANNELS[0].id;
  private drafts: Record<string, string> = {[DRAFT.channel]: DRAFT.body};
  /** The pictures of unsent drafts, by channel, as the page has them. */
  private draftImages: Record<string, ImageAttachment[]> = {};
  private settings: Settings = {theme: 'system', sendWithEnter: true, checkUpdates: false, shortcuts: {}, userName: '', composerWidth: null,
    panelWidth: null, sidebarWidth: null, keepAwake: 'off', suggestReplies: true, boardWorkers: true, boardHours: 24, autoArchiveHours: 48, browser: {claude: false, codex: false, antigravity: false, grok: false, opencode: false, chosen: null},
    computer: {claude: false, codex: false, antigravity: false, grok: false, opencode: false},
    copyIgnored: ['.env', '.env.local', '.env.development'], queueMessages: false, bigJobs: 'workers', efforts: {}, lastChats: {}, dmModels: [], localInternet: false, localModels: {},
    dictationEngine: 'local', dictationDevice: null,
    notifications: {questions: true, tasks: true, automations: true, sound: true}, ...shown};
  /** The sample computer has Google Chrome, and Chromium yet to be downloaded. */
  private browsers: Browser[] = ['chrome'];
  private chromium: Pick<BrowserState, 'downloaded' | 'download'> = {downloaded: false, download: {progress: null, error: null}};
  /** The channels' automations. They run only when the visitor says Run now: the demo keeps no time. */
  private automations: Automation[] = AUTOMATIONS.map(automation => ({...automation}));
  private local: LocalModels = structuredClone(LOCAL);
  /** The downloads under way, each advancing on a timer. */
  private downloads = new Map<string, ReturnType<typeof setInterval>>();
  /** A dictation under way: its number, the words written so far, and what writes the next. */
  private dictated: {id: number; words: number; going: ReturnType<typeof setInterval>} | null = null;
  private dictations = 0;
  private ids = 0;
  private stepId = 0;
  private quiet = false;
  private closed = false;

  constructor(_url: string, _key: string) {
    this.quiet = true;
    this.projects = START_PROJECTS.map((project, index) => ({
      id: project.id,
      name: project.name,
      folder: project.folder ? `${PROJECTS_DIR}/${project.folder}` : null,
      extraFolders: [],
      seed: project.seed,
      picture: null,
      notes: project.notes ?? '',
      createdAt: Date.now() - (START_PROJECTS.length - index) * 86_400_000,
    }));
    for (const start of CHANNELS) this.begin(start);
    this.quiet = false;
  }

  // ---- the interface's side, as `engine.ts` has it

  call<M extends keyof Methods>(method: M, params: Methods[M]['params']): Promise<Methods[M]['result']> {
    try { return Promise.resolve(this.answer(method, params as never) as Methods[M]['result']); } catch (cause) { return Promise.reject(cause); }
  }

  on<E extends keyof Events>(event: E, listener: (data: Events[E]) => void): () => void {
    let set = this.listeners.get(event);
    if (!set) { set = new Set(); this.listeners.set(event, set); }
    const added = listener as (data: never) => void;
    set.add(added);
    return () => { set.delete(added); };
  }

  onBehind(_listener: () => void): () => void { return () => undefined; }

  /** The demo is connected as soon as the interface listens: opening any earlier, before it subscribes, would go unheard. */
  onStatus(listener: (status: EngineStatus) => void): () => void {
    this.statusListeners.add(listener);
    if (this.status === 'connecting') setTimeout(() => {
      if (this.closed || this.status === 'open') return;
      this.status = 'open';
      this.statusListeners.forEach(each => each('open'));
    }, 0);
    return () => { this.statusListeners.delete(listener); };
  }

  close() {
    this.closed = true;
    this.downloads.forEach(clearInterval);
    for (const channel of this.channels) channel.timers.forEach(clearTimeout);
  }

  // ---- what it keeps

  private emit<E extends keyof Events>(event: E, data: Events[E]) {
    if (this.quiet || this.closed) return;
    this.listeners.get(event)?.forEach(listener => (listener as (data: Events[E]) => void)(data));
  }

  private changed() { this.emit('snapshot', this.snapshot()); }

  private id(prefix: string) { return `${prefix}-${++this.ids}`; }

  private view(item: Kept): Channel {
    const context = item.kind === 'dm'
      ? {used: item.messages.length ? 18_400 + item.messages.length * 2_100 : 0, window: 200_000, cached: 0, compacting: false, hasSession: item.messages.length > 0}
      : null;
    return {id: item.id, projectId: item.projectId, kind: item.kind, name: item.name, folder: item.folder, extraFolders: item.extraFolders, model: item.model,
      team: item.kind === 'channel' ? (item.team ?? this.team) : undefined, worktree: item.worktree,
      working: item.working, queued: item.queue.flatMap(waiting => (waiting.id ? [waiting.id] : [])), sent: [], read: [],
      sendNow: item.queue.some(waiting => waiting.id), unread: item.unread, waiting: item.waiting, question: item.question, asking: null, repliedAt: item.repliedAt, context, landing: item.landing ?? null,
      pausedUntil: item.pausedUntil, pausedBy: item.pausedBy, autoContinue: item.autoContinue, suggestion: item.suggestion, archived: item.archived, archivedAt: item.archivedAt, createdAt: item.createdAt};
  }

  private snapshot(): Snapshot {
    return {providers: PROVIDERS, looked: true, projects: this.projects.map(project => ({...project, extraFolders: [...project.extraFolders]})),
      channels: this.channels.map(item => this.view(item)), team: this.team, current: this.current,
      settings: {...this.settings}, browser: this.browser(), dictation: false, drafts: {...this.drafts}, draftImages: Object.keys(this.draftImages), recovered: false, freshStart: false, home: HOME, data: `${HOME}/Library/Application Support/Umbratic`, version: '0.5.1'};
  }

  private browser(): BrowserState {
    const chosen = this.settings.browser.chosen;
    const current: Browser = chosen === 'chromium' || (chosen && this.browsers.includes(chosen)) ? chosen
      : (['chrome', 'edge'] as Browser[]).find(browser => this.browsers.includes(browser)) ?? 'chromium';
    return {current, installed: [...this.browsers], ...this.chromium, download: {...this.chromium.download}, megabytes: 110};
  }

  /** A download that takes a few seconds, told in snapshots as the engine tells it. */
  private download() {
    if (this.chromium.download.progress !== null || this.chromium.downloaded) return;
    this.chromium = {downloaded: false, download: {progress: 0, error: null}};
    this.changed();
    const step = () => {
      if (this.closed) return;
      const progress = (this.chromium.download.progress ?? 0) + 10;
      this.chromium = progress > 100 ? {downloaded: true, download: {progress: null, error: null}} : {downloaded: false, download: {progress, error: null}};
      this.changed();
      if (progress <= 100) setTimeout(step, 350);
    };
    setTimeout(step, 350);
  }

  private project(id: string): Project {
    const found = this.projects.find(item => item.id === id);
    if (!found) throw new Error('That project is not there any more.');
    return found;
  }

  private find(id: string): Kept {
    const found = this.channels.find(item => item.id === id);
    if (!found) throw new Error('That chat is not there any more.');
    return found;
  }

  private agents(kept: Kept): Agent[] {
    if (kept.model) return [{...kept.model, handle: 'lead', role: 'lead', name: providerOf(kept.model.provider).agent}];
    return (kept.team ?? this.team).agents;
  }

  private add(fields: Pick<Channel, 'id' | 'projectId' | 'kind' | 'name' | 'folder' | 'model' | 'worktree'>, createdAt = Date.now()): Kept {
    const kept: Kept = {...fields, extraFolders: [], working: false, queued: [], sent: [], read: [], sendNow: false, unread: 0, waiting: null, question: null, asking: null, repliedAt: null, landing: null, pausedUntil: null, pausedBy: [], autoContinue: true, suggestion: null, archived: false, archivedAt: null, createdAt,
      messages: [], steps: [], activity: new Map(), seq: 0, tasks: [], taskTimers: new Map(), started: [], timers: [], run: null, queue: [], next: null};
    this.channels.push(kept);
    return kept;
  }

  /** A chat of the sample world, with what was said in it before and the run it is in the middle of. */
  private begin(start: Start) {
    const began = start.past[0]?.at ?? Date.now() - (start.live?.started ?? 0);
    const kept = this.add({id: start.id, projectId: start.projectId, kind: start.model ? 'dm' : 'channel', name: start.name, folder: start.folder ? `${PROJECTS_DIR}/${start.folder}` : null,
      model: start.model ?? null, worktree: !!start.worktree}, began - 60_000);
    for (const past of start.past) {
      const runId = this.id('run');
      const by = this.automations.find(automation => automation.id === past.automation);
      if (by) this.ask(kept, runId, by, past.at);
      else this.say(kept, runId, 'user', ['lead'], 'message', true, past.body, null, past.at);
      if (past.skill) this.say(kept, runId, 'lead', ['user'], 'skill', true, past.skill, null, past.at + 20_000);
      const made = this.automations.find(automation => automation.id === past.scheduled);
      if (made) this.say(kept, runId, 'lead', ['user'], 'scheduled', true, JSON.stringify({id: made.id, title: made.title}), null, past.at + 20_000);
      const beatsOf = this.beatsFor(kept, past.script);
      const ids = this.taskIds(kept, beatsOf);
      for (const beat of beatsOf) this.play(kept, runId, beat, past.at + beat.at, ids);
    }
    if (start.live) {
      const runId = this.id('run');
      this.say(kept, runId, 'user', ['lead'], 'message', true, start.live.body, null, Date.now() - start.live.started);
      this.run(kept, runId, start.live.script, start.live.started);
    }
    kept.unread = start.unread ?? 0;
    kept.suggestion = start.suggests ?? null;
    if (start.archivedAt != null) { kept.archived = true; kept.archivedAt = start.archivedAt; }
    if (start.paused) {
      kept.pausedUntil = Date.now() + start.paused.minutes * 60_000;
      kept.pausedBy = start.paused.by;
      kept.timers.push(setTimeout(() => this.limitReset(kept), start.paused.minutes * 60_000));
    }
    if (start.id === DRAFT.channel) kept.next = body => (body.trim() === DRAFT.body ? receipt : null);
  }

  private beatsFor(kept: Kept, script: Script): Beat[] {
    const agents = this.agents(kept);
    const workers = agents.filter(agent => agent.role === 'worker').map(agent => agent.handle);
    return beats(script, workers, agents.some(agent => agent.role === 'reviewer'));
  }

  /** The number each task of a run will have in the channel, by its key in the script. */
  private taskIds(kept: Kept, list: Beat[]): Map<string, string> {
    const ids = new Map<string, string>();
    let next = kept.tasks.length;
    for (const beat of list) if (beat.type === 'task' && !ids.has(beat.task)) ids.set(beat.task, String(++next));
    return ids;
  }

  /** Plays beats in a channel, `skip` milliseconds in: what came before that at once, the rest as it comes. */
  private schedule(kept: Kept, runId: string, list: Beat[], ids: Map<string, string>, skip = 0) {
    const started = Date.now() - skip;
    for (const beat of list) {
      if (beat.at <= skip) { this.play(kept, runId, beat, started + beat.at, ids); continue; }
      const timer = setTimeout(() => this.play(kept, runId, beat, Date.now(), ids), beat.at - skip);
      kept.timers.push(timer);
      const task = 'task' in beat && beat.task ? ids.get(beat.task) : undefined;
      if (task) kept.taskTimers.set(task, [...(kept.taskTimers.get(task) ?? []), timer]);
    }
  }

  /** Plays a script in a channel, `skip` milliseconds in. */
  private run(kept: Kept, runId: string, script: Script, skip = 0) {
    kept.working = true;
    kept.run = runId;
    kept.started = [];
    const list = this.beatsFor(kept, script);
    this.schedule(kept, runId, list, this.taskIds(kept, list), skip);
    this.changed();
  }

  private task(kept: Kept, id: string): Task {
    const found = kept.tasks.find(item => item.id === id);
    if (!found) throw new Error(`There is no task ${id} in this channel.`);
    return found;
  }

  /** A task changed: the interface hears of it as it is now. */
  private taskChanged(kept: Kept, task: Task, at = Date.now()) {
    task.updatedAt = Math.max(task.updatedAt, at);
    this.emit('task', {...task});
  }

  private say(kept: Kept, runId: string, from: string, to: string[], kind: MessageKind, main: boolean, body: string, verdict: Message['verdict'], at: number,
    images?: Message['images'], thread: string | null = null, author?: Message['author']): Message {
    const agent = this.agents(kept).find(item => item.handle === from);
    const message: Message = {id: this.id('message'), channelId: kept.id, runId: thread ? `task-${thread}` : runId, seq: ++kept.seq, from, to, kind, main, body, verdict,
      author: author ?? (agent ? {name: agent.name, role: agent.role, provider: agent.provider, model: agent.model} : null), thread, at,
      ...(images?.length ? {images} : {})};
    kept.messages.push(message);
    // A skill the lead saved is a quiet line, not a reply.
    const replied = main && from === 'lead' && kind !== 'skill';
    if (replied || from === 'user') kept.suggestion = null;
    if (replied) {
      kept.repliedAt = at;
      kept.unread += 1;
      const asked = kind === 'message' ? question(body) : null;
      kept.waiting = kind === 'error' && body !== STOPPED ? 'stopped' : asked ? 'question' : null;
      kept.question = asked ? asked.ask.replace(/[*_`]/g, '').trim() : null;
    }
    // The interface marks a reply read as it arrives in the open channel: the count is up by then.
    this.emit('message', message);
    if (thread) {
      const task = this.task(kept, thread);
      if (kind !== 'moved' && kind !== 'task' && from !== 'lead' && from !== 'user') task.replies += 1;
      this.taskChanged(kept, task, at);
    }
    // What the lead says as its turn ends is where the tasks it started in that turn hang.
    if (replied && kind === 'message') {
      for (const id of kept.started.splice(0)) {
        const task = this.task(kept, id);
        task.rootSeq = message.seq;
        this.taskChanged(kept, task, at);
      }
    }
    if (replied) this.changed();
    return message;
  }

  /** An automation's run: it asks the lead in place of the person. */
  private ask(kept: Kept, runId: string, automation: Automation, at: number): Message {
    const body = JSON.stringify({id: automation.id, title: automation.title, prompt: automation.prompt, skills: automation.skills});
    return this.say(kept, runId, 'automation', ['lead'], 'automation', true, body, null, at);
  }

  private automationList(): Automation[] {
    return this.automations.filter(automation => this.channels.some(item => item.id === automation.channelId)).map(automation => ({...automation}));
  }

  private automation(id: string): Automation {
    const found = this.automations.find(automation => automation.id === id);
    if (!found) throw new Error(`There is no automation ${id}.`);
    return found;
  }

  /** The latest thing the lead said to the person: where a task started now hangs until the lead says more. */
  private leadSeq(kept: Kept): number {
    for (let at = kept.messages.length - 1; at >= 0; at--) {
      const message = kept.messages[at];
      if (message.main && message.from === 'lead') return message.seq;
    }
    return 0;
  }

  /** A done task's changes land on the folder's branch as one commit, or wait with why git would not take them. */
  private land(kept: Kept, task: Task, changes: Changes) {
    const lines = changes.diff.split('\n');
    const files = lines.filter(line => line.startsWith('diff --git ')).map(line => line.replace(/^.* b\//, ''));
    const folder = kept.folder?.split('/').pop();
    this.diffs.set(`${kept.id}/${task.id}`, changes.diff);
    task.landing = {status: changes.blocked ? 'blocked' : 'applied', branch: 'main', commit: changes.blocked ? null : this.commit(),
      filesChanged: files.length, insertions: lines.filter(line => line.startsWith('+') && !line.startsWith('+++')).length,
      deletions: lines.filter(line => line.startsWith('-') && !line.startsWith('---')).length, files,
      remoteLabel: folder ? `github.com/you/${folder}` : null, prUrl: null, error: changes.blocked ?? null};
  }

  /** A commit's name, as git would make one. */
  private commit(): string {
    return Array.from({length: 40}, () => '0123456789abcdef'[Math.floor(Math.random() * 16)]).join('');
  }

  /** What the line under a done task does, in the demo: it changes nothing but the task. */
  private changeTask(channelId: string, taskId: string, change: (landing: NonNullable<Task['landing']>, task: Task) => void): Task {
    const kept = this.find(channelId);
    const task = this.task(kept, taskId);
    if (!task.landing) throw new Error(`Task ${taskId} changed nothing.`);
    task.landing = {...task.landing, error: null};
    change(task.landing, task);
    this.taskChanged(kept, task);
    return {...task};
  }

  private doing(kept: Kept, handle: string, working: boolean, note: string) {
    const activity: Activity = {channelId: kept.id, handle, working, note};
    kept.activity.set(handle, activity);
    this.emit('activity', activity);
  }

  private play(kept: Kept, runId: string, beat: Beat, at: number, ids: Map<string, string>) {
    const taskId = 'task' in beat && beat.task ? ids.get(beat.task) ?? null : null;
    const task = taskId ? kept.tasks.find(item => item.id === taskId) : undefined;
    if (task?.status === 'stopped') return;
    switch (beat.type) {
      case 'busy': this.doing(kept, beat.handle, true, beat.note); break;
      case 'idle': this.doing(kept, beat.handle, false, ''); break;
      case 'step': {
        const step: Step = {id: ++this.stepId, channelId: kept.id, runId: taskId ? `task-${taskId}` : runId, handle: beat.handle, after: kept.seq,
          kind: beat.did.kind, body: beat.did.body, detail: beat.did.detail ?? null, at, call: beat.did.call ?? null, within: beat.did.within ?? null, act: beat.did.act ?? null,
          ...(beat.did.images ? {images: beat.did.images} : {})};
        kept.steps.push(step);
        this.emit('step', step);
        break;
      }
      case 'task': {
        if (!taskId) break;
        const agent = this.agents(kept).find(item => item.handle === beat.handle) ?? this.agents(kept)[0];
        const made: Task = {id: taskId, channelId: kept.id, handle: beat.handle, title: beat.title, status: 'working', writes: true, request: beat.body,
          author: {name: agent.name, role: agent.role, provider: agent.provider, model: agent.model}, replies: 0, rootSeq: this.leadSeq(kept),
          landing: null, resumesAt: null, createdAt: at, updatedAt: at};
        kept.tasks.push(made);
        kept.started.push(taskId);
        this.say(kept, runId, 'lead', [beat.handle], 'task', false, beat.body, null, at, undefined, taskId);
        break;
      }
      case 'status':
        if (task) {
          const changes = beat.status === 'done' ? beat.changes : undefined;
          if (changes) this.land(kept, task, changes);
          task.status = changes?.blocked ? 'waiting' : beat.status;
          this.taskChanged(kept, task, at);
          if (changes?.blocked) this.say(kept, runId, 'lead', ['user'], 'error', false, changes.blocked, null, at, undefined, task.id);
        }
        break;
      case 'moved':
        if (task) {
          // The worker went on with another CLI at a usage limit: the thread says so, and the task's face is the new one's.
          const until = Date.now() + 47 * 60_000;
          this.say(kept, runId, task.handle, [], 'moved', false, JSON.stringify({from: beat.from, to: beat.to, until}), null, at, undefined, task.id);
          task.author = {...task.author, provider: beat.to, name: providerOf(beat.to).agent};
          this.taskChanged(kept, task, at);
        }
        break;
      case 'paused':
        if (task) {
          task.status = 'paused';
          task.resumesAt = Date.now() + beat.minutes * 60_000;
          this.taskChanged(kept, task, at);
        }
        break;
      case 'post': this.say(kept, runId, beat.from, beat.to, beat.kind, beat.main, beat.body, beat.verdict, at, beat.images, taskId, beat.author); break;
      case 'done': this.finish(kept); break;
    }
  }

  /** The run is over: idle, or on to what the person wrote while it ran. */
  private finish(kept: Kept) {
    kept.timers = [];
    kept.working = false;
    kept.run = null;
    const waiting = kept.queue.shift();
    if (waiting) { this.start(kept, waiting.runId, waiting.body); return; }
    this.changed();
  }

  private start(kept: Kept, runId: string, body: string) {
    const next = kept.next;
    kept.next = null;
    const folder = kept.folder?.split('/').pop() ?? kept.name;
    this.run(kept, runId, next?.(body) ?? (kept.kind === 'dm' ? chatAnswer(body) : anything(body, {id: folder, name: kept.name})));
  }

  private stop(kept: Kept) {
    if (kept.pausedUntil) this.unpause(kept, 'stopped');
    if (!kept.working) return;
    kept.timers.forEach(clearTimeout);
    kept.timers = [];
    kept.taskTimers.clear();
    kept.queue = [];
    for (const [handle, activity] of kept.activity) if (activity.working) this.doing(kept, handle, false, '');
    for (const task of kept.tasks) if (task.status === 'working') { task.status = 'stopped'; this.taskChanged(kept, task); }
    const runId = kept.run;
    kept.working = false;
    kept.run = null;
    if (runId) this.say(kept, runId, 'lead', ['user'], 'error', true, STOPPED, null, Date.now());
    this.changed();
  }

  /** The limit a chat paused at is over: it goes on by itself, or waits for **Continue**. */
  private limitReset(kept: Kept) {
    if (!kept.pausedUntil) return;
    this.unpause(kept, 'working');
    if (kept.autoContinue) return;
    kept.waiting = 'limit';
    this.changed();
  }

  /**
   * A channel paused at usage limits goes on: written to, its lead reads the message at once; stopped, its paused
   * tasks stop with it.
   */
  private unpause(kept: Kept, then: 'stopped' | 'working') {
    kept.pausedUntil = null;
    kept.pausedBy = [];
    if (then === 'stopped') for (const task of kept.tasks) if (task.status === 'paused') { task.status = 'stopped'; task.resumesAt = null; this.taskChanged(kept, task); }
    this.changed();
  }

  /** Stops one task: what was still to come in it is called off, and its worker is free. */
  private stopTask(kept: Kept, id: string) {
    const task = this.task(kept, id);
    if (task.status !== 'working' && task.status !== 'waiting' && task.status !== 'paused') return;
    task.resumesAt = null;
    kept.taskTimers.get(id)?.forEach(clearTimeout);
    kept.taskTimers.delete(id);
    if (kept.activity.get(task.handle)?.working) this.doing(kept, task.handle, false, '');
    task.status = 'stopped';
    this.taskChanged(kept, task);
    this.settle(kept);
  }

  /** With no run going and no task at work, the channel is no longer at work. */
  private settle(kept: Kept) {
    if (kept.run || kept.tasks.some(task => task.status === 'working')) return;
    if (!kept.working) return;
    kept.working = false;
    this.changed();
  }

  /** The person writes in a task's thread: its worker reads it and goes on. */
  private reply(kept: Kept, id: string, body: string, images?: Message['images']): Message {
    const task = this.task(kept, id);
    if (task.status === 'done' || task.status === 'stopped') throw new Error(`Task ${id} is over: start a new task for more.`);
    const message = this.say(kept, kept.run ?? this.id('run'), 'user', [task.handle], 'message', false, body, null, Date.now(), images, id);
    if (task.status !== 'working') {
      task.status = 'working';
      task.resumesAt = null;
      this.taskChanged(kept, task);
      kept.working = true;
      this.changed();
      const list = followUp(task.handle, body.trim(), this.agents(kept).some(agent => agent.role === 'reviewer'));
      const ids = new Map([['reply', id]]);
      this.schedule(kept, `task-${id}`, list, ids);
      const end = Math.max(...list.map(beat => beat.at)) + 10;
      kept.timers.push(setTimeout(() => this.settle(kept), end));
    }
    return message;
  }

  private file(kept: Kept, path: string): FileView {
    const root = kept.folder ? `${kept.folder}/` : '';
    const relativePath = path.startsWith(root) ? path.slice(root.length) : path.replace(/^\.?\//, '');
    const content = FILES[kept.folder?.split('/').pop() ?? '']?.[relativePath]
      ?? `// ${relativePath}\n//\n// The demo's folders are samples: this file is only named in the chat.\n`;
    return {path: `${root}${relativePath}`, relativePath, name: relativePath.split('/').pop() ?? relativePath, content,
      lines: content.split('\n').length - 1, truncated: false, binary: false, size: content.length};
  }

  /** The demo folder's files and folders that `query` names: those its chats name and those at its top. */
  private found(kept: Kept, query: string, most: number, kind?: 'file' | 'folder'): Found[] {
    const trimmed = query.trim();
    if (!trimmed && !kind) return [];
    const listed: Found[] = [];
    const roots: {folder: string; primary: boolean}[] = [];
    if (kept.folder) roots.push({folder: kept.folder, primary: true});
    for (const extra of kept.extraFolders) {
      if (extra !== kept.folder) roots.push({folder: extra, primary: false});
    }
    if (!roots.length) return [];
    for (const {folder: rootPath, primary} of roots) {
      const name = rootPath.split('/').pop() ?? '';
      const files = new Set([...Object.keys(FILES[name] ?? {}), place(name).code, place(name).tests,
        ...(DISK[rootPath] ?? []).filter(entry => !entry.endsWith('/'))]);
      const folders = new Set((DISK[rootPath] ?? []).filter(entry => entry.endsWith('/')).map(entry => entry.slice(0, -1)));
      for (const file of files) for (let cut = file.lastIndexOf('/'); cut > 0; cut = file.lastIndexOf('/', cut - 1)) folders.add(file.slice(0, cut));
      for (const file of files) {
        if (!kind || kind === 'file') {
          listed.push(primary ? {path: file, folder: false} : {path: `${rootPath}/${file}`, folder: false, root: name});
        }
      }
      for (const folder of folders) {
        if (!kind || kind === 'folder') {
          listed.push(primary ? {path: folder, folder: true} : {path: `${rootPath}/${folder}`, folder: true, root: name});
        }
      }
    }
    if (!trimmed) {
      if (kind === 'folder') {
        listed.sort((a, b) => (a.path.split('/').length - b.path.split('/').length) || a.path.localeCompare(b.path));
      }
      return listed.slice(0, most);
    }
    return rank(trimmed, listed, item => ({name: baseName(item).replace(/\/$/, ''), more: [item.path]})).slice(0, most);
  }

  /** A download that advances on its own: a few percent each half second, then checking, then ready. */
  private downloadLocal(id: string) {
    const model = this.local.models.find(item => item.id === id);
    if (!model || model.state === 'ready' || this.downloads.has(id)) return;
    if (model.fit === 'none') throw new Error(`${model.name} needs ${Math.ceil(model.needs / 2 ** 30)} GB of memory; this computer has ${Math.floor(this.local.support.room / 2 ** 30)} GB for models.`);
    Object.assign(model, {state: 'downloading', step: 'model', error: null, total: model.size});
    this.downloads.set(id, setInterval(() => {
      model.done = Math.min(model.total, model.done + Math.round(model.total * 0.04));
      if (model.done >= model.total && model.step === 'model') model.step = 'checking';
      else if (model.step === 'checking') {
        clearInterval(this.downloads.get(id));
        this.downloads.delete(id);
        Object.assign(model, {state: 'ready', step: null});
        this.listLocal();
      }
      this.emit('local', structuredClone(this.local));
    }, 500));
  }

  /** A GGUF brought in: listed at once, copied in a few half seconds. A file that does not end in .gguf is refused. */
  private importLocal(path: string) {
    const name = path.split('/').pop() ?? path;
    if (!name.toLowerCase().endsWith('.gguf')) throw new Error("Choose a model's GGUF file: its name ends in .gguf.");
    const stem = name.slice(0, -'.gguf'.length);
    const id = stem.toLowerCase().replace(/[^a-z0-9.]+/g, '-').replace(/^-+|-+$/g, '') || 'model';
    if (this.local.models.some(item => item.id === id)) throw new Error('A model of that name is in the models folder already.');
    const size = 4_920_000_000;
    const model = {...structuredClone(this.local.models[this.local.models.length - 1]), id, name: stem, model: `umbratic/${id}`, size, needs: 6 * 2 ** 30,
      state: 'downloading' as const, step: 'importing' as const, done: 0, total: size, detail: null};
    this.local.models.push(model);
    this.downloads.set(id, setInterval(() => {
      model.done = Math.min(model.total, model.done + Math.round(model.total * 0.2));
      if (model.done >= model.total) {
        clearInterval(this.downloads.get(id));
        this.downloads.delete(id);
        Object.assign(model, {state: 'ready', step: null});
        this.listLocal();
      }
      this.emit('local', structuredClone(this.local));
    }, 500));
  }

  /** What each model needs follows its settings: its cache for the context and bits chosen. */
  private settleLocal() {
    const chosen = this.settings.localModels;
    for (const model of this.local.models) {
      const set = chosen[model.id] ?? {};
      const context = set.context && model.contexts.includes(set.context) ? set.context : 65_536;
      const kv = set.kv && model.kvs.includes(set.kv) ? set.kv : 8;
      model.subagents = set.subagents ?? true;
      const share = (bits: number) => (bits === 16 ? 1 : bits === 4 ? 0.31 : 0.53);
      const token = KV_TOKEN[model.id] ?? 32_768;
      model.needs += token * (context * share(kv) - model.context * share(model.kv));
      Object.assign(model, {context, kv, output: Math.min(16_384, context / 4)});
      model.fit = model.needs <= this.local.support.room ? 'good' : model.fit === 'slow' ? 'slow' : 'none';
    }
    this.emit('local', structuredClone(this.local));
  }

  private stopDownload(id: string) {
    clearInterval(this.downloads.get(id));
    this.downloads.delete(id);
  }

  /** Ends the dictation under way, which it says, and gives what was written of it. */
  private stopDictation(): string {
    const dictated = this.dictated;
    if (!dictated) return '';
    clearInterval(dictated.going);
    this.dictated = null;
    const text = DICTATED.split(' ').slice(0, dictated.words).join(' ');
    this.emit('dictation', {id: dictated.id, text, loading: false, done: true, error: null});
    return text;
  }

  /** The ready local models among OpenCode's, as the engine lists them. */
  private listLocal() {
    const opencode = providerOf('opencode');
    const ready = this.local.models.filter(item => item.state === 'ready')
      .map(item => ({id: item.model, label: item.name, efforts: [], contextWindow: item.context, fast: false, default: false, local: true}));
    opencode.models = [...opencode.models.filter(item => !item.local), ...ready];
    this.changed();
  }

  // ---- the requests

  private answer(method: keyof Methods, params: never): unknown {
    switch (method) {
      case 'snapshot': case 'providers.refresh': return this.snapshot();
      case 'providers.extensions': return empty((params as Methods['providers.extensions']['params']).provider);
      case 'providers.plugins': return [];
      case 'providers.extend': throw new Error('Plugins and connectors are in the app, not the demo.');
      case 'providers.install': case 'providers.update': case 'providers.signIn': case 'providers.submitCode': case 'providers.signOut':
      case 'providers.limits': case 'providers.cancel': return null;
      case 'local.list': return structuredClone(this.local);
      case 'local.download': {
        this.downloadLocal((params as Methods['local.download']['params']).id);
        this.emit('local', structuredClone(this.local));
        return structuredClone(this.local);
      }
      case 'local.import': {
        this.importLocal((params as Methods['local.import']['params']).path);
        this.emit('local', structuredClone(this.local));
        return structuredClone(this.local);
      }
      case 'local.cancel': {
        const id = (params as Methods['local.cancel']['params']).id;
        const model = this.local.models.find(item => item.id === id);
        this.stopDownload(id);
        if (model?.step === 'importing') this.local.models = this.local.models.filter(item => item !== model);
        else if (model?.state === 'downloading') Object.assign(model, {state: 'absent', step: null});
        this.emit('local', structuredClone(this.local));
        return structuredClone(this.local);
      }
      case 'local.unload': {
        const id = (params as Methods['local.unload']['params']).id;
        if (id) {
          const model = this.local.models.find(item => item.id === id);
          if (model) Object.assign(model, {loaded: false, inUse: false});
        } else {
          for (const model of this.local.models) {
            if (model.loaded) Object.assign(model, {loaded: false, inUse: false});
          }
        }
        this.emit('local', structuredClone(this.local));
        return structuredClone(this.local);
      }
      case 'local.checkEngine': {
        // The made-up makers have one release more.
        const engine = this.local.engine;
        if (engine && !engine.checking) {
          engine.checking = true;
          setTimeout(() => {
            Object.assign(engine, {checking: false, latest: '1.8.3', newer: engine.version !== '1.8.3'});
            this.emit('local', structuredClone(this.local));
          }, 700);
        }
        return structuredClone(this.local);
      }
      case 'local.updateEngine': {
        const engine = this.local.engine;
        if (engine?.newer && engine.latest && !engine.updating) {
          Object.assign(engine, {updating: true, done: 0, total: this.local.engineSize});
          const going = setInterval(() => {
            engine.done = Math.min(engine.total, engine.done + Math.round(engine.total * 0.12));
            if (engine.done >= engine.total) {
              clearInterval(going);
              Object.assign(engine, {updating: false, version: engine.latest, newer: false, done: 0, total: 0});
            }
            this.emit('local', structuredClone(this.local));
          }, 400);
        }
        return structuredClone(this.local);
      }
      case 'local.resetEngine': {
        const engine = this.local.engine;
        if (engine) Object.assign(engine, {version: engine.tested, newer: engine.latest !== null && engine.latest !== engine.tested});
        this.emit('local', structuredClone(this.local));
        return structuredClone(this.local);
      }
      case 'dictation.download': {
        const model = this.local.dictation;
        if (model.state !== 'ready' && !this.downloads.has('.dictation')) {
          Object.assign(model, {state: 'downloading', done: 0, total: model.size, error: null});
          this.downloads.set('.dictation', setInterval(() => {
            model.done = Math.min(model.total, model.done + Math.round(model.total * 0.2));
            if (model.done >= model.total) {
              this.stopDownload('.dictation');
              model.state = 'ready';
            }
            this.emit('local', structuredClone(this.local));
          }, 500));
        }
        this.emit('local', structuredClone(this.local));
        return structuredClone(this.local);
      }
      case 'dictation.remove': {
        this.stopDownload('.dictation');
        this.stopDictation();
        Object.assign(this.local.dictation, {state: 'absent', done: 0, error: null});
        this.emit('local', structuredClone(this.local));
        return structuredClone(this.local);
      }
      case 'dictation.start': {
        // Nobody is heard in the demo: the made-up person's words are written, a few each half second.
        if (this.local.dictation.state !== 'ready') throw new Error("Dictation's model is not on this computer. Turn it on in Settings.");
        this.stopDictation();
        const all = DICTATED.split(' ');
        const id = ++this.dictations;
        const dictated = {id, words: 0, going: setInterval(() => {
          dictated.words = Math.min(all.length, dictated.words + 3);
          this.emit('dictation', {id, text: all.slice(0, dictated.words).join(' '), loading: false, done: false, error: null});
          if (dictated.words >= all.length) clearInterval(dictated.going);
        }, 500)};
        this.dictated = dictated;
        return {id};
      }
      case 'dictation.stop': return {text: this.dictated?.id === (params as Methods['dictation.stop']['params']).id ? this.stopDictation() : ''};
      case 'dictation.devices': return [{id: 'Built-in Microphone', name: 'Built-in Microphone', default: true}];
      case 'shell.run': {
        const {command} = params as Methods['shell.run']['params'];
        const id = `demo-sh-${Date.now()}`;
        setTimeout(() => {
          this.emit('shell', {id, output: `$ ${command}\n(demo preview)\n`});
          this.emit('shell', {id, exit: 0});
        }, 80);
        return {id};
      }
      case 'shell.write': return null;
      case 'shell.stop': return null;
      case 'dictation.transcribe': return {text: 'This is a demo transcription from Remote Control.'};
      case 'dictation.feed': {
        const fed = params as Methods['dictation.feed']['params'];
        return {id: fed.id ?? 1, text: 'This is a demo transcription from Remote Control.', loading: false, done: !!fed.end, error: null};
      }
      case 'local.remove': {
        const id = (params as Methods['local.remove']['params']).id;
        const model = this.local.models.find(item => item.id === id);
        this.stopDownload(id);
        if (model?.imported) this.local.models = this.local.models.filter(item => item !== model);
        else if (model) Object.assign(model, {state: 'absent', step: null, done: 0, error: null, loaded: false, inUse: false});
        this.listLocal();
        this.emit('local', structuredClone(this.local));
        return structuredClone(this.local);
      }
      case 'settings.set': {
        const chosen = this.settings.browser.chosen;
        const before = this.settings.localModels;
        this.settings = {...this.settings, ...(params as Partial<Settings>)};
        this.emit('settings', {...this.settings});
        if (this.settings.localModels !== before) this.settleLocal();
        if (this.settings.browser.chosen !== chosen) this.changed();
        return {...this.settings};
      }
      case 'app.reset': {
        const project: Project = {id: this.id('proj'), name: 'Default', folder: null, extraFolders: [], seed: 'default', picture: null, notes: '', createdAt: Date.now()};
        this.projects = [project];
        this.channels = [];
        const chat = this.add({id: this.id('chat'), projectId: project.id, kind: 'channel', name: 'New chat', folder: null, model: null, worktree: false});
        this.current = chat.id;
        this.automations = [];
        this.changed();
        return project;
      }
      case 'browser.download': this.download(); return null;
      case 'browser.list': return [];
      case 'browser.watch': return null;
      case 'team.set': {
        const {channelId, ...setup} = params as TeamSetup & {channelId?: string};
        if (channelId) {
          const kept = this.find(channelId);
          kept.team = {...teamOf(setup), access: this.team.access};
          this.changed();
          return kept.team;
        }
        this.team = teamOf(setup);
        for (const kept of this.channels) {
          if (kept.team) kept.team = {...kept.team, access: this.team.access};
        }
        this.changed();
        return this.team;
      }
      case 'browse': {
        const {path, files} = params as Methods['browse']['params'];
        const at = (path ?? HOME).replace(/\/+$/, '') || HOME;
        const entries = (DISK[at] ?? []).map(name => ({name: name.replace(/\/$/, ''), path: `${at}/${name.replace(/\/$/, '')}`, folder: name.endsWith('/')}))
          .filter(entry => entry.folder || files);
        return {path: at, parent: at === HOME || !at.startsWith(HOME) ? null : at.slice(0, at.lastIndexOf('/')), entries};
      }
      case 'files.read': {
        const {channelId, path} = params as Methods['files.read']['params'];
        return this.file(this.find(channelId), path);
      }
      case 'files.find': {
        const {channelId, query, most, kind} = params as Methods['files.find']['params'];
        return this.found(this.find(channelId), query, most, kind);
      }
      case 'channels.git': {
        const kept = this.find((params as Methods['channels.git']['params']).id);
        if (!kept.folder) return null;
        // A sample: a chat in a worktree of its own has work to land; one in the folder itself, changes to commit.
        if (kept.kind === 'channel' || kept.worktree) {
          const slug = kept.name.toLowerCase().replace(/[^a-z0-9]+/g, '-').replace(/^-|-$/g, '') || 'chat';
          return {branch: `umbratic/${slug}`, base: 'main', dirty: false, ahead: 2, unmerged: 2, remote: true};
        }
        return {branch: 'main', base: null, dirty: true, ahead: 0, unmerged: 0, remote: true};
      }
      case 'skills.read': return '';
      case 'skills.list': return [];
      case 'skills.get': {
        const {name} = params as Methods['skills.get']['params'];
        throw new Error(`There is no skill ${name}.`);
      }
      case 'skills.save': {
        const {name, description, body} = params as Methods['skills.save']['params'];
        return {name, description, body};
      }
      case 'skills.remove': return false;
      case 'automations.list': return this.automationList();
      case 'automations.set': {
        const {id, ...change} = params as Methods['automations.set']['params'];
        const automation = this.automation(id);
        Object.assign(automation, Object.fromEntries(Object.entries(change).filter(([, value]) => value !== undefined)));
        if (change.schedule || change.paused === false) automation.nextRun = nextRun(automation.schedule);
        this.emit('automations', this.automationList());
        return {...automation};
      }
      case 'automations.remove': {
        const {id} = params as Methods['automations.remove']['params'];
        this.automations = this.automations.filter(automation => automation.id !== id);
        this.emit('automations', this.automationList());
        return null;
      }
      case 'automations.run': {
        const automation = this.automation((params as Methods['automations.run']['params']).id);
        const kept = this.find(automation.channelId);
        const runId = this.id('run');
        this.ask(kept, runId, automation, Date.now());
        automation.lastRun = Date.now();
        this.emit('automations', this.automationList());
        const script = automation.id === 'weekly' ? weeklyUpdate : anything(automation.prompt, {id: kept.folder?.split('/').pop() ?? kept.name, name: kept.name});
        if (kept.working) kept.queue.push({body: automation.prompt, runId});
        else this.run(kept, runId, script);
        return null;
      }
      case 'board': return {tasks: this.channels.filter(item => item.kind === 'channel').flatMap(item => item.tasks.map(task => ({...task})))};
      case 'images.read': return (params as Methods['images.read']['params']).path;
      case 'tasks.apply': {
        const {channelId, taskId} = params as Methods['tasks.apply']['params'];
        return this.changeTask(channelId, taskId, (landing, task) => {
          landing.status = 'applied';
          landing.commit = this.commit();
          task.status = 'done';
        });
      }
      case 'tasks.undo': {
        const {channelId, taskId} = params as Methods['tasks.undo']['params'];
        return this.changeTask(channelId, taskId, landing => { landing.status = 'undone'; });
      }
      case 'tasks.push': {
        const {channelId, taskId} = params as Methods['tasks.push']['params'];
        return this.changeTask(channelId, taskId, landing => { landing.status = 'pushed'; });
      }
      case 'tasks.openPr': {
        const {channelId, taskId} = params as Methods['tasks.openPr']['params'];
        return this.changeTask(channelId, taskId, landing => { landing.prUrl = `https://${landing.remoteLabel}/pull/${120 + Number(taskId)}`; });
      }
      case 'tasks.diff': {
        const {channelId, taskId} = params as Methods['tasks.diff']['params'];
        return this.diffs.get(`${channelId}/${taskId}`) ?? '';
      }
      case 'projects.create': {
        const {name, folder, extraFolders, seed, picture} = params as Methods['projects.create']['params'];
        const root = folder ?? null;
        const created: Project = {
          id: this.id('project'),
          name: name.trim() || 'Project',
          folder: root,
          extraFolders: distinctExtraFolders(root, extraFolders ?? []),
          seed: seed?.trim() || this.id('seed'),
          picture: picture ?? null,
          notes: '',
          createdAt: Date.now(),
        };
        this.projects.push(created);
        this.changed();
        return {...created, extraFolders: [...created.extraFolders]};
      }
      case 'projects.readPicture': throw new Error('The demo has no files to read.');
      case 'projects.update': {
        const {id, name, folder, extraFolders, seed, picture, notes} = params as Methods['projects.update']['params'];
        const project = this.project(id);
        if (name !== undefined && name.trim()) project.name = name.trim();
        if (folder !== undefined) project.folder = folder;
        if (extraFolders !== undefined || folder !== undefined) {
          project.extraFolders = distinctExtraFolders(project.folder, extraFolders ?? project.extraFolders);
        }
        if (seed !== undefined && seed.trim()) project.seed = seed.trim();
        if (picture !== undefined) project.picture = picture;
        if (notes !== undefined) project.notes = notes;
        this.changed();
        return {...project, extraFolders: [...project.extraFolders]};
      }
      case 'projects.remove': {
        const {id} = params as Methods['projects.remove']['params'];
        this.project(id);
        const removed = new Set(this.channels.filter(item => item.projectId === id).map(item => item.id));
        for (const item of this.channels) {
          if (item.projectId !== id) continue;
          item.timers.forEach(clearTimeout);
          delete this.drafts[item.id];
          delete this.draftImages[item.id];
        }
        this.channels = this.channels.filter(item => item.projectId !== id);
        this.projects = this.projects.filter(item => item.id !== id);
        this.automations = this.automations.filter(automation => !removed.has(automation.channelId));
        if (this.current && removed.has(this.current)) this.current = null;
        this.changed();
        this.emit('automations', this.automationList());
        return null;
      }
      case 'projects.reorder': {
        const {ids} = params as Methods['projects.reorder']['params'];
        const at = new Map(ids.map((id, index) => [id, index]));
        this.projects = this.projects.slice().sort((a, b) => {
          const orderA = at.get(a.id);
          const orderB = at.get(b.id);
          if (orderA !== undefined && orderB !== undefined) return orderA - orderB;
          if (orderA !== undefined) return -1;
          if (orderB !== undefined) return 1;
          return a.createdAt - b.createdAt;
        });
        this.changed();
        return null;
      }
      case 'channels.create': {
        const {projectId} = params as Methods['channels.create']['params'];
        const project = this.project(projectId);
        const existingEmpty = this.channels.find(item => item.projectId === projectId && item.kind === 'channel' && !item.archived && !item.messages.length);
        if (existingEmpty) return this.view(existingEmpty);
        const newest = this.channels
          .filter(item => item.projectId === projectId && item.kind === 'channel')
          .sort((a, b) => (b.repliedAt ?? b.createdAt) - (a.repliedAt ?? a.createdAt))[0];
        const kept = this.add({id: this.id('channel'), projectId, kind: 'channel', name: 'New chat', folder: project.folder, model: null, worktree: true});
        kept.extraFolders = [...project.extraFolders];
        kept.team = newest?.team ?? this.team;
        this.changed();
        return this.view(kept);
      }
      case 'channels.autoContinue': {
        const {id, on} = params as Methods['channels.autoContinue']['params'];
        this.find(id).autoContinue = on;
        this.changed();
        return null;
      }
      case 'channels.continue': {
        const kept = this.find((params as Methods['channels.continue']['params']).id);
        kept.waiting = null;
        this.unpause(kept, 'working');
        return null;
      }
      case 'channels.rename': {
        const {id, name} = params as Methods['channels.rename']['params'];
        this.find(id).name = name;
        this.changed();
        return null;
      }
      case 'channels.remove': {
        const {id} = params as Methods['channels.remove']['params'];
        this.find(id).timers.forEach(clearTimeout);
        delete this.drafts[id];
        delete this.draftImages[id];
        this.channels = this.channels.filter(item => item.id !== id);
        this.automations = this.automations.filter(automation => automation.channelId !== id);
        if (this.current === id) this.current = null;
        this.changed();
        this.emit('automations', this.automationList());
        return null;
      }
      case 'channels.setFolder': {
        const {id, folder, extraFolders} = params as Methods['channels.setFolder']['params'];
        const kept = this.find(id);
        if (kept.kind === 'dm' && kept.messages.length && folder !== kept.folder) throw new Error('A chat keeps its folder once it has a message.');
        kept.folder = folder;
        kept.extraFolders = distinctExtraFolders(folder, extraFolders ?? kept.extraFolders);
        this.emit('channel', this.view(kept));
        return this.view(kept);
      }
      case 'channels.land': {
        const {id, action} = params as Methods['channels.land']['params'];
        const kept = this.find(id);
        if (kept.landing) {
          const nextStatus = action === 'apply' ? 'appliedLocal'
            : action === 'applyAndPush' || action === 'push' ? 'appliedPushed'
            : action === 'pushBranch' ? 'branchPushed'
            : action === 'keep' ? (kept.landing.status === 'pushBlocked' ? 'appliedLocal' : 'keptSeparate')
            : kept.landing.status;
          kept.landing = {...kept.landing, status: nextStatus, error: null};
          this.changed();
        }
        return this.view(kept);
      }
      case 'channels.setDraft': {
        const {id, body} = params as Methods['channels.setDraft']['params'];
        if (body.trim()) this.drafts[id] = body;
        else delete this.drafts[id];
        return null;
      }
      case 'channels.setDraftImages': {
        const {id, images} = params as Methods['channels.setDraftImages']['params'];
        if (images.length) this.draftImages[id] = images;
        else delete this.draftImages[id];
        return null;
      }
      case 'channels.draftImages': {
        const {id} = params as Methods['channels.draftImages']['params'];
        return this.draftImages[id] ?? [];
      }
      case 'channels.compact': return {used: 9_200, window: 200_000, cached: 0, compacting: false, hasSession: true};
      case 'channels.open': {
        const {id, setCurrent} = params as Methods['channels.open']['params'];
        const kept = this.find(id);
        if (setCurrent !== false) {
          this.current = id;
          this.settings.lastChats = {...this.settings.lastChats, [kept.projectId]: id};
        }
        if (kept.unread) { kept.unread = 0; this.emit('channel', this.view(kept)); }
        const last = new Map<string, Step>();
        for (const step of kept.steps) if (step.kind === 'tool') last.set(step.handle, step);
        return {messages: [...kept.messages], activity: [...kept.activity.values()].filter(item => item.working), last: [...last.values()],
          tasks: kept.tasks.map(task => ({...task}))};
      }
      case 'channels.read': {
        const kept = this.find((params as Methods['channels.read']['params']).id);
        if (kept.unread) { kept.unread = 0; this.emit('channel', this.view(kept)); }
        return null;
      }
      case 'dms.create': {
        const {projectId, provider, model, effort, fast} = params as Methods['dms.create']['params'];
        const project = this.project(projectId);
        const newestIn = (list: Kept[]) => list.filter(item => item.kind === 'dm' && item.model)
          .sort((a, b) => (b.repliedAt ?? b.createdAt) - (a.repliedAt ?? a.createdAt))[0]?.model ?? null;
        const base = provider && model
          ? {provider, model, effort: effort ?? this.settings.efforts[`${provider}/${model}`] ?? 'default', fast: !!fast}
          : (newestIn(this.channels.filter(item => item.projectId === projectId)) ?? newestIn(this.channels) ?? defaultSeat());
        const seat: Seat = {
          provider: base.provider,
          model: base.model,
          effort: effort ?? base.effort,
          fast: fast ?? base.fast,
        };
        const existingEmpty = this.channels.find(item => item.projectId === projectId && item.kind === 'dm' && !item.archived && !item.messages.length);
        if (existingEmpty) {
          existingEmpty.model = seat;
          this.changed();
          return this.view(existingEmpty);
        }
        const kept = this.add({id: this.id('dm'), projectId, kind: 'dm', name: 'New chat', folder: project.folder, model: seat, worktree: false});
        kept.extraFolders = [...project.extraFolders];
        this.changed();
        return this.view(kept);
      }
      case 'dms.setModel': {
        const {id, provider, model, effort, fast} = params as Methods['dms.setModel']['params'];
        const kept = this.find(id);
        if (kept.kind !== 'dm') throw new Error('Only a direct chat has one model.');
        if (kept.messages.length) throw new Error('A direct chat keeps its model once it has a message.');
        kept.model = {provider, model, effort: effort ?? this.settings.efforts[`${provider}/${model}`] ?? 'default', fast: !!fast};
        this.emit('channel', this.view(kept));
        return this.view(kept);
      }
      case 'dms.archive': case 'dms.unarchive': {
        const archived = method === 'dms.archive';
        for (const id of (params as Methods['dms.archive']['params']).ids) {
          const kept = this.channels.find(item => item.id === id);
          if (!kept || kept.archived === archived) continue;
          kept.archived = archived;
          kept.archivedAt = archived ? Date.now() : null;
          this.emit('channel', this.view(kept));
        }
        return null;
      }
      case 'dms.setWorkspace': {
        const {id, worktree} = params as Methods['dms.setWorkspace']['params'];
        const kept = this.find(id);
        if (kept.messages.length) throw new Error('A chat keeps its workspace once it has a message.');
        kept.worktree = worktree;
        this.emit('channel', this.view(kept));
        return this.view(kept);
      }
      case 'dms.setEffort': {
        const {id, effort, fast} = params as Methods['dms.setEffort']['params'];
        const kept = this.find(id);
        if (kept.model) kept.model = {...kept.model, ...(effort !== undefined ? {effort} : null), ...(fast !== undefined ? {fast} : null)};
        this.emit('channel', this.view(kept));
        return this.view(kept);
      }
      case 'steps': {
        const {channelId, runId, handle, limit, beforeId} = params as Methods['steps']['params'];
        const matched = this.find(channelId).steps.filter(
          step => step.runId === runId && step.handle === handle && (beforeId == null || step.id < beforeId),
        );
        return limit != null && matched.length > limit ? matched.slice(matched.length - limit) : matched;
      }
      case 'steps.watch':
        return null;
      case 'send': {
        const {channelId, body, images, threadId} = params as Methods['send']['params'];
        const kept = this.find(channelId);
        if (threadId) {
          const pictures = images?.map(image => ({path: image.uri, mediaType: image.mediaType ?? 'image/png'}));
          return this.reply(kept, threadId, body, pictures);
        }
        delete this.drafts[channelId];
        delete this.draftImages[channelId];
        const runId = this.id('run');
        if (kept.waiting) { kept.waiting = null; kept.question = null; }
        // Writing in an archived chat brings it back.
        if (kept.archived) { kept.archived = false; kept.archivedAt = null; this.emit('channel', this.view(kept)); }
        if (kept.pausedUntil) this.unpause(kept, 'working');
        // A new chat is named by its first message.
        if (!kept.messages.length && kept.name === 'New chat') kept.name = body.trim().split(/\s+/).slice(0, 5).join(' ') || kept.name;
        // A pasted or chosen image stays in the page: its `data:` address is its path, and `images.read` gives it back.
        const pictures = images?.map(image => ({path: image.uri, mediaType: image.mediaType ?? 'image/png'}));
        const message = this.say(kept, runId, 'user', ['lead'], 'message', true, body, null, Date.now(), pictures);
        if (kept.working) { kept.queue.push({body, runId, id: message.id}); this.changed(); }
        else this.start(kept, runId, body);
        return message;
      }
      // No agent of the demo asks before it uses a tool.
      case 'channels.allow': return null;
      case 'send.now': {
        // The run under way ends where it is, and the next starts on what waits.
        const kept = this.find((params as Methods['send.now']['params']).channelId);
        if (!kept.working || !kept.queue.some(waiting => waiting.id)) return null;
        kept.timers.forEach(clearTimeout);
        for (const [handle, activity] of kept.activity) if (activity.working) this.doing(kept, handle, false, '');
        this.finish(kept);
        return null;
      }
      case 'send.cancel': {
        const {channelId, messageId} = params as Methods['send.cancel']['params'];
        const kept = this.find(channelId);
        const index = messageId
          ? kept.queue.findIndex(item => item.id === messageId)
          : kept.queue.map(item => !!item.id).lastIndexOf(true);
        if (index < 0) return null;
        const [removed] = kept.queue.splice(index, 1);
        if (!removed.id) return null;
        kept.messages = kept.messages.filter(item => item.id !== removed.id);
        this.emit('messageremoved', {channelId, messageId: removed.id});
        this.changed();
        return removed.body;
      }
      case 'stop': {
        const {channelId, taskId} = params as Methods['stop']['params'];
        if (taskId) this.stopTask(this.find(channelId), taskId);
        else this.stop(this.find(channelId));
        return null;
      }
    }
    throw new Error(`The demo does not do ${method}.`);
  }
}
