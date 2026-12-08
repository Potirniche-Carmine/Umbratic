// The engine of the website's demo. The interface's `useEngine` takes this in place of `packages/app/src/engine.ts`
// (`apps/web/build.mjs --demo` swaps it in): the same calls and events, answered in the page from the sample world in
// `world.ts`, with each run played from a script. Nothing is stored and nothing goes over the network.
import type {Activity, Agent, Auto, Events, Extensions, FileView, Folder, Message, MessageKind, Methods, ProviderId, SavedSeats, Seat, Settings,
  Snapshot, Speed, Step, Team, TeamChoice, Workstream} from '../../../../packages/app/src/protocol';
import {question} from '../../../../packages/app/src/runs';
import {beats, type Beat, type Script} from './script';
import {anything, DISK, DRAFT, FILES, FOLDERS, HOME, PROVIDERS, receipt, search, WORKSTREAMS, type Start} from './world';

export type EngineStatus = 'connecting' | 'open' | 'reconnecting';

/** What the page that holds the demo sets before it starts: the widths that fit its frame. */
const shown: Partial<Settings> = {};
export function configure(settings: Partial<Settings>) { Object.assign(shown, settings); }

const STOPPED = 'Stopped before the team finished.';

// Who sits where on an automatic team, as `crates/umbratic-engine/src/auto.rs` says.
const LEAD: ProviderId[] = ['claude', 'codex', 'antigravity', 'grok'];
const WORKERS: ProviderId[] = ['antigravity', 'claude', 'codex', 'grok'];
const REVIEWER: ProviderId[] = ['antigravity', 'claude', 'codex', 'grok'];
const STRONGEST: Record<ProviderId, string | null> = {claude: 'fable', codex: 'gpt-6.2-astra', antigravity: 'gemini-4-neon', grok: null};
const EVERYDAY: Record<ProviderId, string | null> = {claude: 'opus', codex: 'gpt-6.2-sol', antigravity: 'gemini-4-hydrogen', grok: null};
const SPEED: Record<Speed, string[]> = {fast: ['low', 'medium', 'high'], balanced: ['medium', 'high', 'low'], thorough: ['high', 'xhigh', 'medium']};

const providerOf = (id: ProviderId) => PROVIDERS.find(item => item.id === id)!;

function seat(id: ProviderId, strong: boolean, speed: Speed): Seat {
  const models = providerOf(id).models;
  const useStrong = strong && (id !== 'claude' || speed === 'thorough');
  const wanted = useStrong ? [STRONGEST[id], EVERYDAY[id]] : [EVERYDAY[id], STRONGEST[id]];
  const model = wanted.map(name => models.find(item => item.id === name)).find(Boolean) ?? models[0];
  const effort = SPEED[speed].find(level => model.efforts.includes(level)) ?? model.efforts[0] ?? 'default';
  return {provider: id, model: model.id, effort};
}

function seated(auto: Auto, workers: number): SavedSeats {
  const lead = auto.lead ?? LEAD[0];
  const working = auto.workers ?? WORKERS[0];
  const reviewer = auto.reviewer ?? REVIEWER.find(id => id !== lead) ?? lead;
  return {lead: seat(lead, true, auto.speed), workers: Array.from({length: workers}, () => seat(working, false, auto.speed)), reviewer: seat(reviewer, true, auto.speed)};
}

function agentsOf(seats: SavedSeats): Agent[] {
  const agent = (handle: string, role: Agent['role'], at: Seat): Agent => ({...at, handle, role, name: providerOf(at.provider).agent});
  return [agent('lead', 'lead', seats.lead), ...seats.workers.map((at, index) => agent(`worker-${index + 1}`, 'worker', at)),
    ...(seats.reviewer ? [agent('reviewer', 'reviewer', seats.reviewer)] : [])];
}

function seatsOf(team: Team): SavedSeats {
  const toSeat = (agent: Agent): Seat => ({provider: agent.provider, model: agent.model, effort: agent.effort});
  const reviewer = team.agents.find(agent => agent.role === 'reviewer');
  return {lead: toSeat(team.agents[0]), workers: team.agents.filter(agent => agent.role === 'worker').map(toSeat), reviewer: reviewer ? toSeat(reviewer) : null};
}

/** A workstream as the demo keeps it: what the interface sees, its chat and log, and the run it is playing. */
type Kept = Omit<Workstream, 'context'> & {
  messages: Message[]; steps: Step[]; activity: Map<string, Activity>; seq: number;
  timers: ReturnType<typeof setTimeout>[]; run: string | null; queue: {body: string; runId: string}[];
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
  private folders: Folder[] = FOLDERS.map(folder => ({...folder}));
  private workstreams: Kept[] = [];
  private current: string | null = DRAFT.workstream;
  private drafts: Record<string, string> = {[DRAFT.workstream]: DRAFT.body};
  private settings: Settings = {theme: 'system', sendWithEnter: true, reviewRounds: 2, maxWorkers: 3, access: 'auto', checkUpdates: false, shortcuts: {},
    userName: '', composerWidth: null, panelWidth: null, sidebarWidth: null, showContext: false, keepAwake: false,
    browser: {enabled: false, claude: true, codex: true, antigravity: true, grok: true},
    worktrees: true, copyIgnored: ['.env', '.env.local', '.env.development'], reviewCadence: 'completion', landingMode: 'ask', expert: false,
    autoNewTopic: true, autoNewTopicDirect: false, ...shown};
  private ids = 0;
  private stepId = 0;
  private quiet = false;
  private closed = false;

  constructor(_url: string, _key: string) {
    this.quiet = true;
    for (const start of WORKSTREAMS) this.begin(start);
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
    for (const workstream of this.workstreams) workstream.timers.forEach(clearTimeout);
  }

  // ---- what it keeps

  private emit<E extends keyof Events>(event: E, data: Events[E]) {
    if (this.quiet || this.closed) return;
    this.listeners.get(event)?.forEach(listener => (listener as (data: Events[E]) => void)(data));
  }

  private changed() { this.emit('snapshot', this.snapshot()); }

  private id(prefix: string) { return `${prefix}-${++this.ids}`; }

  private view(item: Kept): Workstream {
    const context = item.team.mode === 'direct'
      ? {used: 0, window: 200_000, cached: 0, compacting: false, hasSession: false}
      : null;
    return {id: item.id, folderId: item.folderId, name: item.name, team: item.team, working: item.working, unread: item.unread,
      waiting: item.waiting, repliedAt: item.repliedAt, context, landing: item.landing ?? null, isolated: item.isolated ?? null};
  }

  private snapshot(): Snapshot {
    return {providers: PROVIDERS, folders: [...this.folders], workstreams: this.workstreams.map(item => this.view(item)), current: this.current,
      settings: {...this.settings}, drafts: {...this.drafts}, home: HOME, data: `${HOME}/Library/Application Support/Umbratic`, version: '0.1.0'};
  }

  private find(id: string): Kept {
    const found = this.workstreams.find(item => item.id === id);
    if (!found) throw new Error('That workstream is not there any more.');
    return found;
  }

  private team(choice: TeamChoice, before: Team | null): Team {
    const mode = choice.mode ?? (choice.auto ? 'auto' : 'custom');
    if (mode === 'direct') {
      const saved = before?.mode === 'custom' ? seatsOf(before) : (before?.saved ?? null);
      const leadAgent: Agent = {...choice.lead, handle: 'lead', role: 'lead', name: providerOf(choice.lead.provider).agent};
      return {agents: [leadAgent], access: choice.access, auto: null, mode: 'direct', ...(saved ? {saved} : null)};
    }
    if (mode === 'auto') {
      const auto = choice.auto ?? {lead: null, workers: null, reviewer: null, speed: 'balanced'};
      const saved = before ? (before.mode !== 'custom' ? before.saved ?? null : seatsOf(before)) : null;
      return {agents: agentsOf(seated(auto, this.settings.maxWorkers)), access: choice.access, auto, mode: 'auto', ...(saved ? {saved} : null)};
    }
    const seats = before && before.mode !== 'custom'
      ? (before.saved
        ? {...before.saved, ...(before.mode === 'direct' ? {lead: choice.lead} : null)}
        : {lead: choice.lead, workers: choice.workers.slice(0, 1), reviewer: choice.reviewer})
      : {lead: choice.lead, workers: choice.workers, reviewer: choice.reviewer};
    return {agents: agentsOf(seats), access: choice.access, auto: null, mode: 'custom'};
  }

  private automatic(reviewer: ProviderId | null = null): Team {
    const auto: Auto = {lead: null, workers: null, reviewer, speed: 'balanced'};
    return {agents: agentsOf(seated(auto, this.settings.maxWorkers)), access: this.settings.access, auto, mode: 'auto'};
  }

  private add(id: string, folderId: string, name: string, team: Team): Kept {
    const kept: Kept = {id, folderId, name, team, working: false, unread: 0, waiting: null, repliedAt: null, landing: null, isolated: null,
      messages: [], steps: [], activity: new Map(), seq: 0, timers: [], run: null, queue: [], next: null};
    this.workstreams.push(kept);
    return kept;
  }

  /** A workstream of the sample world, with what was said in it before and the run it is in the middle of. */
  private begin(start: Start) {
    const kept = this.add(start.id, start.folder, start.name, this.automatic(start.reviewer ?? null));
    for (const past of start.past) {
      const runId = this.id('run');
      this.say(kept, runId, 'user', ['lead'], 'message', true, past.body, null, past.at);
      for (const beat of this.beatsFor(kept, past.script)) this.play(kept, runId, beat, past.at + beat.at);
    }
    if (start.live) {
      const runId = this.id('run');
      const began = Date.now() - start.live.started;
      this.say(kept, runId, 'user', ['lead'], 'message', true, start.live.body, null, began);
      this.run(kept, runId, start.live.script, start.live.started);
    }
    kept.unread = start.unread ?? 0;
    if (start.id === DRAFT.workstream) kept.next = body => (body.trim() === DRAFT.body ? receipt : null);
    if (kept.waiting === 'question') kept.next = choice => search(choice);
  }

  private beatsFor(kept: Kept, script: Script): Beat[] {
    const workers = kept.team.agents.filter(agent => agent.role === 'worker').map(agent => agent.handle);
    return beats(script, workers, kept.team.agents.some(agent => agent.role === 'reviewer'));
  }

  /** Plays a script in a workstream, `skip` milliseconds in: what came before that at once, the rest as it comes. */
  private run(kept: Kept, runId: string, script: Script, skip = 0) {
    kept.working = true;
    kept.run = runId;
    const started = Date.now() - skip;
    for (const beat of this.beatsFor(kept, script)) {
      if (beat.at <= skip) { this.play(kept, runId, beat, started + beat.at); continue; }
      kept.timers.push(setTimeout(() => this.play(kept, runId, beat, Date.now()), beat.at - skip));
    }
    this.changed();
  }

  private say(kept: Kept, runId: string, from: string, to: string[], kind: MessageKind, main: boolean, body: string, verdict: Message['verdict'], at: number,
    images?: Message['images']): Message {
    const agent = kept.team.agents.find(item => item.handle === from);
    const message: Message = {id: this.id('message'), workstreamId: kept.id, runId, seq: ++kept.seq, from, to, kind, main, body, verdict,
      author: agent ? {name: agent.name, role: agent.role, provider: agent.provider, model: agent.model} : null, at, ...(images?.length ? {images} : {})};
    kept.messages.push(message);
    const replied = main && from === 'lead';
    if (replied) {
      kept.repliedAt = at;
      kept.unread += 1;
      kept.waiting = kind === 'error' && body !== STOPPED ? 'stopped' : kind === 'message' && question(body) ? 'question' : null;
    }
    // The interface marks a reply read as it arrives in the open workstream: the count is up by then.
    this.emit('message', message);
    if (replied) this.changed();
    return message;
  }

  private doing(kept: Kept, handle: string, working: boolean, note: string) {
    const activity: Activity = {workstreamId: kept.id, handle, working, note};
    kept.activity.set(handle, activity);
    this.emit('activity', activity);
  }

  private play(kept: Kept, runId: string, beat: Beat, at: number) {
    switch (beat.type) {
      case 'busy': this.doing(kept, beat.handle, true, beat.note); break;
      case 'idle': this.doing(kept, beat.handle, false, ''); break;
      case 'step': {
        const step: Step = {id: ++this.stepId, workstreamId: kept.id, runId, handle: beat.handle, after: kept.seq, kind: beat.did.kind,
          body: beat.did.body, detail: beat.did.detail ?? null, at};
        kept.steps.push(step);
        this.emit('step', step);
        break;
      }
      case 'post': this.say(kept, runId, beat.from, beat.to, beat.kind, beat.main, beat.body, beat.verdict, at); break;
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
    const folder = this.folders.find(item => item.id === kept.folderId) ?? {id: kept.folderId, name: kept.name};
    this.run(kept, runId, next?.(body) ?? anything(body, folder));
  }

  private stop(kept: Kept) {
    if (!kept.working || !kept.run) return;
    kept.timers.forEach(clearTimeout);
    kept.timers = [];
    kept.queue = [];
    for (const [handle, activity] of kept.activity) if (activity.working) this.doing(kept, handle, false, '');
    const runId = kept.run;
    kept.working = false;
    kept.run = null;
    this.say(kept, runId, 'lead', ['user'], 'error', true, STOPPED, null, Date.now());
    this.changed();
  }

  private file(folderId: string, path: string): FileView {
    const folder = this.folders.find(item => item.id === folderId);
    const root = folder ? `${folder.path}/` : '';
    const relativePath = path.startsWith(root) ? path.slice(root.length) : path.replace(/^\.?\//, '');
    const content = FILES[folderId]?.[relativePath]
      ?? `// ${relativePath}\n//\n// The demo's folders are samples: this file is only named in the chat.\n`;
    return {path: `${root}${relativePath}`, relativePath, name: relativePath.split('/').pop() ?? relativePath, content,
      lines: content.split('\n').length - 1, truncated: false, binary: false, size: content.length};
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
      case 'settings.set': {
        this.settings = {...this.settings, ...(params as Partial<Settings>)};
        this.changed();
        return {...this.settings};
      }
      case 'browse': {
        const {path, files} = params as Methods['browse']['params'];
        const at = (path ?? HOME).replace(/\/+$/, '') || HOME;
        const entries = (DISK[at] ?? []).map(name => ({name: name.replace(/\/$/, ''), path: `${at}/${name.replace(/\/$/, '')}`, folder: name.endsWith('/')}))
          .filter(entry => entry.folder || files);
        return {path: at, parent: at === HOME || !at.startsWith(HOME) ? null : at.slice(0, at.lastIndexOf('/')), entries};
      }
      case 'files.read': {
        const {folderId, path} = params as Methods['files.read']['params'];
        return this.file(folderId, path);
      }
      case 'skills.read': return '';
      case 'images.read': return (params as Methods['images.read']['params']).path;
      case 'folders.add': {
        const {path, name} = params as Methods['folders.add']['params'];
        const found = this.folders.find(item => item.path === path);
        if (found) return found;
        const base = path.split('/').filter(Boolean).pop() ?? 'folder';
        const id = this.folders.some(item => item.id === base) ? this.id(base) : base;
        const folder: Folder = {id, name: name ?? base.replace(/[-_]+/g, ' ').replace(/^\p{Ll}/u, letter => letter.toUpperCase()), path};
        this.folders.push(folder);
        this.add(this.id('workstream'), id, 'Default', this.automatic('codex'));
        this.changed();
        return folder;
      }
      case 'folders.rename': {
        const {id, name} = params as Methods['folders.rename']['params'];
        this.folders = this.folders.map(item => (item.id === id ? {...item, name} : item));
        this.changed();
        return null;
      }
      case 'folders.remove': {
        const {id} = params as Methods['folders.remove']['params'];
        this.workstreams.filter(item => item.folderId === id).forEach(item => {
          item.timers.forEach(clearTimeout);
          delete this.drafts[item.id];
        });
        this.workstreams = this.workstreams.filter(item => item.folderId !== id);
        this.folders = this.folders.filter(item => item.id !== id);
        if (this.current && !this.workstreams.some(item => item.id === this.current)) this.current = null;
        this.changed();
        return null;
      }
      case 'workstreams.create': {
        const {folderId, name} = params as Methods['workstreams.create']['params'];
        const newest = [...this.workstreams].reverse().find(item => item.folderId === folderId);
        const kept = this.add(this.id('workstream'), folderId, name, newest ? newest.team : this.automatic('codex'));
        this.changed();
        return this.view(kept);
      }
      case 'workstreams.rename': {
        const {id, name} = params as Methods['workstreams.rename']['params'];
        this.find(id).name = name;
        this.changed();
        return null;
      }
      case 'workstreams.remove': {
        const {id} = params as Methods['workstreams.remove']['params'];
        const removed = this.find(id);
        removed.timers.forEach(clearTimeout);
        delete this.drafts[id];
        this.workstreams = this.workstreams.filter(item => item.id !== id);
        if (this.current === id) this.current = null;
        if (!this.workstreams.some(item => item.folderId === removed.folderId)) {
          const fallback = this.add(this.id('workstream'), removed.folderId, 'Default', this.automatic('codex'));
          this.current = fallback.id;
        }
        this.changed();
        return null;
      }
      case 'workstreams.setTeam': {
        const {id, team} = params as Methods['workstreams.setTeam']['params'];
        const kept = this.find(id);
        if (kept.working) throw new Error('Wait for the team to finish before changing the team.');
        kept.team = this.team(team, kept.team);
        this.changed();
        return this.view(kept);
      }
      case 'workstreams.land': {
        const {id, action} = params as Methods['workstreams.land']['params'];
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
      case 'workstreams.setIsolation': {
        const {id, isolated} = params as Methods['workstreams.setIsolation']['params'];
        const kept = this.find(id);
        if (kept.working) throw new Error('Wait for the team to finish before changing workspace isolation.');
        kept.isolated = isolated;
        this.changed();
        return this.view(kept);
      }
      case 'workstreams.setDraft': {
        const {id, body} = params as Methods['workstreams.setDraft']['params'];
        if (body.trim()) this.drafts[id] = body;
        else delete this.drafts[id];
        return null;
      }
      case 'workstreams.compact': case 'workstreams.newSession':
        return {used: 0, window: 200_000, cached: 0, compacting: false, hasSession: false};
      case 'workstreams.open': {
        const {id, setCurrent} = params as Methods['workstreams.open']['params'];
        const kept = this.find(id);
        if (setCurrent !== false) this.current = id;
        kept.unread = 0;
        this.changed();
        const last = new Map<string, Step>();
        for (const step of kept.steps) if (step.kind === 'tool') last.set(step.handle, step);
        return {messages: [...kept.messages], activity: [...kept.activity.values()].filter(item => item.working), last: [...last.values()]};
      }
      case 'steps': {
        const {workstreamId, runId, handle, limit, beforeId} = params as Methods['steps']['params'];
        const matched = this.find(workstreamId).steps.filter(
          step => step.runId === runId && step.handle === handle && (beforeId == null || step.id < beforeId),
        );
        return limit != null && matched.length > limit ? matched.slice(matched.length - limit) : matched;
      }
      case 'steps.watch':
        return null;
      case 'workstreams.read': {
        const {id} = params as Methods['workstreams.read']['params'];
        const kept = this.find(id);
        if (kept.unread) { kept.unread = 0; this.changed(); }
        return null;
      }
      case 'send': {
        const {workstreamId, body, images} = params as Methods['send']['params'];
        const kept = this.find(workstreamId);
        delete this.drafts[workstreamId];
        const runId = this.id('run');
        if (kept.waiting) { kept.waiting = null; this.changed(); }
        // A pasted or chosen image stays in the page: its `data:` address is its path, and `images.read` gives it back.
        const pictures = images?.map(image => ({path: image.uri, mediaType: image.mediaType ?? 'image/png'}));
        const message = this.say(kept, runId, 'user', ['lead'], 'message', true, body, null, Date.now(), pictures);
        if (kept.working) kept.queue.push({body, runId});
        else this.start(kept, runId, body);
        return message;
      }
      case 'stop': {
        this.stop(this.find((params as Methods['stop']['params']).workstreamId));
        return null;
      }
    }
    throw new Error(`The demo does not do ${method}.`);
  }
}
