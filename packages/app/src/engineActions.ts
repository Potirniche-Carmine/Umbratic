import {keepDraft} from './drafts';
import {inSnapshot, withChannel, wordsOf, type EngineState, type Said} from './engineState';
import {requestMicrophone} from './host';
import {patch, put, reorderByIds} from './optimistic';
import type {Artifact, Automation, Channel, Dictated, Events, Extend, Extensions, FeedbackKind, FileView, LandingAction, LocalModels, Methods, Project, ProviderId, Remote, Schedule, Seat, Settings, Step, TeamSetup, UpdateStep} from './protocol';
import type {LogTarget} from './stepLogs';
import {teamPreview} from './team';
import type {UpdateSnapshot} from './updateFlow';

type RemoteMethod = Extract<keyof Methods, `remote.${string}`>;
type ProjectChange = Omit<Methods['projects.update']['params'], 'id' | 'notes'>;
type AutomationChange = {paused?: boolean; schedule?: Schedule; prompt?: string; title?: string; model?: Seat | null};
type AgentLog = Omit<LogTarget, 'channelId'>;

const withProject = (project: Project) => inSnapshot(last => ({...last, projects: put(last.projects, project)}));
const changing = (ids: string[], change: Partial<Channel>) => inSnapshot(last => ({...last, channels: patch(last.channels, ids, change)}));
const withSettings = (change: Partial<Settings>) => inSnapshot(last => ({
  ...last,
  settings: {...last.settings, ...change, browser: {...last.settings.browser, ...change.browser}, computer: {...last.settings.computer, ...change.computer}},
}));
const withoutChats = (gone: (channel: Channel) => boolean) => inSnapshot(last => ({...last, channels: last.channels.filter(channel => !gone(channel))}));

/** Shows a change to a chat at once; what the engine answers takes its place. */
function changeChat(state: EngineState, id: string, change: Partial<Channel>, asked: Promise<Channel | null>): Promise<boolean> {
  return state.said.atOnce(changing([id], change), asked, (last, answer) => (answer ? withChannel(answer)(last) : last))
    .then(() => true, cause => { state.fail(cause); return false; });
}

function opened(state: EngineState, asked: Promise<Channel>): Promise<string | null> {
  return asked.then(chat => {
    state.said.hear(withChannel(chat));
    state.open(chat.id);
    return chat.id;
  }, cause => { state.fail(cause); return null; });
}

function hearing(state: EngineState) {
  return <E extends keyof Events>(event: E) => (heard: (data: Events[E]) => void) => state.link.on(event, heard);
}

/** Hears the frames of one session until what it returns is called; `shown` asks for the next frame. */
function frames({call, watching}: EngineState, kind: 'browser' | 'computer') {
  const watch = (id: string | null) => { call(`${kind}.watch`, {id}).catch(() => undefined); };
  return {
    watch(id: string) {
      watching[kind] = id;
      watch(id);
      return () => {
        if (watching[kind] !== id) return;
        watching[kind] = null;
        watch(null);
      };
    },
    shown(id: string) { if (watching[kind] === id) watch(id); },
  };
}

function chatActions(state: EngineState) {
  const {call, ask, fail, said} = state;
  return {
    open: state.open,
    goHome: state.goHome,
    loadEarlierMessages: state.loadEarlier,
    /** Marks a chat's replies read without opening it. */
    markRead(id: string) { ask('channels.read', {id}); },
    /** Writes to the lead, or with `threadId` in a task's thread, to its worker. Says whether the engine took it. */
    send(message: Methods['send']['params']): Promise<boolean> {
      return call('send', message).then(kept => { state.addMessage(kept); return true; }, cause => { fail(cause); return false; });
    },
    /** Answers what an agent's CLI asks before it uses a tool. */
    allow(answer: Methods['channels.allow']['params']) { ask('channels.allow', answer); },
    /** Hands the messages that wait for the lead's next turn to it now. */
    sendNow(channelId = state.view.openId) { if (channelId) ask('send.now', {channelId}); },
    /** Takes back a message the lead has not read, and gives its words. */
    cancelQueued(channelId: string, messageId?: string): Promise<string | null> {
      return call('send.cancel', {channelId, messageId}).catch(cause => { fail(cause); return null; });
    },
    /** Stops a chat's lead and every task, or with `taskId` only that task. */
    stop(channelId = state.view.openId, taskId?: string) {
      if (channelId) call('stop', {channelId, taskId}).then(() => (taskId ? undefined : state.refresh()), fail);
    },
    /** A new team chat in a project, opened at once: its id, or null when there is none. A chat still empty is used again. */
    newChat(projectId: string, draft?: string) {
      return opened(state, call('channels.create', {projectId}).then(chat => { if (draft) keepDraft(chat.id, draft); return chat; }));
    },
    /** A new direct chat, on `seat` when one is given. */
    newDirectChat(projectId: string, seat?: Seat) { return opened(state, call('dms.create', {projectId, ...seat})); },
    setModel(id: string, seat: Seat) { void changeChat(state, id, {model: seat}, call('dms.setModel', {id, ...seat})); },
    setEffort(id: string, change: {effort?: string; fast?: boolean}) {
      const model = state.channel(id)?.model;
      void changeChat(state, id, model ? {model: {...model, ...change}} : {}, call('dms.setEffort', {id, ...change}));
    },
    setWorkspace(id: string, worktree: boolean) { void changeChat(state, id, {worktree}, call('dms.setWorkspace', {id, worktree})); },
    renameChannel(id: string, name: string) { void changeChat(state, id, {name}, call('channels.rename', {id, name})); },
    /** Moves a chat to a folder; `extraFolders`, when given, replace the ones it had. */
    setFolder(id: string, folder: string | null, extraFolders?: string[]) {
      void changeChat(state, id, extraFolders ? {folder, extraFolders} : {folder}, call('channels.setFolder', {id, folder, extraFolders}));
    },
    /** Whether what a usage limit pauses in a chat goes on by itself. */
    setAutoContinue(id: string, on: boolean) { void changeChat(state, id, {autoContinue: on}, call('channels.autoContinue', {id, on})); },
    /** Has what a usage limit paused in a chat go on now. */
    continueChat(id: string) { ask('channels.continue', {id}); },
    compact(id: string) { ask('channels.compact', {id}); },
    land(id: string, action: LandingAction) {
      return call('channels.land', {id, action}).then(chat => { said.hear(withChannel(chat)); return chat; }, cause => { fail(cause); throw cause; });
    },
    /** Removes chats one after another. Says whether every removal went through. */
    removeChats(ids: string[]): Promise<boolean> {
      const removed = (async () => { for (const id of ids) await call('channels.remove', {id}); })();
      return said.atOnce(withoutChats(channel => ids.includes(channel.id)), removed).then(() => true, cause => { fail(cause); return false; })
        .finally(state.refresh);
    },
    /** Archives chats, or with `archived` false brings them back. Says whether it went through. */
    archiveChats(ids: string[], archived: boolean): Promise<boolean> {
      return said.atOnce(changing(ids, {archived, archivedAt: archived ? Date.now() : null}), call(archived ? 'dms.archive' : 'dms.unarchive', {ids}))
        .then(() => true, cause => { fail(cause); return false; });
    },
    /** The git branch a chat's model works on; null where there is none. */
    gitState(channelId: string) { return call('channels.git', {id: channelId}); },
    /** Lands a held-up task's changes again, takes them off, pushes them or opens a pull request for them. */
    changeTask(channelId: string, taskId: string, action: 'apply' | 'undo' | 'push' | 'openPr') { return call(`tasks.${action}`, {channelId, taskId}); },
    /** What a finished task changed, as a unified diff. */
    taskDiff(channelId: string, taskId: string) { return call('tasks.diff', {channelId, taskId}); },
  };
}

function stepActions(state: EngineState) {
  const {logs} = state;
  const on = hearing(state);
  return {
    onStep: on('step'),
    loadSteps(runId: string, handle: string, options: {limit?: number; beforeId?: number} = {}, channelId = state.view.openId): Promise<Step[]> {
      return channelId ? logs.load({channelId, runId, handle}, options) : Promise.resolve([]);
    },
    cachedSteps(runId: string, handle: string, channelId = state.view.openId) { return channelId ? logs.kept({channelId, runId, handle}) : null; },
    cacheSteps(log: AgentLog, page: {steps: Step[]; hasMore: boolean}, channelId = state.view.openId) {
      if (channelId) logs.keep({channelId, ...log}, page);
    },
    watchSteps(log: AgentLog, channelId = state.view.openId): () => void { return channelId ? logs.watch({channelId, ...log}) : () => undefined; },
  };
}

function projectActions(state: EngineState) {
  const {call, fail, said} = state;
  return {
    async createProject(params: Methods['projects.create']['params'], open = true): Promise<Project | null> {
      try {
        const project = await call('projects.create', params);
        said.hear(withProject(project));
        const chat = await call('channels.create', {projectId: project.id});
        said.hear(withChannel(chat));
        if (open) state.open(chat.id);
        return project;
      } catch (cause) { fail(cause); return null; }
    },
    updateProject(id: string, change: ProjectChange) {
      const shown = Object.fromEntries(Object.entries<unknown>(change).filter(([, value]) => value !== undefined));
      said.atOnce(inSnapshot(last => ({...last, projects: patch(last.projects, [id], shown)})), call('projects.update', {id, ...change}),
        (last, project) => withProject(project)(last)).catch(fail);
    },
    /** Keeps a project's notes; fails when the engine would not take them. */
    saveNotes(id: string, notes: string): Promise<void> {
      return call('projects.update', {id, notes}).then(project => said.hear(withProject(project)), cause => { fail(cause); throw cause; });
    },
    removeProject(id: string) {
      const gone = (last: Said) => withoutChats(channel => channel.projectId === id)(
        inSnapshot(snapshot => ({...snapshot, projects: snapshot.projects.filter(project => project.id !== id)}))(last));
      said.atOnce(gone, call('projects.remove', {id})).then(state.refresh, fail);
    },
    reorderProjects(ids: string[]) {
      said.atOnce(inSnapshot(last => ({...last, projects: reorderByIds(last.projects, ids)})), call('projects.reorder', {ids})).catch(fail);
    },
    /** A picture file as something to draw, before a project keeps it; null (with the reason shown) if it can't be one. */
    readProjectPicture(path: string): Promise<string | null> { return call('projects.readPicture', {path}).catch(cause => { fail(cause); return null; }); },
    async resetApp(): Promise<Project> {
      const project = await call('app.reset', {});
      await state.refresh();
      return project;
    },
  };
}

function settingsActions(state: EngineState) {
  const {call, said} = state;
  const on = hearing(state);
  return {
    setSettings(change: Partial<Settings>) {
      state.update({settingsError: null});
      said.atOnce(withSettings(change), call('settings.set', change), (last, answer) => withSettings(answer)(last))
        .catch(cause => state.problem('settingsError', wordsOf(cause)));
    },
    /** Keeps the team of one chat, or the default one. */
    setTeam(setup: TeamSetup, channelId?: string) {
      state.update({teamError: null});
      const preview = inSnapshot(last => (channelId
        ? {...last, channels: last.channels.map(channel => (channel.id === channelId ? {...channel, team: teamPreview(setup, channel.team ?? last.team, last.providers)} : channel))}
        : {...last, team: teamPreview(setup, last.team, last.providers)}));
      said.atOnce(preview, call('team.set', {...setup, channelId}),
        (last, team) => (channelId ? changing([channelId], {team}) : inSnapshot(snapshot => ({...snapshot, team})))(last))
        .catch(cause => state.problem('teamError', wordsOf(cause)));
    },
    dismissError() { state.update({error: null}); },
    dismissTeamError() { state.update({teamError: null}); },
    approvals() { return call('approvals.list', {}); },
    removeApproval(id: string) { return call('approvals.remove', {id}); },
    onApprovals: on('approvals'),
    onRemote: on('remote'),
    /** Asks remote control something: every answer is its whole state. */
    remote<M extends RemoteMethod>(method: M, params: Methods[M]['params']): Promise<Remote> { return call(method, params); },
    /** Where this computer's updater stands, and each change. */
    onUpdate(heard: (update: UpdateSnapshot | null) => void): () => void {
      call('updates.get', {}).then(heard, () => heard(null));
      return on('updatestate')(heard);
    },
    askUpdate(step: UpdateStep) { return call('updates.ask', {do: step}); },
    /** Tells the engine where this window's updater stands, for a paired computer. */
    reportUpdate(update: UpdateSnapshot | null) { call('updates.report', {state: update}).catch(() => undefined); },
    onUpdateAsked(heard: (step: UpdateStep) => void) { return on('updateasked')(asked => heard(asked.do)); },
    readLogs() { return call('logs.read', {}); },
    /** Sends a report from Send feedback, sealed on this computer. */
    sendFeedback(kind: FeedbackKind, message: string, withLogs: boolean) { return call('feedback.send', {kind, message, logs: withLogs}); },
  };
}

function cliActions(state: EngineState) {
  const {call, ask, fail} = state;
  const on = hearing(state);
  return {
    /** Looks for the CLIs again; with `updates`, for their newest versions too. */
    refreshProviders(updates?: boolean) { return call('providers.refresh', {updates}).then(state.accept, fail); },
    install(provider: ProviderId) { ask('providers.install', {provider}); },
    update(provider: ProviderId) { ask('providers.update', {provider}); },
    signIn(provider: ProviderId) { ask('providers.signIn', {provider}); },
    signOut(provider: ProviderId) { ask('providers.signOut', {provider}); },
    submitCode(provider: ProviderId, code: string): Promise<void> {
      return call('providers.submitCode', {provider, code}).then(() => undefined, cause => { fail(cause); throw cause; });
    },
    askLimits(provider: ProviderId) { ask('providers.limits', {provider}); },
    /** Stops an install, an update or a sign-in. */
    cancel(provider: ProviderId) { ask('providers.cancel', {provider}); },
    downloadBrowser() { ask('browser.download', {}); },
    onExtensions: on('extensions'),
    /** A CLI's plugins, connectors and skills. */
    extensions(provider: ProviderId, refresh?: boolean): Promise<Extensions> { return call('providers.extensions', {provider, refresh}).then(state.keepExtensions); },
    extend(change: Extend): Promise<Extensions> { return call('providers.extend', change).then(state.keepExtensions); },
    plugins(provider: ProviderId, query: string, most: number) { return call('providers.plugins', {provider, query, most}); },
  };
}

function computerActions(state: EngineState) {
  const {call, ask, fail} = state;
  const on = hearing(state), browser = frames(state, 'browser'), computer = frames(state, 'computer');
  return {
    onLocal: on('local'),
    localModels() { return call('local.list', {}); },
    downloadLocal(id: string) { return call('local.download', {id}); },
    cancelLocal(id: string) { return call('local.cancel', {id}); },
    removeLocal(id: string) { return call('local.remove', {id}); },
    /** Unloads a local model from memory, or without `id` the engine that runs them. */
    unloadLocal(id?: string) { return call('local.unload', {id}); },
    /** The same from a chat's header, which says in the window when it could not. */
    unloadLocalNow(id?: string) { ask('local.unload', {id}); },
    importLocal(path: string) { return call('local.import', {path}); },
    checkLocalEngine() { return call('local.checkEngine', {}); },
    updateLocalEngine() { return call('local.updateEngine', {}); },
    resetLocalEngine() { return call('local.resetEngine', {}); },
    /** Turns dictation with a model on this computer on, which downloads it, or off, which removes it. */
    setDictationModel(turnedOn: boolean): Promise<LocalModels> { return call(turnedOn ? 'dictation.download' : 'dictation.remove', {}); },
    /** Opens the microphone, once the person lets Umbratic hear it, and gives the dictation's number. */
    async startDictation(): Promise<number> {
      try {
        if (!await requestMicrophone()) throw new Error('Umbratic may not use the microphone. Allow it in System Settings \u203a Privacy & Security \u203a Microphone.');
        return (await call('dictation.start', {})).id;
      } catch (cause) { fail(cause); throw cause; }
    },
    stopDictation(id: number): Promise<string> { return call('dictation.stop', {id}).then(heard => heard.text); },
    dictationDevices() { return call('dictation.devices', {}); },
    feedDictation(id: number | null, audio: string, end: boolean) { return call('dictation.feed', {id, audio, end}); },
    onDictation(heard: (dictated: Dictated) => void) { return on('dictation')(dictated => { if (dictated.error) fail(dictated.error); heard(dictated); }); },
    shellRun(channelId: string, command: string, lang?: string) { return call('shell.run', {channelId, command, lang}); },
    shellWrite(id: string, text: string) { return call('shell.write', {id, text}); },
    shellStop(id: string) { return call('shell.stop', {id}); },
    onShell: on('shell'),
    watchBrowser: browser.watch,
    shownBrowserFrame: browser.shown,
    onBrowserFrame: on('browserframe'),
    watchComputer: computer.watch,
    shownComputerFrame: computer.shown,
    onComputerFrame: on('computerframe'),
  };
}

function fileActions(state: EngineState) {
  const {call, link} = state;
  const on = hearing(state);
  return {
    browse(path?: string, withFiles?: boolean) { return call('browse', {path, files: withFiles}); },
    readFile(channelId: string, path: string) { return call('files.read', {channelId, path}); },
    /** One page of a PDF or a document, drawn for the file viewer. */
    readPage(channelId: string, path: string, page: number, width: number) { return call('files.page', {channelId, path, page, width: Math.round(width)}); },
    /** The piece of a video that starts at `offset`, in base64. */
    readPart(channelId: string, path: string, offset: number) { return call('files.part', {channelId, path, offset}).then(part => part.data); },
    findFiles(channelId: string, query: string, most: number, kind?: 'file' | 'folder') { return call('files.find', {channelId, query, most, kind}); },
    artifacts(projectId: string): Promise<Artifact[]> { return call('artifacts.list', {projectId}); },
    readArtifact(path: string): Promise<FileView> { return call('artifacts.read', {path}); },
    removeArtifact(projectId: string, id: string) { return call('artifacts.remove', {projectId, id}); },
    /** Those of the Claude account: `refresh` asks claude.ai anew. */
    claudeArtifacts(refresh: boolean) { return call('artifacts.claude', {refresh}); },
    readClaudeArtifact(url: string, version: string) { return call('artifacts.claudeRead', {url, version}); },
    artifactPreview(path: string, dark: boolean) { return call('artifacts.preview', {path, dark}); },
    claudeArtifactPreview(url: string, version: string, dark: boolean) { return call('artifacts.claudePreview', {url, version, dark}); },
    previewUrl(path: string, dark: boolean, version?: number | string) { return link.previewUrl?.(path, dark, version) ?? null; },
    onArtifacts(heard: (projectId: string) => void) { return on('artifacts')(changed => heard(changed.projectId)); },
    readSkill(path: string) { return call('skills.read', {path}); },
    getSkill(name: string) { return call('skills.get', {name}); },
    saveSkill(name: string, description: string, body: string) { return call('skills.save', {name, description, body}); },
    removeSkill(name: string) { return call('skills.remove', {name}); },
  };
}

function automationActions(state: EngineState) {
  const {call, ask, fail, said} = state;
  return {
    runAutomation(id: string) { ask('automations.run', {id}); },
    /** Pauses, resumes or edits an automation. */
    setAutomation(id: string, change: AutomationChange): Promise<Automation> {
      return said.atOnce(last => ({...last, automations: patch(last.automations, [id], change)}), call('automations.set', {id, ...change}),
        (last, automation) => ({...last, automations: put(last.automations, automation)})).catch(cause => { fail(cause); throw cause; });
    },
    removeAutomation(id: string) {
      said.atOnce(last => ({...last, automations: last.automations.filter(item => item.id !== id)}), call('automations.remove', {id})).catch(fail);
    },
  };
}

/** What the person can do with an engine. What fails is shown in the window, unless the one who asks is given the promise. */
export function engineActions(state: EngineState) {
  return {
    ...chatActions(state), ...stepActions(state), ...projectActions(state), ...settingsActions(state), ...cliActions(state),
    ...computerActions(state), ...fileActions(state), ...automationActions(state),
  };
}
