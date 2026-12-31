// Typed RPC method handler table for the demo engine, grouped by domain.
import type {Automation, Channel, Extensions, LocalModels, Methods, Project, ProviderId, Schedule, Seat, Settings, Step, Team, TeamSetup} from '../../../../packages/app/src/protocol';
import {DISK, findSampleFiles, HOME, readSampleFile} from './files';
import {anything, DICTATED, PROVIDERS, weeklyUpdate} from './world';
import type {DemoCore, Kept} from './engine';

export type Handlers = {[M in keyof Methods]?: (params: Methods[M]['params']) => Methods[M]['result']};

const WEEK = ['sun', 'mon', 'tue', 'wed', 'thu', 'fri', 'sat'];
const distinctExtra = (folder: string | null, extra: string[]) => [...new Set(extra)].filter(path => path !== folder);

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

const extensionsFor = (provider: ProviderId): Extensions => ({
  provider, plugins: [], offered: 0, pluginsError: null, connectors: [], connectorsError: null,
  skills: provider === 'claude' ? [
    {name: 'review', description: 'Review the changes on this branch', kind: 'command'},
    {name: 'release-notes', description: 'Write release notes from the commits since the last tag', kind: 'skill'},
  ] : [],
  switchesPlugins: false, switchesConnectors: false,
});

function defaultSeat(): Seat {
  const first = PROVIDERS.find(item => item.signedIn && item.models.length) ?? PROVIDERS[0];
  const model = first.models.find(item => item.default) ?? first.models[0];
  return {provider: first.id, model: model.id, effort: 'default', fast: false};
}

export function teamOf(setup: TeamSetup): Team {
  const lead = setup.lead ?? defaultSeat();
  const nameOf = (id: ProviderId) => (PROVIDERS.find(p => p.id === id) ?? PROVIDERS[0]).agent;
  return {
    access: setup.access,
    agents: [
      {...lead, handle: 'lead', role: 'lead', name: nameOf(lead.provider)},
      ...setup.workers.slice(0, 8).map((c, i) => ({
        ...(c ?? lead),
        handle: `worker-${i + 1}`,
        role: 'worker' as const,
        name: nameOf((c ?? lead).provider),
      })),
      ...(setup.review ? [{...(setup.reviewer ?? lead), handle: 'reviewer', role: 'reviewer' as const, name: nameOf((setup.reviewer ?? lead).provider)}] : []),
    ],
  };
}

function miscHandlers(core: DemoCore): Handlers {
  const noop = () => null;
  const localState = (): LocalModels => structuredClone(core.local);
  return {
    snapshot: () => core.snapshot(),
    'providers.refresh': () => core.snapshot(),
    'providers.extensions': ({provider}) => extensionsFor(provider),
    'providers.plugins': () => [],
    'providers.extend': () => { throw new Error('Plugins and connectors are in the app, not the demo.'); },
    'providers.install': noop,
    'providers.update': noop,
    'providers.signIn': noop,
    'providers.submitCode': noop,
    'providers.signOut': noop,
    'providers.limits': noop,
    'providers.cancel': noop,
    'local.list': localState,
    'local.download': localState,
    'local.import': localState,
    'local.cancel': localState,
    'local.unload': localState,
    'local.checkEngine': localState,
    'local.updateEngine': localState,
    'local.resetEngine': localState,
    'local.remove': localState,
    'dictation.download': localState,
    'dictation.remove': localState,
    'dictation.start': () => { throw new Error("Dictation's model is not on this computer. Turn it on in Settings."); },
    'dictation.stop': () => ({text: DICTATED}),
    'dictation.devices': () => [{id: 'Built-in Microphone', name: 'Built-in Microphone', default: true}],
    'dictation.transcribe': () => ({text: 'This is a demo transcription from Remote Control.'}),
    'dictation.feed': ({id, end}) => ({id: id ?? 1, text: 'This is a demo transcription from Remote Control.', loading: false, done: !!end, error: null}),
    'shell.run': ({command}) => {
      const id = `demo-sh-${Date.now()}`;
      setTimeout(() => {
        core.emit('shell', {id, output: `$ ${command}\n(demo preview)\n`});
        core.emit('shell', {id, exit: 0});
      }, 80);
      return {id};
    },
    'shell.write': noop,
    'shell.stop': noop,
    'browser.list': () => [],
    'browser.watch': noop,
    'browser.download': () => {
      core.chromiumDownloaded = true;
      core.changed();
      return null;
    },
    'artifacts.list': () => [],
    'artifacts.preview': noop,
    'artifacts.remove': noop,
    'artifacts.claude': () => ({at: null, items: []}),
    'artifacts.claudePreview': noop,
    'settings.set': (params: Partial<Settings>) => {
      const chosen = core.settings.browser.chosen;
      core.settings = {...core.settings, ...params};
      core.emit('settings', {...core.settings});
      if (core.settings.browser.chosen !== chosen) core.changed();
      return {...core.settings};
    },
    'app.reset': () => {
      const project: Project = {id: core.id('proj'), name: 'Default', folder: null, extraFolders: [], seed: 'default', picture: null, notes: '', createdAt: Date.now()};
      core.projects = [project];
      core.channels = [];
      core.current = core.add({id: core.id('chat'), projectId: project.id, kind: 'channel', name: 'New chat', folder: null, model: null, worktree: false}).id;
      core.automations = [];
      core.changed();
      return project;
    },
    'team.set': ({channelId, ...setup}) => {
      if (channelId) {
        const kept = core.find(channelId);
        kept.team = {...teamOf(setup), access: core.team.access};
        core.changed();
        return kept.team;
      }
      core.team = teamOf(setup);
      for (const channel of core.channels) {
        if (channel.team) channel.team = {...channel.team, access: core.team.access};
      }
      core.changed();
      return core.team;
    },
    browse: ({path, files}) => {
      const at = (path ?? HOME).replace(/\/+$/, '') || HOME;
      const entries = (DISK[at] ?? [])
        .map(name => ({name: name.replace(/\/$/, ''), path: `${at}/${name.replace(/\/$/, '')}`, folder: name.endsWith('/')}))
        .filter(entry => entry.folder || files);
      return {path: at, parent: at === HOME || !at.startsWith(HOME) ? null : at.slice(0, at.lastIndexOf('/')), entries};
    },
    'files.read': ({channelId, path}) => readSampleFile(core.find(channelId).folder, path),
    'files.find': ({channelId, query, most, kind}) => {
      const kept = core.find(channelId);
      return findSampleFiles(kept.folder, kept.extraFolders, {query, most, kind});
    },
    'skills.read': () => '',
    'skills.list': () => [],
    'skills.remove': () => false,
    'skills.get': ({name}) => { throw new Error(`There is no skill ${name}.`); },
    'skills.save': ({name, description, body}) => ({name, description, body}),
    'images.read': ({path}) => path,
  };
}

function projectAndTaskHandlers(core: DemoCore): Handlers {
  const auto = (id: string): Automation => {
    const found = core.automations.find(a => a.id === id);
    if (!found) throw new Error(`There is no automation ${id}.`);
    return found;
  };
  return {
    'automations.list': () => core.automationList(),
    'automations.set': ({id, ...change}) => {
      const a = auto(id);
      Object.assign(a, change);
      if (change.schedule || change.paused === false) a.nextRun = nextRun(a.schedule);
      core.emit('automations', core.automationList());
      return {...a};
    },
    'automations.remove': ({id}) => {
      core.automations = core.automations.filter(a => a.id !== id);
      core.emit('automations', core.automationList());
      return null;
    },
    'automations.run': ({id}) => {
      const a = auto(id);
      const kept = core.find(a.channelId);
      const runId = core.id('run');
      core.ask(kept, runId, a, Date.now());
      a.lastRun = Date.now();
      core.emit('automations', core.automationList());
      const script = a.id === 'weekly' ? weeklyUpdate : anything(a.prompt, {id: kept.folder?.split('/').pop() ?? kept.name, name: kept.name});
      if (kept.working) kept.queue.push({body: a.prompt, runId});
      else core.run(kept, runId, script);
      return null;
    },
    board: () => ({tasks: core.channels.filter(c => c.kind === 'channel').flatMap(c => c.tasks.map(t => ({...t})))}),
    'tasks.apply': ({channelId, taskId}) => core.changeTask(channelId, taskId, (l, t) => {
      l.status = 'applied';
      l.commit = core.commit();
      t.status = 'done';
    }),
    'tasks.undo': ({channelId, taskId}) => core.changeTask(channelId, taskId, l => { l.status = 'undone'; }),
    'tasks.push': ({channelId, taskId}) => core.changeTask(channelId, taskId, l => { l.status = 'pushed'; }),
    'tasks.openPr': ({channelId, taskId}) => core.changeTask(channelId, taskId, l => { l.prUrl = `https://${l.remoteLabel}/pull/${120 + Number(taskId)}`; }),
    'tasks.diff': ({channelId, taskId}) => core.diffs.get(`${channelId}/${taskId}`) ?? '',
    'projects.create': ({name, folder, extraFolders, seed, picture}) => {
      const root = folder ?? null;
      const created: Project = {
        id: core.id('project'),
        name: name.trim() || 'Project',
        folder: root,
        extraFolders: distinctExtra(root, extraFolders ?? []),
        seed: seed?.trim() ? seed.trim() : core.id('seed'),
        picture: picture ?? null,
        notes: '',
        createdAt: Date.now(),
      };
      core.projects.push(created);
      core.changed();
      return {...created, extraFolders: [...created.extraFolders]};
    },
    'projects.readPicture': () => { throw new Error('The demo has no files to read.'); },
    'projects.update': ({id, name, folder, extraFolders, seed, picture, notes}) => {
      const p = core.project(id);
      if (name?.trim()) p.name = name.trim();
      if (folder !== undefined) p.folder = folder;
      if (extraFolders !== undefined || folder !== undefined) p.extraFolders = distinctExtra(p.folder, extraFolders ?? p.extraFolders);
      if (seed?.trim()) p.seed = seed.trim();
      if (picture !== undefined) p.picture = picture;
      if (notes !== undefined) p.notes = notes;
      core.changed();
      return {...p, extraFolders: [...p.extraFolders]};
    },
    'projects.remove': ({id}) => {
      core.project(id);
      const removed = new Set(core.channels.filter(c => c.projectId === id).map(c => c.id));
      for (const c of core.channels) {
        if (c.projectId !== id) continue;
        c.timers.forEach(clearTimeout);
        delete core.drafts[c.id];
        delete core.draftImages[c.id];
      }
      core.channels = core.channels.filter(c => c.projectId !== id);
      core.projects = core.projects.filter(p => p.id !== id);
      core.automations = core.automations.filter(a => !removed.has(a.channelId));
      if (core.current && removed.has(core.current)) core.current = null;
      core.changed();
      core.emit('automations', core.automationList());
      return null;
    },
    'projects.reorder': ({ids}) => {
      const at = new Map(ids.map((id, i) => [id, i]));
      core.projects = [...core.projects].sort((a, b) => (at.get(a.id) ?? Infinity) - (at.get(b.id) ?? Infinity) || a.createdAt - b.createdAt);
      core.changed();
      return null;
    },
  };
}

function channelHandlers(core: DemoCore): Handlers {
  return {
    'channels.create': ({projectId}) => {
      const project = core.project(projectId);
      const empty = core.channels.find(c => c.projectId === projectId && c.kind === 'channel' && !c.archived && !c.messages.length);
      if (empty) return core.view(empty);
      const newest = core.channels
        .filter(c => c.projectId === projectId && c.kind === 'channel')
        .sort((a, b) => (b.repliedAt ?? b.createdAt) - (a.repliedAt ?? a.createdAt));
      const kept = core.add({id: core.id('channel'), projectId, kind: 'channel', name: 'New chat', folder: project.folder, model: null, worktree: true});
      kept.extraFolders = [...project.extraFolders];
      kept.team = newest[0]?.team ?? core.team;
      core.changed();
      return core.view(kept);
    },
    'channels.autoContinue': ({id, on}) => {
      core.find(id).autoContinue = on;
      core.changed();
      return null;
    },
    'channels.continue': ({id}) => {
      const kept = core.find(id);
      kept.waiting = null;
      core.unpause(kept, 'working');
      return null;
    },
    'channels.rename': ({id, name}) => {
      core.find(id).name = name;
      core.changed();
      return null;
    },
    'channels.remove': ({id}) => {
      core.find(id).timers.forEach(clearTimeout);
      delete core.drafts[id];
      delete core.draftImages[id];
      core.channels = core.channels.filter(c => c.id !== id);
      core.automations = core.automations.filter(a => a.channelId !== id);
      if (core.current === id) core.current = null;
      core.changed();
      core.emit('automations', core.automationList());
      return null;
    },
    'channels.setFolder': ({id, folder, extraFolders}) => {
      const kept = core.find(id);
      if (kept.kind === 'dm' && kept.messages.length && folder !== kept.folder) throw new Error('A chat keeps its folder once it has a message.');
      kept.folder = folder;
      kept.extraFolders = distinctExtra(folder, extraFolders ?? kept.extraFolders);
      core.emit('channel', core.view(kept));
      return core.view(kept);
    },
    'channels.git': ({id}) => {
      const kept = core.find(id);
      if (!kept.folder) return null;
      // A sample: a chat in a worktree of its own has work to land; one in the folder itself, changes to commit.
      if (kept.kind === 'channel' || kept.worktree) {
        const slug = kept.name.toLowerCase().replace(/[^a-z0-9]+/g, '-').replace(/^-|-$/g, '') || 'chat';
        return {branch: `umbratic/${slug}`, base: 'main', dirty: false, ahead: 2, unmerged: 2, remote: true};
      }
      return {branch: 'main', base: null, dirty: true, ahead: 0, unmerged: 0, remote: true};
    },
    'channels.land': ({id, action}) => {
      const kept = core.find(id);
      if (kept.landing) {
        const map = {
          apply: 'appliedLocal',
          applyAndPush: 'appliedPushed',
          push: 'appliedPushed',
          pushBranch: 'branchPushed',
          keep: kept.landing.status === 'pushBlocked' ? 'appliedLocal' : 'keptSeparate',
          resolveConflicts: kept.landing.status,
        } as const;
        kept.landing = {...kept.landing, status: map[action], error: null};
        core.changed();
      }
      return core.view(kept);
    },
    'channels.setDraft': ({id, body}) => {
      if (body.trim()) core.drafts[id] = body;
      else delete core.drafts[id];
      return null;
    },
    'channels.setDraftImages': ({id, images}) => {
      if (images.length) core.draftImages[id] = images;
      else delete core.draftImages[id];
      return null;
    },
    'channels.draftImages': ({id}) => core.draftImages[id] ?? [],
    'channels.compact': () => ({used: 9_200, window: 200_000, cached: 0, compacting: false, hasSession: true}),
    'channels.open': ({id, setCurrent}) => {
      const kept = core.find(id);
      if (setCurrent !== false) {
        core.current = id;
        core.settings.lastChats = {...core.settings.lastChats, [kept.projectId]: id};
      }
      if (kept.unread) {
        kept.unread = 0;
        core.emit('channel', core.view(kept));
      }
      const last = new Map<string, Step>();
      for (const step of kept.steps) if (step.kind === 'tool') last.set(step.handle, step);
      return {
        messages: [...kept.messages],
        hasMore: false,
        activity: [...kept.activity.values()].filter(a => a.working),
        last: [...last.values()],
        tasks: kept.tasks.map(t => ({...t})),
      };
    },
    'channels.read': ({id}) => {
      const kept = core.find(id);
      if (kept.unread) {
        kept.unread = 0;
        core.emit('channel', core.view(kept));
      }
      return null;
    },
    // No agent of the demo asks before it uses a tool.
    'channels.allow': () => null,
  };
}

function dmAndSendHandlers(core: DemoCore): Handlers {
  const newestDm = (list: Kept[]) => list
    .filter(c => c.kind === 'dm' && c.model)
    .sort((a, b) => (b.repliedAt ?? b.createdAt) - (a.repliedAt ?? a.createdAt))[0]?.model ?? null;
  return {
    'dms.create': ({projectId, provider, model, effort, fast}) => {
      const project = core.project(projectId);
      const base = provider && model
        ? {provider, model, effort: effort ?? (core.settings.efforts[`${provider}/${model}`] || 'default'), fast: !!fast}
        : (newestDm(core.channels.filter(c => c.projectId === projectId)) ?? newestDm(core.channels) ?? defaultSeat());
      const seat: Seat = {provider: base.provider, model: base.model, effort: effort ?? base.effort, fast: fast ?? base.fast};
      const empty = core.channels.find(c => c.projectId === projectId && c.kind === 'dm' && !c.archived && !c.messages.length);
      if (empty) {
        empty.model = seat;
        core.changed();
        return core.view(empty);
      }
      const kept = core.add({id: core.id('dm'), projectId, kind: 'dm', name: 'New chat', folder: project.folder, model: seat, worktree: false});
      kept.extraFolders = [...project.extraFolders];
      core.changed();
      return core.view(kept);
    },
    'dms.setModel': ({id, provider, model, effort, fast}): Channel => {
      const kept = core.find(id);
      if (kept.kind !== 'dm') throw new Error('Only a direct chat has one model.');
      if (kept.messages.length) throw new Error('A direct chat keeps its model once it has a message.');
      kept.model = {provider, model, effort: effort ?? (core.settings.efforts[`${provider}/${model}`] || 'default'), fast: !!fast};
      core.emit('channel', core.view(kept));
      return core.view(kept);
    },
    'dms.archive': ({ids}) => {
      core.setArchived(ids, true);
      return null;
    },
    'dms.unarchive': ({ids}) => {
      core.setArchived(ids, false);
      return null;
    },
    'dms.setWorkspace': ({id, worktree}) => {
      const kept = core.find(id);
      if (kept.messages.length) throw new Error('A chat keeps its workspace once it has a message.');
      kept.worktree = worktree;
      core.emit('channel', core.view(kept));
      return core.view(kept);
    },
    'dms.setEffort': ({id, effort, fast}) => {
      const kept = core.find(id);
      if (kept.model) {
        kept.model = {
          ...kept.model,
          ...(effort !== undefined ? {effort} : null),
          ...(fast !== undefined ? {fast} : null),
        };
      }
      core.emit('channel', core.view(kept));
      return core.view(kept);
    },
    steps: ({channelId, runId, handle, limit, beforeId}) => {
      const matched = core.find(channelId).steps.filter(
        s => s.runId === runId && s.handle === handle && (beforeId == null || s.id < beforeId),
      );
      return limit != null && matched.length > limit ? matched.slice(matched.length - limit) : matched;
    },
    'steps.watch': () => null,
    send: ({channelId, body, images, threadId}) => core.send(channelId, body, images, threadId),
    'send.now': ({channelId}) => {
      // The run under way ends where it is, and the next starts on what waits.
      const kept = core.find(channelId);
      if (!kept.working || !kept.queue.some(waiting => waiting.id)) return null;
      kept.timers.forEach(clearTimeout);
      for (const [handle, activity] of kept.activity) if (activity.working) core.doing(kept, handle, false, '');
      core.finish(kept);
      return null;
    },
    'send.cancel': ({channelId, messageId}) => {
      const kept = core.find(channelId);
      const index = messageId ? kept.queue.findIndex(item => item.id === messageId) : kept.queue.map(item => !!item.id).lastIndexOf(true);
      if (index < 0) return null;
      const [removed] = kept.queue.splice(index, 1);
      if (!removed.id) return null;
      kept.messages = kept.messages.filter(item => item.id !== removed.id);
      core.emit('messageremoved', {channelId, messageId: removed.id});
      core.changed();
      return removed.body;
    },
    stop: ({channelId, taskId}) => {
      core.stop(channelId, taskId);
      return null;
    },
  };
}

export function buildHandlers(core: DemoCore): Handlers {
  return {...miscHandlers(core), ...projectAndTaskHandlers(core), ...channelHandlers(core), ...dmAndSendHandlers(core)};
}
