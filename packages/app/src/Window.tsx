import React, {useCallback, useEffect, useMemo, useRef, useState} from 'react';
import {Animated, StyleSheet, View} from 'react-native';
import {ArchivedPage} from './ArchivedPage';
import {NEW_ARTIFACT} from './artifacts';
import {ArtifactsPage} from './ArtifactsPage';
import {Board} from './Board';
import {Centered, LoadingSpinner} from './Centered';
import {EMPTY_CHAT} from './chatLog';
import type {ComposerHandle} from './Composer';
import type {Elsewhere, Switcher} from './Computers';
import {Connect} from './Connect';
import {Button} from './controls';
import {homeDictation} from './dictating';
import {dmModels} from './dms';
import {canCall, desktopConnectionView, environmentLoadingLabel, isLinuxEngine, RECONNECT_RETRY_MS, thisComputer, viewSettings} from './environments';
import {FeedbackLink} from './FeedbackDialog';
import {FreshStart} from './FreshStart';
import {linux, macos, windows, type NotificationTarget} from './host';
import {appleKeys} from './keys';
import {loadedLocal, type LoadedLocal} from './localModels';
import {BOARD, placeKey, visit, withoutGone, type Page, type Place} from './place';
import {ProjectNotes} from './ProjectNotes';
import {ProjectRail} from './ProjectRail';
import {archivable} from './projects';
import type {Artifact, Channel, LocalModels, Methods, Project, Provider, Seat, Settings, Snapshot, Task} from './protocol';
import {useLasting} from './remote/useLinkState';
import {groupRuns} from './runs';
import {withShortcut} from './shortcuts';
import {Sidebar, SIDEBAR_WIDTH, type SidebarEnvironments} from './Sidebar';
import {withAsking} from './tasks';
import {themed} from './theme';
import {TitleBar} from './TitleBar';
import {updates, useUpdateNotice} from './updateHost';
import type {EngineApi} from './useEngine';
import {useWindowShortcuts} from './useWindowShortcuts';
import {WindowDialog, WindowSkill, WindowViewer} from './WindowDialogs';
import {useArriving} from './windowMotion';
import {windowMoves, withLastChat, type Moves, type Now} from './windowMoves';
import {useSharedUpdater, WindowSettings} from './WindowSettings';
import {NEW_UI, type ChangeUi, type Ui} from './windowUi';
import {Underneath, useKept, Workspace} from './Workspace';

const NOTHING_YET = {snapshot: null, channel: null};
const NO_PROJECTS: Project[] = [];
const NO_PROVIDERS: Provider[] = [];
const NO_CHANNELS: Channel[] = [];
const NO_TASKS: Task[] = [];
const LAST_CHATS_MS = 450;

type WindowProps = {
  /** The computer on screen. */
  envKey: string;
  api: EngineApi;
  /** This computer's engine, whichever is on screen. */
  homeApi: EngineApi;
  hasSettings: boolean;
  environments?: Switcher;
  /** Set while another computer is on screen. */
  elsewhere?: Elsewhere;
  /** The notification clicked, whose chat is to open. */
  clicked: NotificationTarget | null;
  onSeen: () => void;
};

/** What the window's middle shows: something to wait for or do first, or a place among the chats. */
type Stage =
  | {kind: 'waiting'; label: string; named: boolean}
  | {kind: 'unreachable'; message: string; retry: string | null; canRemove: boolean}
  | {kind: 'fresh'; step: 'disclaimer' | 'projects'}
  | {kind: 'connect' | 'empty'}
  | {kind: 'place'; place: Place};

/** The state of one computer's screens, new for each computer switched to but for the panes open. */
function useUi(envKey: string): [Ui, ChangeUi] {
  const [at, setAt] = useState({envKey, ui: NEW_UI});
  const fresh = at.envKey === envKey ? at : {envKey, ui: {...NEW_UI, sidebarOpen: at.ui.sidebarOpen, panelOpen: at.ui.panelOpen}};
  if (fresh !== at) setAt(fresh);
  const change = useCallback<ChangeUi>(what => setAt(({envKey: key, ui}) => ({envKey: key, ui: {...ui, ...(typeof what === 'function' ? what(ui) : what)}})), []);
  return [fresh.ui, change];
}

/** How the link to the computer on screen stands: once down for a while it can be tried again by hand. */
function useConnection({envKey, api, elsewhere}: WindowProps, snapshot: Snapshot | null) {
  const lagging = useLasting(!elsewhere && api.status === 'reconnecting');
  const down = elsewhere ? elsewhere.state.kind !== 'ready' : api.status === 'reconnecting';
  const [retryElapsed, setRetryElapsed] = useState(false);
  useEffect(() => {
    setRetryElapsed(false);
    if (!down) return;
    const timer = setTimeout(() => setRetryElapsed(true), RECONNECT_RETRY_MS);
    return () => clearTimeout(timer);
  }, [down, envKey]);
  if (!elsewhere) {
    const disconnected = lagging ? 'Reconnecting…' : null;
    const recovered = snapshot?.recovered ? 'Your old data could not be read and is kept in backups.' : null;
    return {view: null, notice: disconnected ?? recovered, retry: undefined, dimmed: lagging && !!snapshot, disconnected};
  }
  const view = desktopConnectionView(elsewhere.state, elsewhere.name, !!snapshot, {server: elsewhere.ssh, retryElapsed});
  if (view.kind !== 'ready') return {view, notice: null, retry: undefined, dimmed: false, disconnected: null};
  // A paused link's own words say that a click goes on.
  const says = elsewhere.state.kind === 'paused' || elsewhere.state.kind === 'replaced';
  const notice = view.notice && view.retryLabel && !says ? `${view.notice} · ${view.retryLabel}` : view.notice;
  return {view, notice, retry: view.retry ? elsewhere.resume : undefined, dimmed: view.dimmed, disconnected: view.composerReason};
}

/** The model of this computer in memory, and dictation, which is this computer's whichever is on screen. */
function useLocalModel({actions, settings, snapshot}: EngineApi) {
  const [loaded, setLoaded] = useState<LoadedLocal | null>(null);
  const [dictates, setDictates] = useState(false);
  const connected = !!snapshot;
  useEffect(() => {
    if (!connected) return;
    let heard = false;
    const stands = (local: LocalModels) => { setLoaded(before => loadedLocal(local, before)); setDictates(local.dictation.state === 'ready'); };
    const off = actions.onLocal(local => { heard = true; stands(local); });
    actions.localModels().then(local => { if (!heard) stands(local); }, () => undefined);
    return off;
  }, [actions, connected]);
  const {dictationEngine, dictationDevice} = settings;
  const dictation = useMemo(() => homeDictation({actions, settings: {dictationEngine, dictationDevice}}, dictates), [actions, dictationEngine, dictationDevice, dictates]);
  return {loaded, dictation};
}

/** The chat last open in each project and with each model, kept in the settings a moment after it is opened. */
function useLastChats(kept: Record<string, string>, channel: Channel | null, save: ((lastChats: Record<string, string>) => void) | null) {
  // Ahead of the settings while a change waits to be saved.
  const [ahead, setAhead] = useState<Record<string, string> | null>(null);
  const last = ahead ?? kept;
  if (save && channel && !channel.archived) {
    const next = withLastChat(last, channel);
    if (next !== last) setAhead(next);
  }
  useEffect(() => {
    if (!ahead || !save) return;
    const timer = setTimeout(() => { save(ahead); setAhead(null); }, LAST_CHATS_MS);
    return () => clearTimeout(timer);
  }, [ahead, save]);
  return last;
}

/** What the window knows of the computer on screen, and may do there. */
function useKnown({api, elsewhere}: WindowProps, ui: Ui) {
  const {actions, settings: engineSettings, tasksById} = api;
  const away = !!elsewhere, fullControl = !!elsewhere?.fullControl, remote = away && !fullControl;
  const can = useCallback((method: keyof Methods) => canCall(away, method, fullControl), [away, fullControl]);
  const may = useCallback(<T,>(method: keyof Methods, act: T) => (can(method) ? act : undefined), [can]);
  const {snapshot, channel} = elsewhere?.pending ? NOTHING_YET : api;
  // On another computer, the window's look and layout stay this computer's.
  const here = elsewhere?.here;
  const settings = useMemo((): Settings => (away ? {...viewSettings(engineSettings, here ?? {}), ...ui.viewed} : engineSettings), [away, engineSettings, here, ui.viewed]);
  // A chat with an agent that asks waits on the person in the sidebar, on the Board and for the shortcuts.
  const channels = useKept(useMemo(() => withAsking(snapshot?.channels ?? NO_CHANNELS), [snapshot?.channels]));
  const chat = (channel && api.chats.get(channel.id)) ?? EMPTY_CHAT;
  const tasks = (channel && tasksById[channel.id]) ?? NO_TASKS;
  const saveLastChats = useCallback((lastChats: Record<string, string>) => actions.setSettings({lastChats}), [actions]);
  const lastChats = useLastChats(engineSettings.lastChats, channel, snapshot && can('settings.set') && !remote ? saveLastChats : null);
  return {away, remote, can, may, snapshot, channel, channels, projects: snapshot?.projects ?? NO_PROJECTS, chat, tasks, settings, lastChats};
}

/** Opens the chat, or the task, of a system notification clicked once this computer's chats are known. */
function useClicked({clicked, onSeen}: WindowProps, channels: Channel[], moves: Moves) {
  useEffect(() => {
    const {channelId, taskId} = clicked ?? {};
    if (!channelId || !channels.some(item => item.id === channelId)) return;
    onSeen();
    if (taskId) moves.openBoardTask(channelId, taskId); else moves.openChat(channelId);
  }, [clicked, channels, onSeen, moves]);
}

/** The chat drawn last, which stays under the other places for as long as it is there and nothing else takes the window. */
function useUnder(envKey: string, channels: Channel[] | null, drawn: {chatId: string; node: React.ReactNode} | null) {
  const under = useRef<{envKey: string; chatId: string; node: React.ReactNode} | null>(null);
  if (drawn) under.current = {envKey, ...drawn};
  const last = under.current;
  if (last && (last.envKey !== envKey || !channels?.some(item => item.id === last.chatId))) under.current = null;
  return under.current?.node;
}

/** The project the window is in: the page's, else the open chat's, else the last one. */
function projectAt(place: Place | null, channel: Channel | null, projects: Project[], {lastProjectId}: Ui): Project | null {
  const id = place && 'projectId' in place ? place.projectId : channel?.projectId ?? lastProjectId;
  return projects.find(project => project.id === id) ?? projects.at(0) ?? null;
}

/** The viewer open, unless it belongs to a chat that is not on screen. */
function viewerOf({viewer}: Ui, channel: Channel | null) {
  return viewer && (viewer.kind === 'given' || viewer.chatId === channel?.id) ? viewer : null;
}

/** Whether the Connect screen is due. With no CLI signed in it shows at once; having shown, it stays until Continue. A
 * server's CLIs are signed in the same way, and it shows when this computer installs them there. */
function useConnectScreen({envKey, elsewhere}: WindowProps, snapshot: Snapshot | null, {connecting}: Ui, change: ChangeUi) {
  const mayConnect = !elsewhere || (elsewhere.fullControl && elsewhere.ssh);
  const signedIn = !!snapshot?.providers.some(provider => provider.signedIn);
  const noneFound = mayConnect && !!snapshot?.looked && !signedIn;
  const setup = elsewhere?.server?.setup ?? 0;
  const setupsShown = useRef<Partial<Record<string, number>>>({});
  useEffect(() => { if (noneFound) change({connecting: true}); }, [noneFound, envKey, change]);
  useEffect(() => {
    if (!setup || setupsShown.current[envKey] === setup) return;
    setupsShown.current[envKey] = setup;
    change({connecting: true});
  }, [envKey, setup, change]);
  return mayConnect && (connecting || !signedIn);
}

/** The page asked for, or the Board once its project is gone. */
const pageOf = (page: Page, projects: Project[]): Page =>
  ('projectId' in page && !projects.some(project => project.id === page.projectId) ? BOARD : page);

/** Decides the window's stage. */
function useStage(props: WindowProps, {ui, change, snapshot, channel, connection: {view}}: {
  ui: Ui; change: ChangeUi; snapshot: Snapshot | null; channel: Channel | null; connection: ReturnType<typeof useConnection>;
}): Stage {
  const {api, elsewhere} = props;
  const connect = useConnectScreen(props, snapshot, ui, change);
  if (view?.kind === 'error') return {kind: 'unreachable', message: view.message, retry: view.retryLabel, canRemove: view.canRemove};
  const step = snapshot?.freshStart ? 'disclaimer' : 'projects';
  const fresh = !elsewhere && !!snapshot && (snapshot.freshStart || ui.freshSetup);
  if (!snapshot || view?.kind === 'connecting' || (!knowsClis(snapshot) && !fresh)) {
    if (elsewhere) return {kind: 'waiting', label: environmentLoadingLabel(elsewhere.name, elsewhere.state, api.status), named: true};
    return {kind: 'waiting', label: api.status === 'reconnecting' ? 'Reconnecting' : 'Loading', named: false};
  }
  if (fresh) return {kind: 'fresh', step};
  if (connect) return {kind: 'connect'};
  if (!snapshot.projects.length) return {kind: 'empty'};
  if (channel) return {kind: 'place', place: {kind: 'chat', chatId: channel.id}};
  return {kind: 'place', place: pageOf(ui.page, snapshot.projects)};
}

/** The engine answers at once with the CLIs it found last time, before it has looked again, and on a first start with
 * none: that is not yet that none is connected, and the chat waits for the look. */
const knowsClis = (snapshot: Snapshot) => snapshot.looked || snapshot.providers.length > 0;

/** Keeps the way back: each place as it comes on screen, without those that are gone. */
function useWayBack({envKey, place, now: {channels, openProject, snapshot}, change}: {envKey: string; place: Place | null; now: Now; change: ChangeUi}) {
  const projects = snapshot?.projects;
  const projectId = place && openProject?.id;
  useEffect(() => { if (projectId) change({lastProjectId: projectId}); }, [projectId, change]);
  const inChat = place?.kind === 'chat';
  useEffect(() => { if (inChat) change({page: NEW_UI.page}); }, [inChat, change]);
  const key = place && placeKey(place);
  const latest = useRef(place);
  latest.current = place;
  useEffect(() => {
    const at = latest.current;
    if (key && at) change(({history}) => ({history: visit(history, at)}));
  }, [key, envKey, change]);
  useEffect(() => {
    if (!projects) return;
    const alive = new Set([...channels, ...projects].map(item => item.id));
    change(({history}) => ({history: withoutGone(history, to => (to.kind === 'chat' ? alive.has(to.chatId) : !('projectId' in to) || alive.has(to.projectId)))}));
  }, [channels, projects, change]);
}

/** Everything the window shows of one computer. */
export function Window(props: WindowProps) {
  const {envKey, api, homeApi, hasSettings, environments, elsewhere} = props;
  const {actions} = api;
  const styles = useStyles();
  const [ui, change] = useUi(envKey);
  const known = useKnown(props, ui);
  const {away, remote, snapshot, channel, channels, chat, projects, settings} = known;
  const runs = useMemo(() => groupRuns(chat.messages), [chat.messages]);
  const connection = useConnection(props, snapshot);
  const {loaded, dictation} = useLocalModel(homeApi);

  const stage = useStage(props, {ui, change, snapshot, channel, connection});
  const place = stage.kind === 'place' ? stage.place : null;
  // The sidebar and the way back are there once the chats are.
  const navigable = stage.kind === 'place' || stage.kind === 'empty';
  const openProject = projectAt(place, channel, projects, ui);

  const now: Now = {...known, ui, openProject, messages: chat.messages, fresh: !chat.messages.length && chat.loading !== 'chat'};
  const latest = useRef(now);
  latest.current = now;
  const read = useCallback(() => latest.current, []);
  const moves = useMemo(() => windowMoves(read, actions, change), [read, actions, change]);

  useWayBack({envKey, place, now, change});
  const checkUpdates = !!snapshot && settings.checkUpdates;
  useEffect(() => { updates.setAutomatic(checkUpdates); }, [checkUpdates]);
  useSharedUpdater(actions, !away && !!snapshot);
  useClicked(props, channels, moves);

  const viewer = viewerOf(ui, channel);
  const held = [ui.dialog, ui.skill, ui.menu, viewer].some(Boolean) || stage.kind === 'fresh';
  const composer = useRef<ComposerHandle>(null);
  useWindowShortcuts({now: read, actions, moves, change, runs, composer, hasSettings, placed: !!place, held});
  const ready = !!snapshot && knowsClis(snapshot);
  const arriving = useArriving(envKey, ready);

  const feedback = useMemo(() => (hasSettings && !away ? <FeedbackLink onPress={() => change({dialog: {kind: 'feedback'}})} /> : null), [hasSettings, away, change]);
  const under = useUnder(envKey, navigable ? channels : null, place?.kind === 'chat' && snapshot && channel ? {
    chatId: channel.id,
    node: <Workspace api={api} now={now} moves={moves} change={change} snapshot={snapshot} channel={channel} chat={chat} runs={runs} composer={composer}
      loaded={away ? null : loaded} dictation={dictation} disconnected={connection.disconnected} held={held} remote={remote} feedback={feedback} />,
  } : null);

  const shared = {api, now, moves, change, environments};
  return <View style={styles.root}>
    <WindowTitle now={now} moves={moves} place={place} navigable={navigable} connection={connection} />
    <View style={styles.body}>
      {(navigable || away) && ui.sidebarOpen
        ? <WindowSidebar {...shared} place={place} navigable={navigable} hasSettings={hasSettings} arriving={arriving.lists} loading={away && !ready} /> : null}
      <Animated.View style={[styles.main, arriving.screen, connection.dimmed && styles.dimmed]}>
        <WindowBody {...shared} stage={stage} elsewhere={elsewhere} feedback={feedback} under={under} />
      </Animated.View>
      {snapshot ? <WindowSettings key={envKey} api={api} home={homeApi.actions} now={now} moves={moves} change={change} snapshot={snapshot} elsewhere={elsewhere} /> : null}
    </View>
    <WindowOver {...shared} viewer={viewer} />
  </View>;
}

type PartProps = Pick<React.ComponentProps<typeof Workspace>, 'api' | 'now' | 'moves' | 'change'>;

/** What lies over the window. */
function WindowOver({viewer, ...props}: PartProps & {environments?: Switcher; viewer: Ui['viewer']}) {
  const {now} = props;
  return <>
    {now.ui.dialog ? <WindowDialog {...props} dialog={now.ui.dialog} /> : null}
    {now.ui.skill ? <WindowSkill {...props} name={now.ui.skill} /> : null}
    {viewer ? <WindowViewer {...props} viewer={viewer} /> : null}
  </>;
}

function WindowTitle({now: {ui, settings}, moves, place, navigable, connection}: {
  now: Now; moves: Moves; place: Place | null; navigable: boolean; connection: ReturnType<typeof useConnection>;
}) {
  const board = place?.kind === 'board' ? 'Board' : null;
  const crumb = ui.settings ? 'Settings' : board;
  const crumbs = useMemo(() => (crumb ? [crumb] : []), [crumb]);
  return <TitleBar crumbs={crumbs} notice={connection.notice} onNotice={connection.retry}
    sidebarOpen={ui.sidebarOpen} onToggleSidebar={navigable && !ui.settings ? moves.toggleSidebar : undefined}
    canBack={ui.history.index > 0} canForward={ui.history.index < ui.history.places.length - 1}
    onBack={navigable ? moves.back : undefined} onForward={navigable ? moves.forward : undefined}
    onSearch={navigable ? moves.search : undefined} searchTip={withShortcut('Jump to a chat', 'channel.switch', settings.shortcuts, appleKeys())} />;
}

/** The window's middle. `under`, the chat drawn last. */
function WindowBody({api, now, moves, change, environments, elsewhere, stage, feedback, under}: PartProps & {
  environments?: Switcher; elsewhere?: Elsewhere; stage: Stage; feedback: React.ReactNode; under: React.ReactNode;
}) {
  const styles = useStyles();
  const {actions} = api;
  const {may, snapshot} = now;
  switch (stage.kind) {
    case 'waiting': return <LoadingSpinner label={stage.label} text={stage.named ? stage.label : undefined} />;
    case 'unreachable': {
      const open = environments?.list.find(item => item.id === environments.open);
      return <Centered action={<View style={styles.buttons}>
        {stage.retry && elsewhere ? <Button label={stage.retry} onPress={elsewhere.resume} /> : null}
        {stage.canRemove && open ? <Button label="Remove…" onPress={() => change({dialog: {kind: 'removeEnvironment', environment: open}})} /> : null}
      </View>}>{stage.message}</Centered>;
    }
    case 'fresh': return <FreshStart stage={stage.step} projects={snapshot?.projects ?? NO_PROJECTS} home={snapshot?.home}
      browse={may('browse', actions.browse)} readPicture={may('projects.readPicture', actions.readProjectPicture)}
      onReset={async () => { await actions.resetApp(); change({freshSetup: true}); }} onCreateProject={draft => actions.createProject(draft, false)}
      onRemoveProject={may('projects.remove', (project: Project) => actions.removeProject(project.id))}
      onFinish={project => { change({freshSetup: false}); if (project) moves.openProject(project); }} />;
    case 'connect': return <Connect providers={snapshot?.providers ?? NO_PROVIDERS} computer={elsewhere?.name}
      manualUpdate={isLinuxEngine(snapshot, {localLinux: linux, away: Boolean(elsewhere), ssh: elsewhere?.ssh})}
      onRefresh={actions.refreshProviders} onInstall={actions.install}
      onUpdate={actions.update} onSignIn={actions.signIn} onSignOut={actions.signOut} onSubmitCode={actions.submitCode} onCancel={actions.cancel}
      onContinue={() => change({connecting: false})} />;
    case 'empty': return <Centered action={may('projects.create', <Button label="New project" primary onPress={() => change({dialog: {kind: 'newProject'}})} />)} />;
    case 'place': return <>
      {under ? <Underneath active={stage.place.kind === 'chat'}>{under}</Underneath> : null}
      {snapshot && stage.place.kind !== 'chat' ? <WindowPage {...{api, now, moves, change, snapshot, feedback}} place={stage.place} /> : null}
    </>;
  }
}

/** The page beside the chats on screen: the Board, the archived chats, or a project's notes or artifacts. */
function WindowPage({api, now, moves, change, snapshot, place, feedback}: PartProps & {snapshot: Snapshot; place: Page; feedback: React.ReactNode}) {
  const styles = useStyles();
  const {actions, automations, skills, tasksById} = api;
  const {may, channels, openProject, settings} = now;
  const paused = !!now.ui.settings;
  const on = useMemo(() => ({
    workers: (boardWorkers: boolean) => moves.setView({boardWorkers}),
    hours: (boardHours: number) => moves.setView({boardHours}),
    automation: {run: actions.runAutomation, set: actions.setAutomation, remove: actions.removeAutomation},
    newArtifact: () => moves.newArtifact(NEW_ARTIFACT),
    deleteArtifact: (artifact: Artifact) => change({dialog: {kind: 'deleteArtifact', artifact}}),
    deleteChat: (channel: Channel) => change({dialog: {kind: 'deleteChat', channel}}),
    unarchive: (channel: Channel) => moves.archiveChat(channel, false),
  }), [actions, moves, change]);
  switch (place.kind) {
    case 'notes': return openProject && <ProjectNotes key={openProject.id} project={openProject} onSave={actions.saveNotes} error={api.error} onDismissError={actions.dismissError} />;
    case 'artifacts': return openProject && <ArtifactsPage key={openProject.id} project={openProject} actions={actions} paused={paused}
      claude={snapshot.providers.some(provider => provider.id === 'claude' && provider.signedIn)}
      onOpen={moves.openGiven} onNew={may('channels.create', on.newArtifact)} onDelete={on.deleteArtifact} />;
    case 'archived': return <ArchivedPage channels={channels} projects={snapshot.projects} openProjectId={openProject?.id ?? null} paused={paused} onOpen={moves.openChat}
      onUnarchive={may('dms.archive', on.unarchive)} onDelete={may('channels.remove', on.deleteChat)} />;
    case 'board': return <View style={styles.main}>
      <Board channels={snapshot.channels} projects={snapshot.projects} tasksById={tasksById} automations={automations} skills={skills} agents={snapshot.team.agents}
        providers={snapshot.providers} paused={paused} workers={settings.boardWorkers} onWorkers={on.workers} hours={settings.boardHours} onHours={on.hours}
        onOpen={moves.openChat} onOpenTask={moves.openBoardTask} onNewChat={openProject ? may('channels.create', moves.newProjectChat) : undefined}
        automationActions={may('automations.set', on.automation)} onOpenSkill={may('skills.get', moves.openSkill)} />
      {feedback ? <View style={styles.boardFeedback}>{feedback}</View> : null}
    </View>;
  }
}

/** What the rail and the sidebar both do with a project. */
function useProjectMoves({may}: Now, moves: Moves, change: ChangeUi) {
  return useMemo(() => ({
    onEdit: may('projects.update', (project: Project) => change({dialog: {kind: 'editProject', project}})),
    onMarkRead: may('channels.read', moves.markProjectRead),
    onRemove: may('projects.remove', (project: Project) => change({dialog: {kind: 'removeProject', project}})),
  }), [may, moves, change]);
}

function WindowRail({api: {actions}, now, moves, change, place, navigable, forProject}: PartProps & {
  place: Place | null; navigable: boolean; forProject: ReturnType<typeof useProjectMoves>;
}) {
  const {may, ui, settings, snapshot, channels, openProject} = now;
  const on = useMemo(() => ({create: () => change({dialog: {kind: 'newProject'}}), menu: moves.menuOf('rail')}), [moves, change]);
  return <ProjectRail projects={snapshot?.projects ?? NO_PROJECTS} channels={channels} openProjectId={openProject?.id ?? null} homeOpen={place?.kind === 'board'} homeTip={withShortcut('Board', 'home.open', settings.shortcuts, appleKeys())}
    paused={!!ui.settings} onHome={moves.home} onSelect={moves.openProject} onCreate={navigable ? may('projects.create', on.create) : undefined}
    {...forProject} onReorder={may('projects.reorder', actions.reorderProjects)} onMenu={on.menu} />;
}

/** The computers in the sidebar's switcher. */
function useOthers(environments: Switcher | undefined, change: ChangeUi) {
  return useMemo((): SidebarEnvironments | undefined => (environments ? {
    here: thisComputer({macos, windows}),
    list: environments.list.map(({id, name}) => ({
      id, name, status: environments.presence[id], outdated: environments.outdated[id], disconnected: !environments.connected.includes(id),
    })),
    open: environments.open,
    onOpen: id => { if (id !== environments.open) environments.onOpen(id); },
    onAdd: () => change({dialog: {kind: 'addEnvironment'}}),
    onRename: environment => change({dialog: {kind: 'renameEnvironment', environment}}),
    onConnect: ({id}, to) => environments.connect(id, to),
    onRemove: environment => change({dialog: {kind: 'removeEnvironment', environment}}),
  } : undefined), [environments, change]);
}

/** The projects and the open one's chats. */
function WindowSidebar({api, now, moves, change, environments, place, navigable, hasSettings, arriving, loading}: PartProps & {
  environments?: Switcher; place: Place | null; navigable: boolean; hasSettings: boolean;
  arriving: React.ComponentProps<typeof Sidebar>['arriving']; loading: boolean;
}) {
  const {actions, automations} = api;
  const {may, ui, settings, snapshot, channels, channel, openProject, away} = now;
  const update = useUpdateNotice();
  const providers = snapshot?.providers ?? NO_PROVIDERS;
  const dms = useMemo(() => dmModels(settings.dmModels, providers), [settings.dmModels, providers]);
  const openId = openProject?.id;
  const archivableIds = useMemo(() => (openId ? archivable(channels, automations, openId) : []), [channels, automations, openId]);
  const tip = (label: string, id: string) => withShortcut(label, id, settings.shortcuts, appleKeys());
  const on = useMemo(() => ({
    renameChat: (item: Channel) => change({dialog: {kind: 'renameChat', channel: item}}),
    deleteChat: (item: Channel) => change({dialog: {kind: 'deleteChat', channel: item}}),
    markRead: (item: Channel) => actions.markRead(item.id),
    profile: () => change({dialog: {kind: 'profile'}}),
    updates: () => moves.openSettings('updates'),
    dmSettings: () => moves.openSettings('dms'),
    provider: (id: Provider['id']) => { if (hasSettings) moves.openSettings('connections', id); },
    width: (sidebarWidth: number) => moves.setView({sidebarWidth}),
    menu: moves.menuOf('sidebar'),
  }), [actions, moves, change, hasSettings]);
  const onArchiveAll = useCallback(() => change({dialog: {kind: 'archiveAll', ids: archivableIds}}), [change, archivableIds]);
  const onReorderDms = useCallback((keys: string[]) => {
    const byKey = new Map(dms.map(seat => [`${seat.provider}/${seat.model}`, seat]));
    actions.setSettings({dmModels: keys.map(key => byKey.get(key)).filter((seat): seat is Seat => !!seat)});
  }, [dms, actions]);
  const others = useOthers(environments, change);
  const forProject = useProjectMoves(now, moves, change);
  const onNewChat = openProject ? may('channels.create', moves.newProjectChat) : undefined;
  return <>
    <WindowRail {...{api, now, moves, change, place, navigable, forProject}} />
    <Sidebar project={openProject} channels={channels} dms={dms} currentId={channel?.id ?? null} providers={providers} userName={settings.userName}
      notesOpen={place?.kind === 'notes'} onNotes={may('projects.update', moves.openNotes)}
      artifactsOpen={place?.kind === 'artifacts'} onArtifacts={may('artifacts.list', moves.openArtifacts)}
      archivedOpen={place?.kind === 'archived' || !!channel?.archived} onArchived={moves.openArchived}
      onArchiveAll={archivableIds.length ? may('dms.archive', onArchiveAll) : undefined}
      width={settings.sidebarWidth ?? SIDEBAR_WIDTH} onResizeEnd={on.width}
      newChatTip={tip('New chat', 'channel.new')} settingsTip={tip('Settings', 'settings.open')} settingsOpen={!!ui.settings}
      update={update} onUpdate={hasSettings && !away ? on.updates : undefined}
      onOpen={moves.openChat} onNewChat={onNewChat}
      onOpenDm={moves.openDm} onDmSettings={hasSettings ? may('settings.set', on.dmSettings) : undefined} onReorderDms={may('settings.set', onReorderDms)}
      onRename={may('channels.rename', on.renameChat)} onMarkRead={on.markRead} onArchive={may('dms.archive', moves.archiveChat)}
      onDelete={may('channels.remove', on.deleteChat)}
      onEditProject={forProject.onEdit} onMarkProjectRead={forProject.onMarkRead} onRemoveProject={forProject.onRemove}
      onAskLimits={may('providers.limits', actions.askLimits)} onOpenProvider={on.provider}
      onProfile={may('settings.set', on.profile)} onSettings={hasSettings ? moves.toggleSettings : undefined} onMenu={on.menu}
      environments={others} arriving={arriving} loading={loading} />
  </>;
}

const useStyles = themed(colors => StyleSheet.create({
  root: {flex: 1, backgroundColor: colors.bg},
  body: {flex: 1, flexDirection: 'row', overflow: 'hidden'},
  main: {flex: 1, minWidth: 0},
  boardFeedback: {position: 'absolute', right: 16, bottom: 14},
  dimmed: {opacity: 0.72},
  buttons: {flexDirection: 'row', alignItems: 'center', gap: 8, marginTop: 4},
}));
