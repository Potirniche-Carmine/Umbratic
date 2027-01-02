import {readable} from './attention';
import {dmLastChatKey, modelChat, nextModelChat} from './dms';
import {relativePath, withFolder} from './folders';
import {BOARD, step, type Page} from './place';
import {chatAfter, projectChat} from './projects';
import type {Access, Artifact, Automation, Channel, FileView, ImageAttachment, LandingAction, Message, Methods, Project, ProviderId, Seat, Settings, Snapshot, Task, TeamSetup} from './protocol';
import type {Rect} from './Portal';
import type {SettingsSection} from './SettingsPage';
import {openTaskOf} from './tasks';
import {DEFAULT, effortKey, teamSetup} from './team';
import type {PanelView} from './ThreadsPanel';
import type {Actions} from './useEngine';
import type {ChangeUi, MenuOwner, Ui} from './windowUi';

export type DirectChat = Channel & {model: Seat};
export function directChat(channel: Channel | null): DirectChat | null {
  const direct = (chat: Channel): chat is DirectChat => chat.kind === 'dm' && !!chat.model;
  return channel && direct(channel) ? channel : null;
}

/** What the person's moves read, as it is when they make one. */
export type Now = {
  ui: Ui;
  snapshot: Snapshot | null;
  channels: Channel[];
  /** The chat on screen. */
  channel: Channel | null;
  /** Nothing is written in it yet. */
  fresh: boolean;
  messages: Message[];
  tasks: Task[];
  openProject: Project | null;
  settings: Settings;
  lastChats: Record<string, string>;
  /** Whether the computer on screen lets this window call a method. */
  can: (method: keyof Methods) => boolean;
  /** What to do with a method the window may call; nothing for one it may not. */
  may: <T>(method: keyof Methods, act: T) => T | undefined;
  away: boolean;
};

/** Where to go when the chat on screen goes: another one, or a new one made with `create`, or else the Board. */
type Next = {chat: Channel | null; may: boolean; create: () => Promise<string | null>};

/** What several of the moves are made of. */
function steps(now: () => Now, actions: Actions, change: ChangeUi) {
  const closeSettings = () => change({settings: null, recording: null});
  const openChat = (id: string, view?: PanelView) => {
    change(ui => ({settings: null, recording: null, panel: view ? {chatId: id, view} : null, panelOpen: view ? true : ui.panelOpen}));
    actions.open(id);
  };
  /** Follows whether a part of the window has a menu open, or the composer something over it. */
  const menuOf = (owner: MenuOwner) => (open: boolean) => change(ui => {
    if (open) return {menu: owner};
    return ui.menu === owner ? {menu: null} : {};
  });
  const goTo = (page: Page) => {
    change({settings: null, recording: null, page});
    actions.goHome();
  };
  const newChat = (projectId: string, draft?: string) => (now().can('channels.create') ? actions.newChat(projectId, draft) : Promise.resolve(null));
  /** Does something with the open chat, if one is. */
  const inChat = <A extends unknown[]>(act: (channel: Channel, ...rest: A) => void) => (...rest: A) => {
    const {channel} = now();
    if (channel) act(channel, ...rest);
  };
  const show = (view: PanelView) => inChat(channel => change({panel: {chatId: channel.id, view}, panelOpen: true}))();

  const setView = (view: Partial<Settings>) => {
    if (now().away) change(ui => ({viewed: {...ui.viewed, ...view}}));
    else actions.setSettings(view);
  };
  const browse = (files: boolean, start: string | undefined, choose: (path: string) => void) =>
    change({dialog: {kind: 'browse', files, start: start ?? now().snapshot?.home, choose}});
  return {closeSettings, openChat, menuOf, goTo, newChat, inChat, show, setView, browse};
}
type Steps = ReturnType<typeof steps>;

/** Around the window: its pages, its panes and what lies over it. */
function placeMoves(now: () => Now, change: ChangeUi, {closeSettings, openChat, menuOf, goTo, inChat, show}: Steps) {
  const travel = (by: -1 | 1) => {
    const went = step(now().ui.history, by);
    if (!went) return;
    change({history: went.history});
    if (went.place.kind === 'chat') openChat(went.place.chatId); else goTo(went.place);
  };

  return {
    home: () => goTo(BOARD),
    back: () => travel(-1),
    forward: () => travel(1),
    openNotes: (project: Project) => goTo({kind: 'notes', projectId: project.id}),
    openArtifacts: (project: Project) => goTo({kind: 'artifacts', projectId: project.id}),
    openArchived: () => goTo({kind: 'archived'}),
    openSettings(section: SettingsSection, provider: ProviderId | null = null) { change({dialog: null, viewer: null, settings: {section, provider}}); },
    toggleSettings() {
      if (now().ui.settings) closeSettings(); else change({dialog: null, viewer: null, settings: {section: 'general', provider: null}});
    },
    search() { change({settings: null, recording: null, dialog: {kind: 'jump'}}); },
    toggleSidebar() { change(ui => ({sidebarOpen: !ui.sidebarOpen})); },
    togglePanel() { change(ui => ({panelOpen: !ui.panelOpen})); },
    closePanel() { change({panelOpen: false}); },
    composerHeld: menuOf('composer'),


    openThreads: (runId: string) => show({kind: 'threads', runId}),
    openTask: (taskId: string) => show({kind: 'task', taskId}),
    openDiff: (taskId: string) => show({kind: 'diff', taskId}),
    /** A worker on a task opens that task's thread; anyone else what they did; a sub-agent of a CLI's own, started by
     * the `call` in that agent's log of `runId`, what it did. */
    openAgent(handle: string, runId?: string, call?: string) {
      const task = call ? null : openTaskOf(now().tasks, handle);
      show(task ? {kind: 'task', taskId: task.id} : {kind: 'agent', handle, runId, call});
    },
    openFile: inChat((channel, path: string) => change({viewer: {kind: 'file', chatId: channel.id, path}})),
    openGiven: (file: FileView) => change({viewer: {kind: 'given', file}}),
    openArtifact: (artifact: Artifact, from: Rect) => change({viewer: {kind: 'artifact', artifact, from}}),
    openBrowser: inChat((channel, id: string) => change({viewer: {kind: 'browser', chatId: channel.id, id}})),
    openComputer: inChat((channel, id: string) => change({viewer: {kind: 'computer', chatId: channel.id, id}})),
    openSkill: (skill: string) => change({skill}),
    openAutomation: (automation: Automation) => change({dialog: {kind: 'automation', automation}}),
  };
}

/** Into a project's chats and a model's, and the model and effort a DM works with. */
function modelMoves(now: () => Now, actions: Actions, change: ChangeUi, {closeSettings, openChat, newChat}: Steps) {
  const effortFor = (seat: Seat): Seat => ({...seat, effort: now().settings.efforts[effortKey(seat)] ?? seat.effort});
  /** The effort a model was last put on in a DM is where a new chat with it starts. */
  const keepEffort = (seat: Pick<Seat, 'provider' | 'model'>, effort: string) => {
    const {efforts} = now().settings;
    if (effort === DEFAULT || !now().can('settings.set') || efforts[effortKey(seat)] === effort) return;
    actions.setSettings({efforts: {...efforts, [effortKey(seat)]: effort}});
  };
  const sameModelChat = async () => {
    const dm = directChat(now().channel);
    return dm ? actions.newDirectChat(dm.projectId, effortFor(dm.model)) : null;
  };

  return {
    sameModelChat,
    openProject(project: Project) {
      closeSettings();
      change({lastProjectId: project.id});
      const target = projectChat(now().channels, project.id, now().lastChats);
      if (target) actions.open(target.id); else void newChat(project.id);
    },
    newProjectChat() { const project = now().openProject; if (project) void newChat(project.id); },
    newArtifact(draft: string) { const project = now().openProject; if (project) void newChat(project.id, draft); },
    markProjectRead(project: Project) {
      for (const chat of now().channels) if (chat.projectId === project.id && !chat.archived && readable(chat)) actions.markRead(chat.id);
    },
    openBoardTask: (id: string, taskId: string) => openChat(id, {kind: 'task', taskId}),
    openDm(seat: Seat) {
      const {openProject, channels, lastChats, can} = now();
      if (!openProject) return;
      closeSettings();
      const existing = modelChat(channels, seat, openProject.id, lastChats);
      if (existing) actions.open(existing.id);
      else if (can('dms.create')) void actions.newDirectChat(openProject.id, effortFor(seat));
    },
    pickModel(seat: Seat) {
      const {channel, fresh, can} = now();
      const dm = directChat(channel);
      if (!dm) return;
      if (seat.provider === dm.model.provider && seat.model === dm.model.model) {
        if (!can('dms.setEffort')) return;
        actions.setEffort(dm.id, {effort: seat.effort, fast: seat.fast});
        keepEffort(seat, seat.effort);
      } else if (fresh) {
        if (can('dms.setModel')) actions.setModel(dm.id, seat);
      } else if (can('dms.create')) void actions.newDirectChat(dm.projectId, seat);
    },
    setEffort(effort: {effort?: string; fast?: boolean}) {
      const dm = directChat(now().channel);
      if (!dm) return;
      actions.setEffort(dm.id, effort);
      if (effort.effort) keepEffort(dm.model, effort.effort);
    },
  };
}

/** Chats archived and deleted, and where that leaves the window. */
function leavingMoves(now: () => Now, actions: Actions, sameModelChat: () => Promise<string | null>) {
  /** Lets `take` have the chats `ids`; when the open one is among them, only once another place is on screen. */
  const leave = async (ids: string[], take: (ids: string[]) => Promise<unknown>, next: (open: Channel) => Next) => {
    const {channel} = now();
    if (!channel || !ids.includes(channel.id)) { await take(ids); return; }
    const {chat, may, create} = next(channel);
    if (!chat && may) {
      // The new one first, so that no other page shows between them. An empty chat is its own new one.
      const made = await create();
      const old = ids.filter(id => id !== made);
      if (made && old.length) await take(old);
      return;
    }
    if (chat) actions.open(chat.id); else actions.goHome();
    await take(ids);
  };
  const newInProject = (open: Channel) => ({may: now().can('channels.create'), create: () => actions.newChat(open.projectId)});
  const nextInProject = (gone: string[]) => (open: Channel): Next => ({chat: chatAfter(now().channels, open, new Set(gone)), ...newInProject(open)});
  const nextWithModel = (gone: string[]) => (open: Channel): Next =>
    ({chat: nextModelChat(now().channels, open, new Set(gone)), may: now().can('dms.create'), create: sameModelChat});
  const archive = (ids: string[]) => actions.archiveChats(ids, true);
  const unarchive = (ids: string[]) => { void actions.archiveChats(ids, false); };

  return {
    archiveChat(chat: Channel, archived: boolean) { if (archived) void leave([chat.id], archive, nextInProject([chat.id])); else unarchive([chat.id]); },
    archiveAll(ids: string[]) { void leave(ids, archive, open => ({chat: null, ...newInProject(open)})); },
    deleteChat(chat: Channel) { void leave([chat.id], actions.removeChats, nextInProject([chat.id])); },
    archiveDmChats(ids: string[], archived: boolean) { if (archived) void leave(ids, archive, nextWithModel(ids)); else unarchive(ids); },
    deleteDmChats(ids: string[]) { void leave(ids, actions.removeChats, nextWithModel(ids)); },
  };
}

/** In the chat on screen. */
function chatMoves(now: () => Now, actions: Actions, {inChat, browse}: Steps) {
  return {
    async send(body: string, images?: ImageAttachment[], options?: {queue?: boolean}) {
      const {channel} = now();
      return channel ? actions.send({channelId: channel.id, body, images, queue: options?.queue}) : false;
    },
    async reply(body: string, taskId: string) {
      const {channel} = now();
      return channel ? actions.send({channelId: channel.id, body, threadId: taskId}) : false;
    },
    stop: inChat(channel => actions.stop(channel.id)),
    stopTask: inChat((channel, taskId: string) => actions.stop(channel.id, taskId)),
    sendNow: inChat(channel => actions.sendNow(channel.id)),
    cancelQueued: inChat((channel, id: string) => { void actions.cancelQueued(channel.id, id); }),
    /** Takes back a message that waits, to go on writing it. */
    async takeQueued(id: string): Promise<string | null> {
      const {channel, messages} = now();
      if (!channel || messages.find(message => message.id === id)?.kind === 'automation') return null;
      return actions.cancelQueued(channel.id, id);
    },
    async land(action: LandingAction) { const {channel} = now(); if (channel) await actions.land(channel.id, action); },
    loadEarlier: inChat(channel => actions.loadEarlierMessages(channel.id)),
    setWorkspace: inChat((channel, worktree: boolean) => actions.setWorkspace(channel.id, worktree)),
    compact: inChat(channel => actions.compact(channel.id)),
    setChatTeam: inChat((channel, setup: TeamSetup) => actions.setTeam(setup, channel.id)),
    /** Access is the one the whole team and every DM work with. */
    setAccess(access: Access) { const team = now().snapshot?.team; if (team) actions.setTeam({...teamSetup(team), access}); },
    pickFile: (insert: (relative: string) => void) => {
      const folder = now().channel?.folder;
      browse(true, folder ?? undefined, path => insert(folder ? relativePath(folder, path) : path));
    },
    addFolder: inChat(channel => browse(false, channel.folder ?? undefined, path => {
      if (path !== channel.folder) actions.setFolder(channel.id, channel.folder, withFolder(channel.extraFolders, path));
    })),
    removeFolder: inChat((channel, path: string) => actions.setFolder(channel.id, channel.folder, channel.extraFolders.filter(item => item !== path))),
  };
}

/** Everything the person does in the window that is more than one call to the engine. One set for as long as the
 * window shows an engine, so what draws it is not drawn again for it. */
export function windowMoves(now: () => Now, actions: Actions, change: ChangeUi) {
  const shared = steps(now, actions, change);
  const models = modelMoves(now, actions, change, shared);
  const {closeSettings, openChat, goTo, setView, browse, menuOf} = shared;
  return {
    closeSettings, openChat, goTo, setView, browse, menuOf, ...models,
    ...placeMoves(now, change, shared), ...leavingMoves(now, actions, models.sameModelChat), ...chatMoves(now, actions, shared),
  };
}

export type Moves = ReturnType<typeof windowMoves>;

/** `lastChats` with the open chat as the one its project opens next, and for a DM its model's row; the same when it
 * says so already. */
export function withLastChat(last: Record<string, string>, channel: Channel): Record<string, string> {
  const dm = directChat(channel);
  const keys = dm ? [channel.projectId, dmLastChatKey(channel.projectId, dm.model)] : [channel.projectId];
  return keys.every(key => last[key] === channel.id) ? last : {...last, ...Object.fromEntries(keys.map(key => [key, channel.id]))};
}
