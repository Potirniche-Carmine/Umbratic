// Demo engine for the website: holds the sample world state and plays scripted runs for `handlers.ts`.
import type {Activity, Agent, Automation, Browser, BrowserState, Channel, Events, ImageAttachment, LocalModels, Message, MessageKind, Methods, Project, ProviderId, Settings,
  Snapshot, Step, Task, Team} from '../../../../packages/app/src/protocol';
import {question} from '../../../../packages/app/src/runs';
import {HOME} from './files';
import {buildHandlers, teamOf, type Handlers} from './handlers';
import {beats, followUp, type Beat, type Changes, type Script} from './script';
import {anything, AUTOMATIONS, CHANNELS, chatAnswer, DRAFT, LOCAL, PROJECTS as START_PROJECTS, PROVIDERS, receipt, type Start} from './world';

export type EngineStatus = 'connecting' | 'open' | 'reconnecting';
export type EngineLink = Pick<Engine, 'status' | 'call' | 'on' | 'onBehind' | 'onStatus' | 'close'>;

type SayInput = {runId: string; from: string; to: string[]; kind: MessageKind; main: boolean; body: string; verdict?: Message['verdict']; at?: number; images?: Message['images']; thread?: string | null; author?: Message['author']};
export type Kept = Omit<Channel, 'context'> & {
  messages: Message[]; steps: Step[]; activity: Map<string, Activity>; seq: number; tasks: Task[];
  /** What is still to come in each task, by its id: what stopping it calls off. */
  taskTimers: Map<string, ReturnType<typeof setTimeout>[]>; started: string[];
  timers: ReturnType<typeof setTimeout>[]; run: string | null;
  /** What waits for the run to end; `id` is the person's message it is. */
  queue: {body: string; runId: string; id?: string}[];
  /** The script for what the person writes next here, when there is one: the draft's, or the rest of a question's. */
  next: ((body: string) => Script | null) | null;
};

type ListenerMap = {[E in keyof Events]?: Set<(data: Events[E]) => void>};

/** What the page that holds the demo sets before it starts: the widths that fit its frame. */
const shown: Partial<Settings> = {};
export function configure(settings: Partial<Settings>) { Object.assign(shown, settings); }

const STOPPED = 'Stopped before the team finished.';
const PROJECTS_DIR = `${HOME}/Projects`;
const providerOf = (id: ProviderId) => PROVIDERS.find(item => item.id === id) ?? PROVIDERS[0];

function beatTask(beat: Beat): string | undefined {
  return beat.type === 'done' ? undefined : beat.task;
}

export type DemoCore = Engine;

export class Engine {
  status: EngineStatus = 'connecting';
  projects: Project[] = [];
  channels: Kept[] = [];
  diffs = new Map<string, string>();
  team: Team = teamOf({
    lead: {provider: 'claude', model: 'opus', effort: 'default', fast: false},
    workers: [{provider: 'codex', model: 'gpt-6.2-sol', effort: 'default', fast: false}, {provider: 'codex', model: 'gpt-6.2-sol', effort: 'default', fast: false}],
    reviewer: {provider: 'antigravity', model: 'gemini-4-hydrogen', effort: 'default', fast: false},
    review: true, access: 'auto',
  });
  current: string | null = CHANNELS[0].id;
  drafts: Record<string, string> = {[DRAFT.channel]: DRAFT.body};
  /** The pictures of unsent drafts, by channel, as the page has them. */
  draftImages: Record<string, ImageAttachment[]> = {};
  settings: Settings = {
    theme: 'system', sendWithEnter: true, checkUpdates: false, shortcuts: {}, userName: '', composerWidth: null, panelWidth: null, sidebarWidth: null,
    keepAwake: 'off', suggestReplies: true, boardWorkers: true, boardHours: 24, autoArchiveHours: 48,
    browser: {claude: false, codex: false, antigravity: false, grok: false, opencode: false, chosen: null},
    computer: {claude: false, codex: false, antigravity: false, grok: false, opencode: false},
    copyIgnored: ['.env', '.env.local', '.env.development'], queueMessages: false, bigJobs: 'workers', efforts: {}, lastChats: {}, dmModels: [],
    localInternet: false, localModels: {}, dictationEngine: 'local', dictationDevice: null,
    notifications: {questions: true, tasks: true, automations: true, sound: true}, ...shown,
  };
  chromiumDownloaded = false;
  /** The channels' automations. They run only when the visitor says Run now: the demo keeps no time. */
  automations: Automation[] = AUTOMATIONS.map(automation => ({...automation}));
  local: LocalModels = structuredClone(LOCAL);

  private listeners: ListenerMap = {};
  private statusListeners = new Set<(status: EngineStatus) => void>();
  private ids = 0;
  private stepId = 0;
  private quiet = false;
  private closed = false;
  private handlers: Handlers;

  constructor(_url: string, _key: string) {
    this.handlers = buildHandlers(this);
    this.quiet = true;
    this.projects = START_PROJECTS.map((project, index) => ({
      id: project.id, name: project.name, folder: project.folder ? `${PROJECTS_DIR}/${project.folder}` : null, extraFolders: [],
      seed: project.seed, picture: null, notes: project.notes ?? '', createdAt: Date.now() - (START_PROJECTS.length - index) * 86_400_000,
    }));
    for (const start of CHANNELS) this.begin(start);
    this.quiet = false;
  }

  call<M extends keyof Methods>(method: M, params: Methods[M]['params']): Promise<Methods[M]['result']> {
    const fn = this.handlers[method];
    if (!fn) return Promise.reject(new Error(`The demo does not do ${method}.`));
    try {
      return Promise.resolve(fn(params));
    } catch (cause) {
      return Promise.reject(cause instanceof Error ? cause : new Error(String(cause)));
    }
  }

  on<E extends keyof Events>(event: E, listener: (data: Events[E]) => void): () => void {
    const set: Set<(data: Events[E]) => void> = this.listeners[event] ?? new Set();
    this.listeners = {...this.listeners, [event]: set};
    set.add(listener);
    return () => { set.delete(listener); };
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
    for (const channel of this.channels) channel.timers.forEach(clearTimeout);
  }

  emit<E extends keyof Events>(event: E, data: Events[E]) {
    if (this.quiet || this.closed) return;
    this.listeners[event]?.forEach(fn => fn(data));
  }

  changed() { this.emit('snapshot', this.snapshot()); }
  id(prefix: string) { return `${prefix}-${++this.ids}`; }
  commit() { return Array.from({length: 40}, () => '0123456789abcdef'[Math.floor(Math.random() * 16)]).join(''); }

  project(id: string): Project {
    const found = this.projects.find(item => item.id === id);
    if (!found) throw new Error('That project is not there any more.');
    return found;
  }

  find(id: string): Kept {
    const found = this.channels.find(item => item.id === id);
    if (!found) throw new Error('That chat is not there any more.');
    return found;
  }

  automationList(): Automation[] {
    return this.automations.filter(automation => this.channels.some(channel => channel.id === automation.channelId)).map(automation => ({...automation}));
  }

  private task(kept: Kept, id: string): Task {
    const found = kept.tasks.find(item => item.id === id);
    if (!found) throw new Error(`There is no task ${id} in this channel.`);
    return found;
  }

  private agents(kept: Kept): Agent[] {
    return kept.model ? [{...kept.model, handle: 'lead', role: 'lead', name: providerOf(kept.model.provider).agent}] : (kept.team ?? this.team).agents;
  }

  view(item: Kept): Channel {
    const context = item.kind === 'dm'
      ? {used: item.messages.length ? 18_400 + item.messages.length * 2_100 : 0, window: 200_000, cached: 0, compacting: false, hasSession: item.messages.length > 0}
      : null;
    return {
      id: item.id, projectId: item.projectId, kind: item.kind, name: item.name, folder: item.folder, extraFolders: item.extraFolders, model: item.model,
      team: item.kind === 'channel' ? (item.team ?? this.team) : undefined, worktree: item.worktree, working: item.working,
      queued: item.queue.flatMap(w => (w.id ? [w.id] : [])), sent: [], read: [], sendNow: item.queue.some(w => w.id),
      unread: item.unread, waiting: item.waiting, question: item.question, asking: null, repliedAt: item.repliedAt, context,
      landing: item.landing, pausedUntil: item.pausedUntil, pausedBy: item.pausedBy, autoContinue: item.autoContinue,
      suggestion: item.suggestion, archived: item.archived, archivedAt: item.archivedAt, createdAt: item.createdAt,
    };
  }

  snapshot(): Snapshot {
    const current: Browser = this.settings.browser.chosen === 'chromium' ? 'chromium' : 'chrome';
    const browser: BrowserState = {current, installed: ['chrome'], downloaded: this.chromiumDownloaded, download: {progress: null, error: null}, megabytes: 110};
    return {
      providers: PROVIDERS, looked: true, projects: this.projects.map(p => ({...p, extraFolders: [...p.extraFolders]})),
      channels: this.channels.map(c => this.view(c)), team: this.team, current: this.current, settings: {...this.settings},
      browser, dictation: false, drafts: {...this.drafts}, draftImages: Object.keys(this.draftImages),
      recovered: false, freshStart: false, home: HOME, data: `${HOME}/Library/Application Support/Umbratic`, version: '0.5.1',
    };
  }

  add(fields: Pick<Channel, 'id' | 'projectId' | 'kind' | 'name' | 'folder' | 'model' | 'worktree'>, createdAt = Date.now()): Kept {
    const kept: Kept = {
      ...fields, extraFolders: [], working: false, queued: [], sent: [], read: [], sendNow: false, unread: 0, waiting: null, question: null,
      asking: null, repliedAt: null, landing: null, pausedUntil: null, pausedBy: [], autoContinue: true, suggestion: null, archived: false,
      archivedAt: null, createdAt, messages: [], steps: [], activity: new Map(), seq: 0, tasks: [], taskTimers: new Map(), started: [],
      timers: [], run: null, queue: [], next: null,
    };
    this.channels.push(kept);
    return kept;
  }

  /** A chat of the sample world, with what was said in it before and the run it is in the middle of. */
  private begin(start: Start) {
    const began = start.past[0]?.at ?? Date.now() - (start.live?.started ?? 0);
    const kept = this.add({id: start.id, projectId: start.projectId, kind: start.model ? 'dm' : 'channel', name: start.name,
      folder: start.folder ? `${PROJECTS_DIR}/${start.folder}` : null, model: start.model ?? null, worktree: !!start.worktree}, began - 60_000);
    for (const past of start.past) {
      const runId = this.id('run');
      const by = this.automations.find(a => a.id === past.automation);
      if (by) this.ask(kept, runId, by, past.at);
      else this.say(kept, {runId, from: 'user', to: ['lead'], kind: 'message', main: true, body: past.body, at: past.at});
      if (past.skill) this.say(kept, {runId, from: 'lead', to: ['user'], kind: 'skill', main: true, body: past.skill, at: past.at + 20_000});
      const made = this.automations.find(a => a.id === past.scheduled);
      if (made) this.say(kept, {runId, from: 'lead', to: ['user'], kind: 'scheduled', main: true, body: JSON.stringify({id: made.id, title: made.title}), at: past.at + 20_000});
      const list = this.beatsFor(kept, past.script);
      const ids = this.taskIds(kept, list);
      for (const beat of list) this.play(kept, {runId, beat, at: past.at + beat.at, ids});
    }
    if (start.live) {
      const runId = this.id('run');
      this.say(kept, {runId, from: 'user', to: ['lead'], kind: 'message', main: true, body: start.live.body, at: Date.now() - start.live.started});
      this.run(kept, runId, start.live.script, start.live.started);
    }
    kept.unread = start.unread ?? 0;
    kept.suggestion = start.suggests ?? null;
    if (start.archivedAt != null) {
      kept.archived = true;
      kept.archivedAt = start.archivedAt;
    }
    if (start.paused) {
      kept.pausedUntil = Date.now() + start.paused.minutes * 60_000;
      kept.pausedBy = start.paused.by;
      kept.timers.push(setTimeout(() => {
        if (!kept.pausedUntil) return;
        this.unpause(kept, 'working');
        if (!kept.autoContinue) {
          kept.waiting = 'limit';
          this.changed();
        }
      }, start.paused.minutes * 60_000));
    }
    if (start.id === DRAFT.channel) kept.next = body => (body.trim() === DRAFT.body ? receipt : null);
  }

  private beatsFor(kept: Kept, script: Script): Beat[] {
    const agents = this.agents(kept);
    return beats(script, agents.filter(a => a.role === 'worker').map(a => a.handle), agents.some(a => a.role === 'reviewer'));
  }

  /** The number each task of a run will have in the channel, by its key in the script. */
  private taskIds(kept: Kept, list: Beat[]): Map<string, string> {
    const ids = new Map<string, string>();
    let next = kept.tasks.length;
    for (const beat of list) if (beat.type === 'task' && !ids.has(beat.task)) ids.set(beat.task, String(++next));
    return ids;
  }

  private schedule(kept: Kept, opts: {runId: string; list: Beat[]; ids: Map<string, string>; skip?: number}) {
    const skip = opts.skip ?? 0;
    const started = Date.now() - skip;
    for (const beat of opts.list) {
      if (beat.at <= skip) {
        this.play(kept, {runId: opts.runId, beat, at: started + beat.at, ids: opts.ids});
        continue;
      }
      const timer = setTimeout(() => this.play(kept, {runId: opts.runId, beat, at: Date.now(), ids: opts.ids}), beat.at - skip);
      kept.timers.push(timer);
      const key = beatTask(beat);
      const task = key ? opts.ids.get(key) : undefined;
      if (task) kept.taskTimers.set(task, [...(kept.taskTimers.get(task) ?? []), timer]);
    }
  }

  run(kept: Kept, runId: string, script: Script, skip = 0) {
    kept.working = true;
    kept.run = runId;
    kept.started = [];
    const list = this.beatsFor(kept, script);
    this.schedule(kept, {runId, list, ids: this.taskIds(kept, list), skip});
    this.changed();
  }

  private taskChanged(task: Task, at = Date.now()) {
    task.updatedAt = Math.max(task.updatedAt, at);
    this.emit('task', {...task});
  }

  private markReplied(kept: Kept, msg: SayInput, at: number) {
    kept.repliedAt = at;
    kept.unread += 1;
    const asked = msg.kind === 'message' ? question(msg.body) : null;
    if (msg.kind === 'error' && msg.body !== STOPPED) kept.waiting = 'stopped';
    else kept.waiting = asked ? 'question' : null;
    kept.question = asked ? asked.ask.replace(/[*_`]/g, '').trim() : null;
  }

  private noteThreadAndStarted(kept: Kept, msg: SayInput, message: Message, opts: {replied: boolean; thread: string | null; at: number}) {
    if (opts.thread) {
      const task = this.task(kept, opts.thread);
      if (msg.kind !== 'moved' && msg.kind !== 'task' && msg.from !== 'lead' && msg.from !== 'user') task.replies += 1;
      this.taskChanged(task, opts.at);
    }
    // What the lead says as its turn ends is where the tasks it started in that turn hang.
    if (opts.replied && msg.kind === 'message') {
      for (const id of kept.started.splice(0)) {
        const task = this.task(kept, id);
        task.rootSeq = message.seq;
        this.taskChanged(task, opts.at);
      }
    }
    if (opts.replied) this.changed();
  }

  say(kept: Kept, msg: SayInput): Message {
    const at = msg.at ?? Date.now();
    const thread = msg.thread ?? null;
    const agent = this.agents(kept).find(item => item.handle === msg.from);
    const message: Message = {
      id: this.id('message'), channelId: kept.id, runId: thread ? `task-${thread}` : msg.runId, seq: ++kept.seq,
      from: msg.from, to: msg.to, kind: msg.kind, main: msg.main, body: msg.body, verdict: msg.verdict ?? null,
      author: msg.author ?? (agent ? {name: agent.name, role: agent.role, provider: agent.provider, model: agent.model} : null),
      thread, at, ...(msg.images?.length ? {images: msg.images} : {}),
    };
    kept.messages.push(message);
    // A skill the lead saved is a quiet line, not a reply.
    const replied = msg.main && msg.from === 'lead' && msg.kind !== 'skill';
    if (replied || msg.from === 'user') kept.suggestion = null;
    if (replied) this.markReplied(kept, msg, at);
    // The interface marks a reply read as it arrives in the open channel: the count is up by then.
    this.emit('message', message);
    this.noteThreadAndStarted(kept, msg, message, {replied, thread, at});
    return message;
  }

  ask(kept: Kept, runId: string, a: Automation, at: number): Message {
    return this.say(kept, {runId, from: 'automation', to: ['lead'], kind: 'automation', main: true,
      body: JSON.stringify({id: a.id, title: a.title, prompt: a.prompt, skills: a.skills}), at});
  }

  /** A done task's changes land on the folder's branch as one commit, or wait with why git would not take them. */
  private land(kept: Kept, task: Task, changes: Changes) {
    const lines = changes.diff.split('\n');
    const files = lines.filter(l => l.startsWith('diff --git ')).map(l => l.replace(/^.* b\//, ''));
    const folder = kept.folder?.split('/').pop();
    this.diffs.set(`${kept.id}/${task.id}`, changes.diff);
    task.landing = {
      status: changes.blocked ? 'blocked' : 'applied', branch: 'main', commit: changes.blocked ? null : this.commit(),
      filesChanged: files.length, insertions: lines.filter(l => l.startsWith('+') && !l.startsWith('+++')).length,
      deletions: lines.filter(l => l.startsWith('-') && !l.startsWith('---')).length, files,
      remoteLabel: folder ? `github.com/you/${folder}` : null, prUrl: null, error: changes.blocked ?? null,
    };
  }

  changeTask(channelId: string, taskId: string, fn: (landing: NonNullable<Task['landing']>, task: Task) => void): Task {
    const task = this.task(this.find(channelId), taskId);
    if (!task.landing) throw new Error(`Task ${taskId} changed nothing.`);
    task.landing = {...task.landing, error: null};
    fn(task.landing, task);
    this.taskChanged(task);
    return {...task};
  }

  doing(kept: Kept, handle: string, working: boolean, note: string) {
    const activity: Activity = {channelId: kept.id, handle, working, note};
    kept.activity.set(handle, activity);
    this.emit('activity', activity);
  }

  private playTaskEvent(kept: Kept, task: Task, beat: Extract<Beat, {type: 'status' | 'moved' | 'paused'}>, opts: {runId: string; at: number}) {
    if (beat.type === 'status') {
      const changes = beat.status === 'done' ? beat.changes : undefined;
      if (changes) this.land(kept, task, changes);
      task.status = changes?.blocked ? 'waiting' : beat.status;
      this.taskChanged(task, opts.at);
      if (changes?.blocked) this.say(kept, {runId: opts.runId, from: 'lead', to: ['user'], kind: 'error', main: false, body: changes.blocked, at: opts.at, thread: task.id});
    } else if (beat.type === 'moved') {
      // The worker went on with another CLI at a usage limit: the thread says so, and the task's face is the new one's.
      this.say(kept, {runId: opts.runId, from: task.handle, to: [], kind: 'moved', main: false, body: JSON.stringify({from: beat.from, to: beat.to, until: Date.now() + 47 * 60_000}), at: opts.at, thread: task.id});
      task.author = {...task.author, provider: beat.to, name: providerOf(beat.to).agent};
      this.taskChanged(task, opts.at);
    } else {
      task.status = 'paused';
      task.resumesAt = Date.now() + beat.minutes * 60_000;
      this.taskChanged(task, opts.at);
    }
  }

  private play(kept: Kept, opts: {runId: string; beat: Beat; at: number; ids: Map<string, string>}) {
    const {runId, beat, at, ids} = opts;
    const key = beatTask(beat);
    const taskId = key ? ids.get(key) ?? null : null;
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
        const rootSeq = [...kept.messages].reverse().find(m => m.main && m.from === 'lead')?.seq ?? 0;
        kept.tasks.push({id: taskId, channelId: kept.id, handle: beat.handle, title: beat.title, status: 'working', writes: true, request: beat.body,
          author: {name: agent.name, role: agent.role, provider: agent.provider, model: agent.model}, replies: 0, rootSeq, landing: null, resumesAt: null, createdAt: at, updatedAt: at});
        kept.started.push(taskId);
        this.say(kept, {runId, from: 'lead', to: [beat.handle], kind: 'task', main: false, body: beat.body, at, thread: taskId});
        break;
      }
      case 'status': case 'moved': case 'paused': if (task) this.playTaskEvent(kept, task, beat, {runId, at}); break;
      case 'post': this.say(kept, {runId, from: beat.from, to: beat.to, kind: beat.kind, main: beat.main, body: beat.body, verdict: beat.verdict, at, images: beat.images, thread: taskId, author: beat.author}); break;
      case 'done': this.finish(kept); break;
    }
  }

  finish(kept: Kept) {
    kept.timers = [];
    kept.working = false;
    kept.run = null;
    const waiting = kept.queue.shift();
    if (waiting) {
      this.start(kept, waiting.runId, waiting.body);
      return;
    }
    this.changed();
  }

  private start(kept: Kept, runId: string, body: string) {
    const next = kept.next;
    kept.next = null;
    const folder = kept.folder?.split('/').pop() ?? kept.name;
    this.run(kept, runId, next?.(body) ?? (kept.kind === 'dm' ? chatAnswer(body) : anything(body, {id: folder, name: kept.name})));
  }

  unpause(kept: Kept, then: 'stopped' | 'working') {
    kept.pausedUntil = null;
    kept.pausedBy = [];
    if (then === 'stopped') {
      for (const task of kept.tasks) {
        if (task.status !== 'paused') continue;
        task.status = 'stopped';
        task.resumesAt = null;
        this.taskChanged(task);
      }
    }
    this.changed();
  }

  /** With no run going and no task at work, the channel is no longer at work. */
  private settle(kept: Kept) {
    if (kept.run || kept.tasks.some(t => t.status === 'working') || !kept.working) return;
    kept.working = false;
    this.changed();
  }

  setArchived(ids: string[], archived: boolean) {
    for (const id of ids) {
      const kept = this.channels.find(c => c.id === id);
      if (!kept || kept.archived === archived) continue;
      kept.archived = archived;
      kept.archivedAt = archived ? Date.now() : null;
      this.emit('channel', this.view(kept));
    }
  }

  send(channelId: string, body: string, images?: ImageAttachment[], threadId?: string): Message {
    const kept = this.find(channelId);
    // A pasted or chosen image stays in the page: its `data:` address is its path, and `images.read` gives it back.
    const pictures = images?.map(img => ({path: img.uri, mediaType: img.mediaType ?? 'image/png'}));
    if (threadId) return this.reply(kept, threadId, body, pictures);
    delete this.drafts[channelId];
    delete this.draftImages[channelId];
    const runId = this.id('run');
    if (kept.waiting) {
      kept.waiting = null;
      kept.question = null;
    }
    // Writing in an archived chat brings it back.
    if (kept.archived) {
      kept.archived = false;
      kept.archivedAt = null;
      this.emit('channel', this.view(kept));
    }
    if (kept.pausedUntil) this.unpause(kept, 'working');
    // A new chat is named by its first message.
    if (!kept.messages.length && kept.name === 'New chat') kept.name = body.trim().split(/\s+/).slice(0, 5).join(' ') || kept.name;
    const message = this.say(kept, {runId, from: 'user', to: ['lead'], kind: 'message', main: true, body, images: pictures});
    if (kept.working) {
      kept.queue.push({body, runId, id: message.id});
      this.changed();
    } else {
      this.start(kept, runId, body);
    }
    return message;
  }

  stop(channelId: string, taskId?: string) {
    const kept = this.find(channelId);
    if (taskId) {
      const task = this.task(kept, taskId);
      if (task.status !== 'working' && task.status !== 'waiting' && task.status !== 'paused') return;
      task.resumesAt = null;
      kept.taskTimers.get(taskId)?.forEach(clearTimeout);
      kept.taskTimers.delete(taskId);
      if (kept.activity.get(task.handle)?.working) this.doing(kept, task.handle, false, '');
      task.status = 'stopped';
      this.taskChanged(task);
      this.settle(kept);
      return;
    }
    if (kept.pausedUntil) this.unpause(kept, 'stopped');
    if (!kept.working) return;
    kept.timers.forEach(clearTimeout);
    kept.timers = [];
    kept.taskTimers.clear();
    kept.queue = [];
    for (const [handle, a] of kept.activity) if (a.working) this.doing(kept, handle, false, '');
    for (const t of kept.tasks) if (t.status === 'working') { t.status = 'stopped'; this.taskChanged(t); }
    const runId = kept.run;
    kept.working = false;
    kept.run = null;
    if (runId) this.say(kept, {runId, from: 'lead', to: ['user'], kind: 'error', main: true, body: STOPPED});
    this.changed();
  }

  /** The person writes in a task's thread: its worker reads it and goes on. */
  private reply(kept: Kept, id: string, body: string, images?: Message['images']): Message {
    const task = this.task(kept, id);
    if (task.status === 'done' || task.status === 'stopped') throw new Error(`Task ${id} is over: start a new task for more.`);
    const message = this.say(kept, {runId: kept.run ?? this.id('run'), from: 'user', to: [task.handle], kind: 'message', main: false, body, images, thread: id});
    if (task.status !== 'working') {
      task.status = 'working';
      task.resumesAt = null;
      this.taskChanged(task);
      kept.working = true;
      this.changed();
      const list = followUp(task.handle, body.trim(), this.agents(kept).some(a => a.role === 'reviewer'));
      this.schedule(kept, {runId: `task-${id}`, list, ids: new Map([['reply', id]])});
      kept.timers.push(setTimeout(() => this.settle(kept), Math.max(...list.map(b => b.at)) + 10));
    }
    return message;
  }
}
