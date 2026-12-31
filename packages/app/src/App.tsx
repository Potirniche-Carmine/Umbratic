import React, {memo, useCallback, useEffect, useLayoutEffect, useMemo, useRef, useState} from 'react';
import {Animated, StyleSheet, Text, View, type ViewStyle} from 'react-native';
import Svg, {Circle} from 'react-native-svg';
import {ArchivedPage} from './ArchivedPage';
import {NEW_ARTIFACT} from './artifacts';
import {ArtifactsPage} from './ArtifactsPage';
import {nextWaiting, readable, sidebarOrder, staysAwake} from './attention';
import {BrowserViewer} from './BrowserViewer';

import {Chat, type ChatLimit} from './Chat';
import {Composer, type ComposerHandle, type PendingMessageItem} from './Composer';
import {ComputerViewer} from './ComputerViewer';
import {AskRow} from './AskRow';
import {AddEnvironmentDialog} from './AddEnvironment';
import {ServerPromptDialog} from './ServerPrompt';
import {GitActions} from './GitActions';
import {Connect} from './Connect';
import {ConfirmDialog, PromptDialog} from './Dialog';
import {homeDictation} from './dictating';
import {dmLastChatKey, dmModels, modelChat, nextModelChat} from './dms';
import {archivable, chatAfter, projectChat} from './projects';
import {pressConfirm, pressEscape, useConfirmActive, useEscapeActive} from './escape';
import {FileViewer} from './FileViewer';
import {FolderBrowser, relativePath} from './FolderBrowser';
import {ChannelHeader, DmHeader} from './Header';
import {AutomationDialog} from './AutomationDialog';
import {Board} from './Board';
import {canCall, defaultName, desktopConnectionView, deviceName, environmentLoadingLabel, environmentPresence, namedAfter, RECONNECT_RETRY_MS, serverMayAnswer, serverSetup, serverVersionDiffers, thisComputer, viewSettings, type EnvironmentPresence} from './environments';
import {canRestartEngine, installDesktopRandom, keyProps, macos, onEngineStopped, onNotificationClick, onOnline, onReturn, restartEngine, setKeepAwake, web, windowReady, windows, type NotificationTarget} from './host';
import {Button} from './controls';
import {Jump} from './Jump';
import {appleKeys, configureShortcuts, listenShortcuts} from './keys';
import {loadedIn, loadedLocal, type LoadedLocal} from './localModels';
import {Members} from './Members';
import {KeptChats} from './KeptChats';
import type {ShellRunner} from './Markdown';
import {DURATION, EASE_OUT, NATIVE_DRIVER, Spin, useReducedMotion} from './motion';
import {addedFolders, withFolder} from './folders';
import {FreshStart} from './FreshStart';
import {PastChats} from './PastChats';
import {PortalHost, type Rect} from './Portal';
import {ProjectDialog} from './ProjectDialog';
import {ProjectNotes} from './ProjectNotes';
import {useLasting, useLinkState} from './remote/useLinkState';
import {ProjectRail} from './ProjectRail';
import {QuestionCard} from './QuestionCard';
import {RunningCard} from './RunningCard';
import type {Access, Activity, Agent, Artifact, Automation, Browse, BrowserSession, Channel, ComputerSession, Environment, FileView, ImageAttachment, LandingAction, LocalModels, Message, Methods, Project, Provider, ProviderId, Seat, Settings, Task, TeamSetup} from './protocol';
import {newPairing, readPairing, RemoteEngine, type RemoteState, type StoredPairing} from './remote/client';
import {Engine, type EngineStatus} from './engine';
import type {Pairing} from './remote/pairing';
import {groupRuns, subAgents} from './runs';
import {queuedMessagePreview} from './schedules';
import {SettingsPage, type Recording, type SettingsSection} from './SettingsPage';
import {SkillDialog} from './SkillsPage';
import type {ServerUpdater} from './UpdateSettings';
import {FeedbackDialog, FeedbackLink} from './FeedbackDialog';
import {TaskThread} from './TaskThread';
import {type ChangesActions} from './ChangesLine';
import {DiffView} from './DiffView';
import {openTaskOf, pausedLine, suggestedReply, taskThread, withAsking} from './tasks';
import {activeChords, bindingError, rebind, shortcutAction, withShortcut, worksWhileTyping, type ShortcutEvent} from './shortcuts';
import {Sidebar, SIDEBAR_WIDTH, type SidebarEnvironments} from './Sidebar';
import {ThemeProvider, themed, useTheme} from './theme';
import {DEFAULT_PANEL_WIDTH, ThreadsPanel, type PanelView} from './ThreadsPanel';
import {agentModelName, DEFAULT, effortKey, subagentsAtWork, teamSetup} from './team';
import {TitleBar} from './TitleBar';
import {chooseNotices} from './notify';
import {installUpdate, selfUpdating, updates, useUpdateNotice} from './updateHost';
import {DEFAULT_SETTINGS, useEngine, useEnvironments, type Actions, type EngineApi, type EngineProps, type EnvironmentsApi} from './useEngine';
import type {StepsSource} from './Work';

type DialogState =
  | {kind: 'newProject'}
  | {kind: 'editProject' | 'removeProject'; project: Project}
  | {kind: 'renameChat' | 'deleteChat'; channel: Channel}
  | {kind: 'archiveAll'; ids: string[]}
  | {kind: 'deleteArtifact'; artifact: Artifact}
  | {kind: 'profile'}
  | {kind: 'jump'}
  | {kind: 'browse'; files?: boolean; start?: string; choose: (path: string) => void}
  | {kind: 'addEnvironment'}
  | {kind: 'renameEnvironment' | 'removeEnvironment'; environment: {id: string; name: string}};

/** What every screen keeps whatever the engine says: open Settings from anywhere, or at its Keyboard section. */
const ALWAYS = ['settings.open', 'shortcuts.open'];
/** Going somewhere else: from a channel, from the Board and from Settings alike. */
const MOVE = ['home.open', 'channel.switch', 'waiting.next', 'waiting.previous'];
/** What works on the Board too, where no channel is open. */
const OUTSIDE = [...ALWAYS, ...MOVE, 'channel.new', 'channel.jump'];

const SPINNER_SIZE = 24;
const SPINNER_STROKE = 2.25;
const SPINNER_RADIUS = (SPINNER_SIZE - SPINNER_STROKE) / 2;
const SPINNER_AROUND = 2 * Math.PI * SPINNER_RADIUS;
const EMPTY_MESSAGES: Message[] = [];
const EMPTY_RUNS: ReturnType<typeof groupRuns> = [];
const EMPTY_ACTIVITY: Record<string, Activity> = {};
const EMPTY_TASKS: Task[] = [];
const EMPTY_PROJECTS: Project[] = [];
const EMPTY_CHANNELS: Channel[] = [];

/** Holds the live chat workspace mounted underneath Board/Artifacts/Notes/Archived without remounting or re-rendering
 * the hidden chat tree on view switches. */
const FrozenWorkspace = memo(
  function FrozenWorkspace({active, children}: {active: boolean; children: React.ReactNode}) {
    const styles = useStyles();
    return <View accessibilityElementsHidden={!active} pointerEvents={active ? 'auto' : 'none'}
      style={[styles.workspace, !active && styles.workspaceAway]}>
      {children}
    </View>;
  },
  (prev, next) => prev.active === next.active && !next.active,
);
const EMPTY_PROVIDERS: Provider[] = [];
const EMPTY_BROWSERS: BrowserSession[] = [];
const EMPTY_COMPUTERS: ComputerSession[] = [];
const ROSTER_VIEW: PanelView = {kind: 'roster'};

function Centered({children, detail, action, onPress}: {children: string; detail?: string; action?: React.ReactNode; onPress?: () => void}) {
  const styles = useStyles();
  return <View style={styles.centered}>
    <Text style={styles.quiet} accessibilityRole={onPress ? 'button' : undefined} onPress={onPress}>{children}</Text>
    {detail ? <Text selectable style={styles.detail}>{detail}</Text> : null}
    {action}
  </View>;
}

/** Shown while the window waits for an engine's first snapshot: a clean arc spinner, optionally naming the computer. */
function LoadingSpinner({label, text}: {label: string; text?: string}) {
  const {colors} = useTheme(); const styles = useStyles();
  const opacity = useRef(new Animated.Value(0)).current;
  useEffect(() => {
    const fade = Animated.timing(opacity, {toValue: 1, duration: 160, easing: EASE_OUT, useNativeDriver: NATIVE_DRIVER});
    fade.start();
    return () => fade.stop();
  }, [opacity]);
  return <View style={styles.centered} accessibilityRole="progressbar" accessibilityLabel={label}>
    <Animated.View style={[styles.spinnerWrap, {opacity}]}>
      <Spin active style={styles.spinner}>
        <Svg width={SPINNER_SIZE} height={SPINNER_SIZE}>
          <Circle cx={SPINNER_SIZE / 2} cy={SPINNER_SIZE / 2} r={SPINNER_RADIUS} stroke={colors.hairline} strokeWidth={SPINNER_STROKE} fill="none" />
          <Circle cx={SPINNER_SIZE / 2} cy={SPINNER_SIZE / 2} r={SPINNER_RADIUS} stroke={colors.secondary} strokeWidth={SPINNER_STROKE}
            fill="none" strokeLinecap="round" strokeDasharray={`${SPINNER_AROUND * 0.28} ${SPINNER_AROUND}`} />
        </Svg>
      </Spin>
      {text ? <Text style={styles.quiet}>{text}</Text> : null}
    </Animated.View>
  </View>;
}

/** Keeps a fault in drawing the interface from leaving an empty window: it says so, and **Reload** draws it afresh. */
class Guard extends React.Component<{children: React.ReactNode}, {failed: boolean}> {
  state = {failed: false};
  static getDerivedStateFromError() { return {failed: true}; }
  render() {
    return this.state.failed ? <Failed onReload={() => this.setState({failed: false})} /> : this.props.children;
  }
}

function Failed({onReload}: {onReload: () => void}) {
  const styles = useStyles();
  return <View style={[styles.root, styles.centered]}>
    <Text style={styles.quiet}>Something went wrong.</Text>
    <Button label="Reload" onPress={onReload} />
  </View>;
}

type AppProps = {engine?: EngineProps; engineError?: string; settings?: boolean};

export default function App(props: AppProps) {
  return <Guard><Interface {...props} /></Guard>;
}

/**
 * The whole interface. The host hands it the engine's address and the key of this launch; everything else comes from the
 * engine. `engineError` is the host's reason there is no engine, where it has one. `settings` is false only in the
 * website's demo, which has no Settings to open. When the engine stops, the host starts it again on the same address
 * and key, and the socket reconnects by itself; only when it keeps stopping does the window say so, with Try again.
 */
function Interface(props: AppProps) {
  const [engine, setEngine] = useState(props.engine);
  const [engineError, setEngineError] = useState(props.engineError);
  const [starting, setStarting] = useState(false);
  useEffect(() => onEngineStopped(() => {
    setEngine(undefined);
    setEngineError('It stopped each time it was started again.');
  }), []);
  const tryAgain = useCallback(() => {
    setStarting(true);
    void restartEngine().then(started => {
      setStarting(false);
      if (!started) return setEngineError('It did not start again.');
      setEngineError(undefined);
      setEngine(started as EngineProps);
    });
  }, []);
  // Uncloak the Windows host window once the initial themed React frame has committed to XAML.
  useEffect(() => {
    let second = 0;
    const first = requestAnimationFrame(() => {
      second = requestAnimationFrame(() => windowReady());
    });
    return () => {
      cancelAnimationFrame(first);
      if (second) cancelAnimationFrame(second);
    };
  }, []);
  if (!engine) {
    return <ThemeProvider theme={DEFAULT_SETTINGS.theme}><Frame>
      <TitleBar crumbs={[]} />
      <Centered detail={engineError} action={canRestartEngine
        ? <Button label={starting ? 'Starting…' : 'Try again'} labels={['Try again', 'Starting…']} onPress={tryAgain} disabled={starting} />
        : null}>The Umbratic engine did not start.</Centered>
    </Frame></ThemeProvider>;
  }
  return <Main engine={engine} hasSettings={props.settings !== false} />;
}

/** The window's background, where Escape/Enter land when nothing else has the focus, and the layer menus draw in. */
function Frame({children}: {children: React.ReactNode}) {
  const styles = useStyles();
  const escapeActive = useEscapeActive();
  const confirmActive = useConfirmActive();
  const frameKeys = useMemo(() => {
    const wanted: string[] = [];
    if (escapeActive) wanted.push('Escape');
    if (confirmActive) wanted.push('Enter');
    // Bubble rather than capture on Windows so focused inputs (like the composer) receive Enter before the root view.
    return keyProps(wanted, ({key}) => (key === 'Escape' ? pressEscape() : pressConfirm()), {capture: false});
  }, [escapeActive, confirmActive]);
  return <View style={styles.root} {...frameKeys}>
    <PortalHost>{children}</PortalHost>
  </View>;
}

/** The computers the window can show, as the screens use them: the list, the ids connected, live presence status per id, the one open
 * (null: this one), and the ways to switch, add (giving why it could not, or null), resolve a Tailscale host, rename,
 * disconnect from or connect to again, and remove. */
type Switcher = {
  list: Environment[]; connected: string[]; presence: Record<string, EnvironmentPresence | undefined>; outdated: Record<string, boolean | undefined>; open: string | null; onOpen: (id: string | null) => void;
  add: (pairing: Pairing, name: string) => Promise<string | null>; addServer: (ssh: string, name: string, identity: string) => Promise<string | null>;
  resolveHost: (host: string) => Promise<string | null>; browse: (path?: string, files?: boolean) => Promise<Browse>;
  rename: (id: string, name: string) => void; connect: (id: string, on: boolean) => void; remove: (id: string) => void;
};

/** Another computer on screen: how its link stands, its name, this computer's settings as last seen, full control flag,
 * and Go on (for a server over SSH, also Try again once it could not be reached, and its update action). */
type Elsewhere = {state: RemoteState; name: string; here: Settings | null; fullControl?: boolean; resume: () => void; server?: boolean; setup?: number; serverUpdate?: ServerUpdater; pending?: boolean};

/** State reported upward by each mounted `<WarmEnvironment />` so switching back to a connected environment is instantaneous. */
type WarmEntry = {api: EngineApi; state: RemoteState; resume: () => void; setup?: number; serverUpdate?: ServerUpdater};

function failure(cause: unknown): string {
  return cause instanceof Error ? cause.message : String(cause);
}

/**
 * Keeps this computer's engine always mounted. Another computer has no link until the person opens it or chooses
 * Connect; from then on it stays connected in the background for this session, so switching back is instant, until
 * they choose Disconnect.
 */
function Main({engine, hasSettings}: {engine: EngineProps; hasSettings: boolean}) {
  // The website's demo, which has no Settings, has no other computers either.
  const {environments, questions, answerQuestion, addEnvironment, addServer, connectServer, updateServer, disconnectServer, updateEnvironment, removeEnvironment, resolveEnvironmentHost,
    browse: browseHere} = useEnvironments(hasSettings ? engine : undefined);
  const [openId, setOpenId] = useState<string | null>(null);
  // The environments connected in this session, by id: none at launch.
  const [warmedIds, setWarmedIds] = useState<string[]>([]);
  const [warmEntries, setWarmEntries] = useState<Record<string, WarmEntry>>({});
  const randomError = useMemo(() => (environments.length > 0 ? installDesktopRandom() : null), [environments.length > 0]);

  const opened = openId ? environments.find(item => item.id === openId) ?? null : null;
  const activeTarget = opened && (opened.ssh || (!randomError && readPairing(opened.pairing))) ? opened : null;

  // Always keep This Mac / This PC mounted so returning to it is instant.
  const localApi = useEngine(engine, !activeTarget, {computer: 'local'});
  const here = localApi.snapshot ? localApi.settings : null;
  // This computer's setting and its agents, whichever computer is on screen.
  const awake = staysAwake(localApi.settings.keepAwake, localApi.snapshot?.channels);
  useEffect(() => { setKeepAwake(awake); }, [awake]);
  // This computer's notifications, whichever computer is on screen.
  const notices = localApi.settings.notifications;
  useEffect(() => { chooseNotices(notices); }, [notices]);
  const theme = localApi.snapshot ? localApi.settings.theme : (engine.theme ?? localApi.settings.theme);

  // Drop stale warmed IDs when an environment is removed.
  useEffect(() => {
    const valid = new Set(environments.map(item => item.id));
    setWarmedIds(prev => (prev.every(id => valid.has(id)) ? prev : prev.filter(id => valid.has(id))));
    setWarmEntries(prev => {
      const keys = Object.keys(prev);
      if (keys.every(id => valid.has(id))) return prev;
      const next: Record<string, WarmEntry> = {};
      for (const id of keys) if (valid.has(id)) next[id] = prev[id];
      return next;
    });
    if (openId && !valid.has(openId)) setOpenId(null);
  }, [environments, openId]);

  const connect = useCallback((id: string, on: boolean) => {
    if (on) setWarmedIds(prev => (prev.includes(id) ? prev : [...prev, id]));
    else {
      setWarmedIds(prev => prev.filter(item => item !== id));
      setOpenId(open => (open === id ? null : open));
    }
  }, []);

  const openEnvironment = useCallback((id: string | null) => {
    if (id) connect(id, true);
    setOpenId(id);
  }, [connect]);

  // A click on a system notification switches to its computer (if needed) and opens its channel or task once loaded.
  const [pendingNotice, setPendingNotice] = useState<NotificationTarget | null>(null);
  const environmentsRef = useRef(environments);
  environmentsRef.current = environments;
  useEffect(() => onNotificationClick(target => {
    if (target.computer === 'local') setOpenId(null);
    else if (target.computer && environmentsRef.current.some(item => item.id === target.computer)) openEnvironment(target.computer);
    setPendingNotice(target);
  }), [openEnvironment]);
  const clearPendingNotice = useCallback(() => setPendingNotice(null), []);

  const warmTargets = useMemo(() => {
    if (!hasSettings || randomError) return [];
    const connected = new Set(warmedIds);
    const out: {environment: Environment; pairing: StoredPairing}[] = [];
    for (const item of environments) {
      if (!connected.has(item.id)) continue;
      const parsed = readPairing(item.pairing);
      if (parsed) out.push({environment: item, pairing: parsed});
    }
    return out;
  }, [hasSettings, randomError, environments, warmedIds]);
  const connectedServers = useMemo(
    () => (hasSettings ? environments.filter(item => item.ssh && warmedIds.includes(item.id)) : []), [hasSettings, environments, warmedIds]);

  const onWarmReport = useCallback((id: string, entry: WarmEntry | null) => {
    setWarmEntries(prev => {
      if (!entry) {
        if (!(id in prev)) return prev;
        const {[id]: _gone, ...rest} = prev;
        return rest;
      }
      const existing = prev[id];
      if (existing && existing.api === entry.api && existing.state === entry.state && existing.resume === entry.resume && existing.setup === entry.setup && existing.serverUpdate === entry.serverUpdate) return prev;
      return {...prev, [id]: entry};
    });
  }, []);

  const add = useCallback(async (parsed: Pairing, name: string): Promise<string | null> => {
    const noRandom = installDesktopRandom();
    if (noRandom) return noRandom;
    try {
      const made = newPairing(parsed);
      await addEnvironment(name.trim() || defaultName(made), made);
      setWarmedIds(prev => (prev.includes(made.pairingId) ? prev : [...prev, made.pairingId]));
      setOpenId(made.pairingId);
      return null;
    } catch (cause) {
      return failure(cause);
    }
  }, [addEnvironment]);

  const addServerEnvironment = useCallback(async (ssh: string, name: string, identity: string): Promise<string | null> => {
    try {
      const list = await addServer(name.trim(), ssh, identity.trim());
      const made = list[list.length - 1];
      if (made) {
        setWarmedIds(prev => (prev.includes(made.id) ? prev : [...prev, made.id]));
        setOpenId(made.id);
      }
      return null;
    } catch (cause) {
      return failure(cause);
    }
  }, [addServer]);

  const presence = useMemo<Record<string, EnvironmentPresence | undefined>>(() => {
    const out: Record<string, EnvironmentPresence | undefined> = {};
    for (const item of environments) {
      const entry = warmEntries[item.id];
      if (entry) out[item.id] = environmentPresence(entry.state);
      else if (warmedIds.includes(item.id)) out[item.id] = 'connecting';
    }
    return out;
  }, [environments, warmedIds, warmEntries]);

  const localVersion = localApi.snapshot?.version ?? '';
  const outdated = useMemo<Record<string, boolean | undefined>>(() => {
    const out: Record<string, boolean | undefined> = {};
    for (const item of environments) {
      if (!item.ssh) continue;
      const entry = warmEntries[item.id];
      if (entry?.state.kind === 'ready' && serverVersionDiffers(entry.api.snapshot?.version, localVersion)) {
        out[item.id] = true;
      }
    }
    return out;
  }, [environments, warmEntries, localVersion]);

  const switcher = useMemo<Switcher>(() => ({
    list: environments, connected: warmedIds, presence, outdated, open: activeTarget?.id ?? null, onOpen: openEnvironment, add, addServer: addServerEnvironment,
    resolveHost: resolveEnvironmentHost, browse: browseHere,
    rename: (id, name) => { updateEnvironment(id, {name}).catch(() => undefined); },
    connect,
    remove: id => { removeEnvironment(id).catch(() => undefined); },
  }), [environments, warmedIds, presence, outdated, activeTarget?.id, openEnvironment, add, addServerEnvironment, resolveEnvironmentHost, browseHere, updateEnvironment, connect, removeEnvironment]);

  const activeWarm = activeTarget ? warmEntries[activeTarget.id] : undefined;
  const activePending = !!activeTarget && !activeWarm;
  const fullControl = activeWarm?.state.computer?.role === 'computer';
  const noopResume = useCallback(() => undefined, []);
  const elsewhere = useMemo<Elsewhere | undefined>(
    () => (activeTarget
      ? {
          state: activeWarm?.state ?? {kind: 'connecting'},
          name: activeTarget.name,
          here,
          fullControl,
          resume: activeWarm?.resume ?? noopResume,
          server: !!activeTarget.ssh,
          setup: activeWarm?.setup,
          serverUpdate: activeWarm?.serverUpdate,
          pending: activePending,
        }
      : undefined),
    [activeTarget, activeWarm, activePending, here, fullControl, noopResume],
  );
  const shownApi = activeTarget && activeWarm ? activeWarm.api : localApi;
  const mine = localApi.snapshot?.looked ? localApi.snapshot.providers : undefined;

  const envKey = activeTarget?.id ?? 'local';
  const activeNotice = pendingNotice && (!pendingNotice.computer || pendingNotice.computer === envKey) ? pendingNotice : null;

  return <ThemeProvider theme={theme} syncNative={!!localApi.snapshot || !!engine.theme}><Frame>
    {warmTargets.map(({environment, pairing}) => <WarmEnvironment
      key={environment.id}
      environment={environment}
      pairing={pairing}
      active={activeTarget?.id === environment.id}
      userName={here?.userName ?? ''}
      update={updateEnvironment}
      resolveHost={resolveEnvironmentHost}
      onReport={onWarmReport}
    />)}
    {connectedServers.map(environment => <ServerEnvironment
      key={environment.id}
      environment={environment}
      active={activeTarget?.id === environment.id}
      mine={mine}
      localVersion={localVersion}
      connect={connectServer}
      updateServer={updateServer}
      disconnect={disconnectServer}
      update={updateEnvironment}
      onReport={onWarmReport}
    />)}
    <Screens
      envKey={envKey}
      api={shownApi}
      homeApi={localApi}
      hasSettings={activeTarget ? fullControl : hasSettings}
      environments={hasSettings ? switcher : undefined}
      elsewhere={elsewhere}
      pendingNotice={activeNotice}
      onClearPendingNotice={clearPendingNotice}
    />
    {questions[0] ? <ServerPromptDialog key={questions[0].id} question={questions[0]} onAnswer={(answer, remember) => answerQuestion(questions[0].id, answer, remember)} /> : null}
  </Frame></ThemeProvider>;
}

/** Headless warm remote connection for one paired environment: maintains the Noise session and snapshot cache so
 * switching environments is instantaneous and the sidebar shows live online/offline dots. */
function WarmEnvironment({environment, pairing, active, userName, update, resolveHost, onReport}: {
  environment: Environment; pairing: StoredPairing; active: boolean; userName: string;
  update: EnvironmentsApi['updateEnvironment'];
  resolveHost: (host: string) => Promise<string | null>;
  onReport: (id: string, entry: WarmEntry | null) => void;
}) {
  const updateRef = useRef(update);
  updateRef.current = update;
  const resolveRef = useRef(resolveHost);
  resolveRef.current = resolveHost;
  const onReportRef = useRef(onReport);
  onReportRef.current = onReport;
  const id = environment.id;
  // One link for this environment; what it changes of the pairing is kept, but does not make another.
  const link = useMemo(() => new RemoteEngine({
    pairing, name: deviceName(userName, {macos, windows}), kind: 'computer',
    resolveHost: host => resolveRef.current(host),
    onPairing: updated => { if (updated) updateRef.current(id, {pairing: updated}).catch(() => undefined); },
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }), [id]);
  useEffect(() => () => { link.close(); onReportRef.current(id, null); }, [link, id]);
  useEffect(() => {
    const wake = () => link.wake();
    const offs = [onReturn(wake), onOnline(wake)];
    return () => offs.forEach(off => off());
  }, [link]);
  const state = useLinkState(link);
  // Switching to this environment wakes a stalled or backing-off link immediately instead of waiting for the next retry timer.
  const wasActiveRef = useRef(active);
  useEffect(() => {
    const becameActive = active && !wasActiveRef.current;
    wasActiveRef.current = active;
    if (becameActive && link.state.kind !== 'ready') link.wake();
  }, [active, link]);
  const environmentRef = useRef(environment);
  environmentRef.current = environment;
  const computer = state.kind === 'ready' ? state.computer?.name : null;
  useEffect(() => {
    const name = namedAfter(environmentRef.current, computer);
    if (name) updateRef.current(id, {name}).catch(() => undefined);
  }, [computer, id]);
  const api = useEngine(useMemo(() => ({link}), [link]), active, {computer: id, name: environment.name});
  const resume = useCallback(() => {
    if (link.state.kind === 'paused' || link.state.kind === 'replaced') link.resume();
    else link.wake();
  }, [link]);
  useEffect(() => {
    onReportRef.current(id, {api, state, resume});
  }, [id, api, state, resume]);
  return null;
}

/** Headless link to a server over SSH: has this computer's engine set it up and open the tunnel, then talks to the
 * server's engine through it as to this computer's own. Closing it closes the tunnel; the server's agents go on. */
function ServerEnvironment({environment, active, mine, localVersion, connect, updateServer, disconnect, update, onReport}: {
  environment: Environment; active: boolean;
  /** The CLIs on this computer, once its engine has looked. */
  mine: Provider[] | undefined;
  localVersion: string;
  connect: EnvironmentsApi['connectServer']; updateServer: EnvironmentsApi['updateServer']; disconnect: EnvironmentsApi['disconnectServer'];
  update: EnvironmentsApi['updateEnvironment'];
  onReport: (id: string, entry: WarmEntry | null) => void;
}) {
  const id = environment.id;
  const onReportRef = useRef(onReport);
  onReportRef.current = onReport;
  const [reached, setReached] = useState<{url: string; key: string} | null>(null);
  const [why, setWhy] = useState<string | null>(null);
  const [attempt, setAttempt] = useState(0);
  const [updating, setUpdating] = useState(false);
  const [updateError, setUpdateError] = useState('');
  const liveRef = useRef(true);
  useEffect(() => {
    liveRef.current = true;
    return () => { liveRef.current = false; };
  }, []);
  useEffect(() => {
    let live = true;
    setWhy(null);
    connect(id).then(found => { if (live) { failedRef.current = 0; setReached(found); } }, cause => { if (live) { failedRef.current++; setWhy(failure(cause)); } });
    return () => { live = false; };
  }, [connect, id, attempt]);
  // A server that did not answer may only be missing its network: tried again, sooner when the person or the network
  // comes back. One that refused, or a question the person cancelled, waits for them.
  const failedRef = useRef(0);
  const retrying = why !== null && serverMayAnswer(why);
  useEffect(() => {
    if (!retrying) return;
    const again = () => setAttempt(count => count + 1);
    const timer = setTimeout(again, Math.min(5_000 * 2 ** Math.max(0, failedRef.current - 1), 60_000));
    const offs = [onReturn(again), onOnline(again)];
    return () => { clearTimeout(timer); offs.forEach(off => off()); };
  }, [retrying, attempt]);
  useEffect(() => () => { disconnect(id); onReportRef.current(id, null); }, [disconnect, id]);
  const link = useMemo(() => (reached ? new Engine(reached.url, reached.key) : null), [reached?.url, reached?.key]);
  useEffect(() => () => link?.close(), [link]);
  useEffect(() => {
    if (!link) return;
    const wake = () => link.wake();
    const offs = [onReturn(wake), onOnline(wake)];
    return () => offs.forEach(off => off());
  }, [link]);
  const [status, setStatus] = useState<EngineStatus>(() => link?.status ?? 'connecting');
  useEffect(() => {
    if (!link) { setStatus('connecting'); return; }
    const off = link.onStatus(setStatus);
    setStatus(link.status);
    return off;
  }, [link]);
  const api = useEngine(useMemo(() => (link ? {link} : undefined), [link]), active, {computer: id, name: environment.name});
  const serverVersion = api.snapshot?.version ?? '';
  const state = useMemo<RemoteState>(() => {
    if (why) return {kind: 'failed', message: why};
    if (link && status === 'open') return {kind: 'ready', computer: {name: environment.name, version: serverVersion, role: 'computer'}};
    return {kind: 'connecting'};
  }, [why, link, status, environment.name, serverVersion]);
  const resume = useCallback(() => setAttempt(count => count + 1), []);
  const runUpdate = useCallback(() => {
    setUpdating(true);
    setUpdateError('');
    updateServer(id).then(
      found => {
        if (!liveRef.current) return;
        setWhy(null);
        setReached(found);
        setUpdating(false);
      },
      cause => {
        if (!liveRef.current) return;
        setUpdateError(failure(cause));
        setUpdating(false);
      },
    );
  }, [updateServer, id]);
  const serverUpdate = useMemo<ServerUpdater>(() => ({
    version: serverVersion,
    localVersion,
    updating,
    error: updateError,
    onUpdate: runUpdate,
  }), [serverVersion, localVersion, updating, updateError, runUpdate]);
  // Once both engines have looked: installs there the CLIs signed in here that were never set up there, and keeps
  // which are, in this computer's record of the server. How many times it started installs, so the window shows them.
  const [setup, setSetup] = useState(0);
  const asked = useRef(new Set<ProviderId>());
  const theirs = api.snapshot?.looked ? api.snapshot.providers : undefined;
  const clis = environment.clis;
  const installProvider = api.actions.install;
  useEffect(() => {
    if (!mine || !theirs) return;
    const plan = serverSetup(mine, theirs, clis);
    const install = plan.install.filter(provider => !asked.current.has(provider));
    for (const provider of install) {
      asked.current.add(provider);
      installProvider(provider);
    }
    if (install.length) setSetup(count => count + 1);
    if (plan.done.length !== (clis?.length ?? 0)) update(id, {clis: plan.done}).catch(() => undefined);
  }, [mine, theirs, clis, installProvider, update, id]);
  useEffect(() => {
    onReportRef.current(id, {api, state, resume, setup, serverUpdate});
  }, [id, api, state, resume, setup, serverUpdate]);
  return null;
}

type NavEntry = {kind: 'home'} | {kind: 'channel'; id: string} | {kind: 'notes' | 'artifacts'; id: string} | {kind: 'archived'};

/** What `make` made for a chat, the same each time the chat is open until `deps` change: what is drawn from it stays. */
function usePerChat<T>(id: string | undefined, make: (id: string | undefined) => T, deps: React.DependencyList): T {
  // eslint-disable-next-line react-hooks/exhaustive-deps
  const made = useMemo(() => new Map<string | undefined, T>(), deps);
  if (!made.has(id)) made.set(id, make(id));
  return made.get(id)!;
}

/** Where the steps of one channel's agents come from. */
function stepsOf(actions: Actions, channelId: string | undefined): StepsSource {
  return {
    channelId,
    load: (runId, handle, options) => actions.loadSteps(runId, handle, options, channelId),
    listen: actions.onStep,
    cached: (runId, handle) => actions.cachedSteps(runId, handle, channelId),
    cache: (runId, handle, steps, hasMore) => actions.cacheSteps(runId, handle, steps, hasMore, channelId),
    watch: target => actions.watchSteps(target, channelId),
  };
}
const MAX_NAV_HISTORY = 50;

function sameNav(a: NavEntry | undefined, b: NavEntry): boolean {
  if (!a || a.kind !== b.kind) return false;
  return a.kind === 'home' || a.kind === 'archived' || (b.kind !== 'home' && b.kind !== 'archived' && a.id === b.id);
}

/** A direct chat's one agent, as the chat and the panel show it. */
function dmAgent(seat: Seat, name: string): Agent {
  return {...seat, handle: 'lead', role: 'lead', name};
}

function Screens({envKey, api, homeApi, hasSettings, environments, elsewhere, pendingNotice, onClearPendingNotice}: {
  envKey: string; api: ReturnType<typeof useEngine>; homeApi: ReturnType<typeof useEngine>; hasSettings: boolean; environments?: Switcher;
  /** Another computer is on screen: full control or phone-only according to `elsewhere.fullControl` (`environments.ts`). */
  elsewhere?: Elsewhere;
  pendingNotice?: NotificationTarget | null;
  onClearPendingNotice?: () => void;
}) {
  const {colors} = useTheme(); const styles = useStyles();
  const {
    status: rawStatus, snapshot: rawSnapshot, home: rawHomeChosen, channel: rawChannel,
    messagesById, hasMoreById, loadingEarlierById, loadingById, activityById, tasksById, error, teamError, settings: engineSettings, settingsError, reloads, extensionsByProvider, automations, skills, browsers, computers, actions,
  } = api;
  const status = elsewhere?.pending ? 'connecting' : rawStatus;
  const snapshot = elsewhere?.pending ? null : rawSnapshot;
  const homeChosen = elsewhere?.pending ? false : rawHomeChosen;
  const channel = elsewhere?.pending ? null : rawChannel;
  const away = !!elsewhere;
  const fullControl = !!elsewhere?.fullControl;
  const can = useCallback((method: keyof Methods) => canCall(away, method, fullControl), [away, fullControl]);
  const shellRunner = usePerChat<ShellRunner | null>(channel?.id, id => (id && can('shell.run')
    ? {channelId: id, run: actions.shellRun, write: actions.shellWrite, stop: actions.shellStop, onShell: actions.onShell} : null), [can, actions]);
  // On another computer, the window's look and layout stay this computer's; what is changed of them lasts while it is open.
  const [viewed, setViewed] = useState<Partial<Settings>>({});
  const here = elsewhere?.here;
  const settings = useMemo(() => (away ? {...viewSettings(engineSettings, here ?? {}), ...viewed} : engineSettings), [away, engineSettings, here, viewed]);
  const setView = useCallback((change: Partial<Settings>) => {
    if (away) setViewed(before => ({...before, ...change}));
    else actions.setSettings(change);
  }, [away, actions]);
  const [connecting, setConnecting] = useState(false);
  /** A sidebar, project rail, or PastChats menu is open. */
  const [menuOpen, setMenuOpen] = useState(false);
  const [railMenuOpen, setRailMenuOpen] = useState(false);
  const [chatsMenuOpen, setChatsMenuOpen] = useState(false);
  const [freshSetup, setFreshSetup] = useState(false);
  const [lastProjectId, setLastProjectId] = useState<string | null>(null);
  /** The project whose Notes are on screen: no chat is open meanwhile, as on the Board, so nothing is read behind them. */
  const [notesAt, setNotesAt] = useState<string | null>(null);
  const [artifactsAt, setArtifactsAt] = useState<string | null>(null);
  const [archivedAt, setArchivedAt] = useState(false);
  const [dialog, setDialog] = useState<DialogState | null>(null);
  // The automation opened from the line in a channel saying the lead made it.
  const [editingAutomation, setEditingAutomation] = useState<Automation | null>(null);
  const [sidebarOpen, setSidebarOpen] = useState(true);
  // The members panel stays open as a docked pane unless the person closes it themselves.
  const [panelOpen, setPanelOpen] = useState(true);
  const [nav, setNav] = useState<{entries: NavEntry[]; index: number}>({entries: [], index: -1});
  const navSkipRef = useRef(false);
  const [panelWidth, setPanelWidth] = useState(() => settings.panelWidth ?? DEFAULT_PANEL_WIDTH);
  useEffect(() => {
    if (settings.panelWidth != null) setPanelWidth(settings.panelWidth);
  }, [settings.panelWidth]);
  const [panelView, setPanelView] = useState<PanelView>(ROSTER_VIEW);
  const [settingsAt, setSettingsAt] = useState<SettingsSection | null>(null);
  const [feedbackOpen, setFeedbackOpen] = useState(false);
  const onFeedback = useCallback(() => setFeedbackOpen(true), []);
  const feedbackLink = useMemo(() => (hasSettings && !away ? <FeedbackLink onPress={onFeedback} /> : null), [hasSettings, away, onFeedback]);
  /** The CLI whose page is open in Settings › Coding agents. */
  const [providerAt, setProviderAt] = useState<ProviderId | null>(null);
  const [recording, setRecording] = useState<Recording | null>(null);
  const [composerHeld, setComposerHeld] = useState(false);
  const [fileRef, setFileRef] = useState<{channelId: string; path: string} | null>(null);
  /** A file shown as it was handed over, a skill's or an artifact's, and where it is on claude.ai. */
  const [skillFile, setSkillFile] = useState<FileView | null>(null);
  /** The card an artifact was opened from. */
  const [fileFrom, setFileFrom] = useState<Rect | undefined>(undefined);
  const [fileLink, setFileLink] = useState<string | undefined>(undefined);
  const [openSkillName, setOpenSkillName] = useState<string | null>(null);
  const [openBrowser, setOpenBrowser] = useState<BrowserSession | null>(null);
  const [openComputer, setOpenComputer] = useState<ComputerSession | null>(null);
  // Reset per-environment ephemeral overlays & history when switching between environments without unmounting the shell.
  useEffect(() => {
    setSettingsAt(null);
    setProviderAt(null);
    setDialog(null);
    setEditingAutomation(null);
    setFileRef(null);
    setSkillFile(null);
    setOpenSkillName(null);
    setOpenBrowser(null);
    setOpenComputer(null);
    setPanelView(ROSTER_VIEW);
    setNav({entries: [], index: -1});
    setViewed({});
    setConnecting(false);
    setFreshSetup(false);
    setLastProjectId(null);
    setNotesAt(null);
    setArtifactsAt(null);
    setArchivedAt(false);
  }, [envKey]);
  const composer = useRef<ComposerHandle>(null);
  const update = useUpdateNotice();
  const mac = appleKeys();
  const overrides = settings.shortcuts;
  const escapeActive = useEscapeActive();
  const confirmActive = useConfirmActive();
  const reduceMotion = useReducedMotion();
  // Switching computers eases the new one's screen and its channels in rather than swapping them at once, and again
  // when a computer still connecting has its own to show. Before paint, so the new screen is never seen whole first;
  // the Environments rows, where the switch was made, stay still.
  const arriving = useRef(new Animated.Value(1)).current;
  const hasReadySnapshot = Boolean(snapshot && (snapshot.looked || snapshot.providers.length > 0));
  const shown = `${envKey}:${hasReadySnapshot ? 'here' : 'coming'}`;
  const shownEnv = useRef(shown);
  // Switched to a computer that had nothing to show yet: its first screen eases in too.
  const awaited = useRef(false);
  useLayoutEffect(() => {
    const before = shownEnv.current;
    if (before === shown) return;
    shownEnv.current = shown;
    if (!before.startsWith(`${envKey}:`)) {
      awaited.current = !hasReadySnapshot;
    } else if (awaited.current && hasReadySnapshot) {
      awaited.current = false;
    } else {
      // Launch, or the same computer losing its link and getting it back: stay visible without animating.
      arriving.setValue(1);
      return;
    }
    if (reduceMotion) { arriving.setValue(1); return; }
    arriving.setValue(0);
    const ease = Animated.timing(arriving, {toValue: 1, duration: DURATION.environment, easing: EASE_OUT, useNativeDriver: NATIVE_DRIVER});
    ease.start();
    return () => {
      ease.stop();
      arriving.setValue(1);
    };
    // Only a switch, or what was switched to arriving, starts it: Reduce Motion changing midway lets the one under way finish.
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [shown]);
  const arrivingStyle = useMemo(() => ({
    opacity: arriving,
    transform: [{translateY: arriving.interpolate({inputRange: [0, 1], outputRange: [4, 0]})}],
  }), [arriving]);
  const listsArriving = useMemo(() => ({opacity: arriving}), [arriving]);

  const settingsOpen = !!snapshot && !!settingsAt;
  const [settingsShown, setSettingsShown] = useState(settingsOpen);
  if (settingsOpen && !settingsShown) setSettingsShown(true);
  const lastSection = useRef<SettingsSection>('general');
  const lastProvider = useRef<ProviderId | null>(null);
  if (settingsAt) {
    lastSection.current = settingsAt;
    lastProvider.current = providerAt;
  }
  const settingsProgress = useRef(new Animated.Value(settingsOpen ? 1 : 0)).current;
  useEffect(() => {
    if (!settingsShown) return;
    let cancelled = false;
    if (settingsOpen) {
      const enter = Animated.timing(settingsProgress, {
        toValue: 1,
        duration: reduceMotion ? 120 : DURATION.settings,
        easing: EASE_OUT,
        useNativeDriver: NATIVE_DRIVER,
      });
      enter.start();
      return () => { cancelled = true; enter.stop(); };
    }
    const exitDuration = reduceMotion ? 120 : DURATION.exit;
    const exit = Animated.timing(settingsProgress, {
      toValue: 0,
      duration: exitDuration,
      easing: EASE_OUT,
      useNativeDriver: NATIVE_DRIVER,
    });
    const timer = setTimeout(() => { if (!cancelled) setSettingsShown(false); }, Math.max(150, exitDuration));
    exit.start(({finished}) => {
      if (finished && !cancelled) {
        clearTimeout(timer);
        setSettingsShown(false);
      }
    });
    return () => {
      cancelled = true;
      clearTimeout(timer);
      exit.stop();
    };
  }, [settingsOpen, settingsShown, reduceMotion, settingsProgress]);

  const signedIn = !!snapshot?.providers.some(provider => provider.signedIn);
  // The engine answers at once with the CLIs it found last time, before it has looked again, and on a first start
  // with none: that is not yet that none is connected, and the chat waits for the look.
  const unlooked = !!snapshot && !snapshot.looked && !snapshot.providers.length;
  // With no CLI signed in the Connect screen shows at once. Having shown for what the engine found when it looked,
  // it stays until Continue.
  // On a server, the CLIs this computer set up there are signed in the same way, and it shows when it installs them.
  const mayConnect = !away || (fullControl && !!elsewhere?.server);
  useEffect(() => { if (mayConnect && snapshot?.looked && !signedIn) setConnecting(true); }, [mayConnect, snapshot?.looked, signedIn]);
  const setup = elsewhere?.setup ?? 0;
  const setupShown = useRef<Record<string, number>>({});
  useEffect(() => {
    if (!setup || setupShown.current[envKey] === setup) return;
    setupShown.current[envKey] = setup;
    setConnecting(true);
  }, [envKey, setup]);
  const connect = mayConnect && (connecting || (!!snapshot && !unlooked && !signedIn));
  const channelId = channel?.id ?? null;
  // A channel opens on its members, or on the task a Board card was opened for.
  const taskToOpen = useRef<string | null>(null);
  const hasSnapshot = !!snapshot;
  useEffect(() => {
    const taskId = taskToOpen.current;
    taskToOpen.current = null;
    setPanelView(taskId ? {kind: 'task', taskId} : prev => (prev.kind === 'roster' ? prev : ROSTER_VIEW));
  }, [channelId]);
  useEffect(() => { setFileRef(null); setOpenBrowser(null); setOpenComputer(null); }, [channelId]);
  useEffect(() => { updates.setAutomatic(hasSnapshot && settings.checkUpdates); }, [hasSnapshot, settings.checkUpdates]);
  useEffect(() => { if (settingsAt !== 'keyboard') setRecording(null); }, [settingsAt]);

  const providers = snapshot?.providers;
  const snapshotTeam = snapshot?.team;
  // A channel with an agent that asks waits on the person in the sidebar, on the Board and for the shortcuts.
  const prevChannelsRef = useRef<Channel[] | undefined>(undefined);
  const channels = useMemo(() => {
    if (!snapshot?.channels) { prevChannelsRef.current = undefined; return undefined; }
    const next = withAsking(snapshot.channels);
    const prev = prevChannelsRef.current;
    if (prev && prev.length === next.length) {
      let same = true;
      for (let i = 0; i < next.length; i++) {
        if (prev[i] !== next[i]) { same = false; break; }
      }
      if (same) return prev;
    }
    prevChannelsRef.current = next;
    return next;
  }, [snapshot?.channels]);
  const messages = channel ? (messagesById[channel.id] ?? EMPTY_MESSAGES) : EMPTY_MESSAGES;
  const runs = useMemo(() => groupRuns(messages), [messages]);
  const activity = channelId ? (activityById[channelId] ?? EMPTY_ACTIVITY) : EMPTY_ACTIVITY;
  const tasks = channelId ? (tasksById[channelId] ?? EMPTY_TASKS) : EMPTY_TASKS;
  const prevBrowsersRef = useRef<BrowserSession[]>(EMPTY_BROWSERS);
  const channelBrowsers = useMemo(() => {
    if (!channelId || !browsers.length) { prevBrowsersRef.current = EMPTY_BROWSERS; return EMPTY_BROWSERS; }
    const next = browsers.filter(item => item.channelId === channelId);
    if (!next.length) { prevBrowsersRef.current = EMPTY_BROWSERS; return EMPTY_BROWSERS; }
    const prev = prevBrowsersRef.current;
    if (prev.length === next.length) {
      let same = true;
      for (let i = 0; i < next.length; i++) {
        if (prev[i] !== next[i]) { same = false; break; }
      }
      if (same) return prev;
    }
    prevBrowsersRef.current = next;
    return next;
  }, [browsers, channelId]);
  const liveBrowser = useMemo(() => (openBrowser ? channelBrowsers.find(item => item.id === openBrowser.id) ?? null : null), [openBrowser, channelBrowsers]);
  useEffect(() => {
    if (liveBrowser) setOpenBrowser(prev => (prev && prev.id === liveBrowser.id && prev.url === liveBrowser.url && prev.title === liveBrowser.title ? prev : liveBrowser));
  }, [liveBrowser]);
  const onOpenBrowser = useCallback((id: string) => {
    const found = channelBrowsers.find(item => item.id === id);
    if (found) setOpenBrowser(found);
  }, [channelBrowsers]);
  const closeBrowser = useCallback(() => setOpenBrowser(null), []);
  const prevComputersRef = useRef<ComputerSession[]>(EMPTY_COMPUTERS);
  const channelComputers = useMemo(() => {
    if (!channelId || !computers.length) { prevComputersRef.current = EMPTY_COMPUTERS; return EMPTY_COMPUTERS; }
    const next = computers.filter(item => item.channelId === channelId);
    if (!next.length) { prevComputersRef.current = EMPTY_COMPUTERS; return EMPTY_COMPUTERS; }
    const prev = prevComputersRef.current;
    if (prev.length === next.length) {
      let same = true;
      for (let i = 0; i < next.length; i++) {
        if (prev[i] !== next[i]) { same = false; break; }
      }
      if (same) return prev;
    }
    prevComputersRef.current = next;
    return next;
  }, [computers, channelId]);
  const liveComputer = useMemo(() => (openComputer ? channelComputers.find(item => item.id === openComputer.id) ?? null : null), [openComputer, channelComputers]);
  useEffect(() => {
    if (liveComputer) setOpenComputer(prev => (prev && prev.id === liveComputer.id && prev.app === liveComputer.app && prev.title === liveComputer.title && prev.width === liveComputer.width && prev.height === liveComputer.height ? prev : liveComputer));
  }, [liveComputer]);
  const onOpenComputer = useCallback((id: string) => {
    const found = channelComputers.find(item => item.id === id);
    if (found) setOpenComputer(found);
  }, [channelComputers]);
  const closeComputer = useCallback(() => setOpenComputer(null), []);
  const loading = channelId ? !!loadingById[channelId] : false;
  const dm = channel?.kind === 'dm' && channel.model ? channel as Channel & {model: Seat} : null;
  const dmName = dm && providers
    ? agentModelName({...dm.model, name: providers.find(item => item.id === dm.model.provider)?.agent ?? dm.model.provider}, providers) : null;
  const channelTeam = channel?.kind === 'channel' ? (channel.team ?? snapshot?.team) : snapshot?.team;
  const projects = snapshot?.projects ?? EMPTY_PROJECTS;
  const freshStage: 'disclaimer' | 'projects' | null = !away && !!snapshot
    ? (snapshot.freshStart ? 'disclaimer' : freshSetup ? 'projects' : null)
    : null;
  const noProjects = !!snapshot && !connect && !unlooked && !freshStage && projects.length === 0;
  useEffect(() => {
    if (channel?.projectId) setLastProjectId(channel.projectId);
  }, [channel?.projectId]);
  const agents = useMemo<Agent[]>(() => {
    if (dm) return [dmAgent(dm.model, providers?.find(item => item.id === dm.model.provider)?.agent ?? dm.model.provider)];
    return channelTeam?.agents ?? [];
  }, [dm?.model.provider, dm?.model.model, dm?.model.effort, dm?.model.fast, channelTeam, providers]);
  // The model of this computer in memory now, which the chat of an agent on it marks and offers to unload.
  const [loaded, setLoaded] = useState<LoadedLocal | null>(null);
  // Whether the model that takes dictation is on this computer: the message box's mic then writes with it.
  const [dictationModel, setDictationModel] = useState(false);
  const connected = !!snapshot;
  const homeActions = homeApi.actions;
  const homeConnected = !!homeApi.snapshot;
  const homeSettings = homeApi.settings;
  useEffect(() => {
    if (!connected || away) return;
    let heard = false;
    const stands = (local: LocalModels) => { setLoaded(before => loadedLocal(local, before)); setDictationModel(local.dictation.state === 'ready'); };
    const off = actions.onLocal(local => { heard = true; stands(local); });
    actions.localModels().then(local => { if (!heard) stands(local); }, () => undefined);
    return off;
  }, [actions, connected, away]);
  useEffect(() => {
    if (!away || !homeConnected) return;
    let heard = false;
    const stands = (local: LocalModels) => setDictationModel(local.dictation.state === 'ready');
    const off = homeActions.onLocal(local => { heard = true; stands(local); });
    homeActions.localModels().then(local => { if (!heard) stands(local); }, () => undefined);
    return off;
  }, [away, homeActions, homeConnected]);
  const {controls: dictationControls, speech} = useMemo(
    () => homeDictation({actions: homeActions, settings: homeSettings}, dictationModel),
    [homeActions, homeSettings.dictationEngine, homeSettings.dictationDevice, dictationModel],
  );
  const loadedHere = useMemo(() => loadedIn(loaded, {direct: !!dm, agents, messages, tasks}), [loaded, !!dm, agents, messages, tasks]);

  const limit = useMemo<ChatLimit | null>(() => {
    const line = channel && providers ? pausedLine(channel, providers, tasks) : null;
    return line && channel ? {
      line, auto: channel.autoContinue, over: channel.waiting === 'limit',
      onAuto: can('channels.autoContinue') ? on => actions.setAutoContinue(channel.id, on) : undefined,
      onContinue: can('channels.continue') ? () => actions.continueChat(channel.id) : undefined,
    } : null;
  }, [channel, providers, tasks, actions, can]);

  // The open channel's steps, for the panel beside it. A new source each time the channel or reconnect generation
  // changes: an open log asks for its steps again.
  const stepsSource = usePerChat(channelId ?? undefined, id => stepsOf(actions, id), [actions, reloads]);

  // Another computer's link while it is not up, said once: over its last snapshot in the title bar, in the window before one.
  const disconnectedNow = elsewhere ? elsewhere.state.kind !== 'ready' : status === 'reconnecting';
  const lagging = useLasting(!elsewhere && status === 'reconnecting');
  const [retryElapsed, setRetryElapsed] = useState(false);
  useEffect(() => {
    if (!disconnectedNow) { setRetryElapsed(false); return; }
    setRetryElapsed(false);
    const timer = setTimeout(() => setRetryElapsed(true), RECONNECT_RETRY_MS);
    return () => clearTimeout(timer);
  }, [disconnectedNow, envKey]);
  const connectionView = elsewhere ? desktopConnectionView(elsewhere.state, elsewhere.name, !!snapshot, {server: elsewhere.server, retryElapsed}) : null;
  const dimmed = connectionView?.kind === 'ready' ? connectionView.dimmed : (!!snapshot && lagging);
  const composerDisconnected = connectionView?.kind === 'ready' ? connectionView.composerReason : lagging ? 'Reconnecting…' : null;
  const canRetryNotice = connectionView?.kind === 'ready' && connectionView.retry;
  const notice = connectionView
    ? (connectionView.kind === 'ready' && connectionView.notice
        ? (connectionView.retry && connectionView.retryLabel && elsewhere?.state.kind !== 'paused' && elsewhere?.state.kind !== 'replaced'
            ? `${connectionView.notice} · ${connectionView.retryLabel}`
            : connectionView.notice)
        : null)
    : lagging ? 'Reconnecting…' : snapshot?.recovered ? 'Your old data could not be read and is kept in backups.' : null;
  const close = useCallback(() => setDialog(null), []);
  const homePath = snapshot?.home;
  const openSettings = useCallback((section: SettingsSection, provider: ProviderId | null = null) => {
    setDialog(null); setFileRef(null); setSkillFile(null); setProviderAt(provider); setSettingsAt(section);
  }, []);
  const onCloseSettings = useCallback(() => { setRecording(null); setSettingsAt(null); }, []);
  const openThreads = useCallback((runId: string) => {
    setPanelView({kind: 'threads', runId});
    setPanelOpen(true);
  }, []);
  const openTask = useCallback((taskId: string) => {
    setPanelView({kind: 'task', taskId});
    setPanelOpen(true);
  }, []);
  const changes = useMemo<ChangesActions | undefined>(() => (channelId ? {
    act: can('tasks.apply') ? (taskId, action) => actions.changeTask(channelId, taskId, action) : undefined,
    view: taskId => { setPanelView({kind: 'diff', taskId}); setPanelOpen(true); },
  } : undefined), [channelId, actions, can]);
  // A worker on a task opens that task's thread; anyone else what they did; a sub-agent of a CLI's own, started by the
  // `call` in that agent's log of `runId`, what it did.
  const tasksRef = useRef(tasks);
  tasksRef.current = tasks;
  const openAgent = useCallback((handle: string, runId?: string, call?: string) => {
    const task = call ? null : openTaskOf(tasksRef.current, handle);
    setPanelView(task ? {kind: 'task', taskId: task.id} : {kind: 'agent', handle, runId, call});
    setPanelOpen(true);
  }, []);
  const openFile = useCallback((path: string) => {
    if (!channelId) return;
    setSkillFile(null);
    setFileRef({channelId, path});
  }, [channelId]);
  const fileOpener = can('files.read') ? openFile : undefined;
  const onOpenSkillFile = useCallback((file: FileView) => { setFileRef(null); setFileLink(undefined); setFileFrom(undefined); setSkillFile(file); }, []);
  const onOpenArtifact = useCallback((file: FileView, link?: string, from?: Rect) => { setFileRef(null); setFileLink(link); setFileFrom(from); setSkillFile(file); }, []);
  const closeViewer = useCallback(() => { setFileRef(null); setSkillFile(null); }, []);

  const noChat = !!snapshot && !connect && !noProjects && (homeChosen || !channel);
  const notesProject = noChat && notesAt ? projects.find(item => item.id === notesAt) ?? null : null;
  const artifactsProject = noChat && !notesProject && artifactsAt ? projects.find(item => item.id === artifactsAt) ?? null : null;
  const showArchived = noChat && !notesProject && !artifactsProject && archivedAt;
  const atHome = noChat && !notesProject && !artifactsProject && !showArchived;
  const inMain = !!snapshot && !connect && !noProjects && !noChat && !!channel;
  useEffect(() => { if (!noChat) { setNotesAt(null); setArtifactsAt(null); setArchivedAt(false); } }, [noChat]);
  const openProject = useMemo(() => {
    if (!projects.length) return null;
    if (notesProject) return notesProject;
    if (!noChat && channel) return projects.find(p => p.id === channel.projectId) ?? projects[0];
    if (lastProjectId) return projects.find(p => p.id === lastProjectId) ?? projects[0];
    return projects[0];
  }, [projects, notesProject, noChat, channel, lastProjectId]);

  // Track visited Home/channel destinations for Back / Forward toolbar navigation and prune removed channels.
  useEffect(() => {
    if (!channels || connect) return;
    const liveIds = new Set(channels.map(item => item.id));
    const liveProjects = new Set(projects.map(item => item.id));
    setNav(state => {
      const pruned: NavEntry[] = [];
      let nextIndex = -1;
      for (let i = 0; i < state.entries.length; i++) {
        const entry = state.entries[i];
        if (entry.kind === 'channel' && !liveIds.has(entry.id)) continue;
        if ((entry.kind === 'notes' || entry.kind === 'artifacts') && !liveProjects.has(entry.id)) continue;
        if (!sameNav(pruned[pruned.length - 1], entry)) {
          pruned.push(entry);
        }
        if (i <= state.index) nextIndex = pruned.length - 1;
      }
      if (pruned.length === state.entries.length && nextIndex === state.index) return state;
      return {entries: pruned, index: Math.max(-1, Math.min(pruned.length - 1, nextIndex))};
    });
  }, [channels, projects, connect]);

  const notesId = notesProject?.id ?? null;
  const artifactsId = artifactsProject?.id ?? null;
  useEffect(() => {
    if (!hasSnapshot || connect) return;
    const entry: NavEntry | null = notesId ? {kind: 'notes', id: notesId} : artifactsId ? {kind: 'artifacts', id: artifactsId} : showArchived ? {kind: 'archived'} : atHome ? {kind: 'home'} : channelId ? {kind: 'channel', id: channelId} : null;
    if (!entry) return;
    if (navSkipRef.current) {
      navSkipRef.current = false;
      return;
    }
    setNav(state => {
      if (sameNav(state.entries[state.index], entry)) return state;
      const head = state.entries.slice(0, state.index + 1);
      head.push(entry);
      const trimmed = head.length > MAX_NAV_HISTORY ? head.slice(head.length - MAX_NAV_HISTORY) : head;
      return {entries: trimmed, index: trimmed.length - 1};
    });
  }, [hasSnapshot, connect, notesId, artifactsId, showArchived, atHome, channelId]);

  const navRef = useRef(nav);
  navRef.current = nav;
  const canBack = nav.index > 0;
  const canForward = nav.index >= 0 && nav.index < nav.entries.length - 1;
  const navigateHistory = useCallback((delta: -1 | 1) => {
    const state = navRef.current;
    const targetIndex = state.index + delta;
    if (targetIndex < 0 || targetIndex >= state.entries.length) return;
    const target = state.entries[targetIndex];
    navSkipRef.current = true;
    setNav({...state, index: targetIndex});
    onCloseSettings();
    if (target.kind === 'channel') { actions.open(target.id); return; }
    setNotesAt(target.kind === 'notes' ? target.id : null);
    setArtifactsAt(target.kind === 'artifacts' ? target.id : null);
    setArchivedAt(target.kind === 'archived');
    actions.goHome();
  }, [onCloseSettings, actions]);
  const onBack = useCallback(() => navigateHistory(-1), [navigateHistory]);
  const onForward = useCallback(() => navigateHistory(1), [navigateHistory]);
  const onSearch = useCallback(() => { onCloseSettings(); setDialog({kind: 'jump'}); }, [onCloseSettings]);
  const onToggleSidebar = useCallback(() => setSidebarOpen(open => !open), []);
  const onTogglePanel = useCallback(() => setPanelOpen(open => !open), []);
  const onOpenChannel = useCallback((id: string) => { onCloseSettings(); actions.open(id); }, [onCloseSettings, actions]);

  const onNotes = useCallback((project: Project) => {
    onCloseSettings();
    setLastProjectId(project.id);
    setArchivedAt(false);
    setArtifactsAt(null);
    setNotesAt(project.id);
    actions.goHome();
  }, [onCloseSettings, actions]);

  const onArtifacts = useCallback((project: Project) => {
    onCloseSettings();
    setLastProjectId(project.id);
    setArchivedAt(false);
    setNotesAt(null);
    setArtifactsAt(project.id);
    actions.goHome();
  }, [onCloseSettings, actions]);

  const onArchived = useCallback(() => {
    onCloseSettings();
    setNotesAt(null);
    setArtifactsAt(null);
    setArchivedAt(true);
    actions.goHome();
  }, [onCloseSettings, actions]);

  /** The effort a model was last put on in a DM: where a new chat with it starts. */
  const effortsRef = useRef(settings.efforts);
  effortsRef.current = settings.efforts;
  const keepEffort = useCallback((seat: Pick<Seat, 'provider' | 'model'>, effort: string) => {
    if (!can('settings.set') || effortsRef.current[effortKey(seat)] === effort) return;
    actions.setSettings({efforts: {...effortsRef.current, [effortKey(seat)]: effort}});
  }, [actions, can]);
  const lastChatsRef = useRef(settings.lastChats);
  const lastChatsTimerRef = useRef<ReturnType<typeof setTimeout> | null>(null);
  // Keep any locally queued update from being overwritten by a stale settings snapshot before the timer fires.
  if (!lastChatsTimerRef.current) lastChatsRef.current = settings.lastChats;
  useEffect(() => () => {
    if (lastChatsTimerRef.current) {
      clearTimeout(lastChatsTimerRef.current);
      lastChatsTimerRef.current = null;
    }
  }, []);
  // The open chat is the one its project's icon opens next (and for a DM, its model's row in that project), unless
  // archived or made by an automation.
  const keepsChats = can('settings.set') && (!away || fullControl);
  const openChatId = channel && !channel.archived && !channel.automation ? channel.id : null;
  const openChatProject = channel && !channel.archived && !channel.automation ? channel.projectId : null;
  const openDmKey = dm && !dm.archived && !dm.automation ? dmLastChatKey(dm.projectId, dm.model) : null;
  useEffect(() => {
    if (!keepsChats || !openChatId || !openChatProject) return;
    const prev = lastChatsRef.current ?? {};
    const projectSame = prev[openChatProject] === openChatId;
    const dmSame = !openDmKey || prev[openDmKey] === openChatId;
    if (projectSame && dmSame) return;
    const next: Record<string, string> = {...prev, [openChatProject]: openChatId};
    if (openDmKey) next[openDmKey] = openChatId;
    lastChatsRef.current = next;
    if (lastChatsTimerRef.current) clearTimeout(lastChatsTimerRef.current);
    lastChatsTimerRef.current = setTimeout(() => {
      lastChatsTimerRef.current = null;
      actions.setSettings({lastChats: next});
    }, 450);
  }, [openChatId, openChatProject, openDmKey, keepsChats, actions]);
  const onSelectProject = useCallback((project: Project) => {
    onCloseSettings();
    setLastProjectId(project.id);
    const target = projectChat(channels ?? snapshot?.channels ?? EMPTY_CHANNELS, project.id, lastChatsRef.current);
    if (target) { actions.open(target.id); return; }
    if (can('channels.create')) void actions.newChat(project.id);
  }, [channels, snapshot?.channels, onCloseSettings, actions, can]);

  // What the shortcuts do. Read through a ref, so the host's listener is set once and always sees the latest state.
  const run = (event: ShortcutEvent) => {
    if (recording) { record(event.chord); return; }
    if (event.chord === 'Escape') { pressEscape(); return; }
    if (event.chord === 'Enter' && pressConfirm()) return;
    const action = shortcutAction(event, overrides);
    if (!action) return;
    if (!hasSettings && ALWAYS.includes(action.id)) return;
    if (action.id === 'settings.open') { openSettings(settingsAt ?? 'general', settingsAt ? providerAt : null); return; }
    if (action.id === 'shortcuts.open') { openSettings('keyboard'); return; }
    if (!snapshot || (!noChat && !inMain)) return;
    switch (action.id) {
      case 'home.open': onHome(); return;
      case 'channel.switch': setDialog({kind: 'jump'}); return;
      case 'waiting.next': case 'waiting.previous': {
        const target = nextWaiting(sidebarOrder(channels ?? snapshot.channels, snapshot.projects), noChat ? null : channelId, action.id === 'waiting.next' ? 1 : -1);
        if (target) onOpenChannel(target.id);
        return;
      }
    }
    if (settingsAt) return;
    if (action.id === 'channel.new') { if (can('channels.create') && openProject) void actions.newChat(openProject.id); return; }
    if (action.id === 'channel.jump') {
      const target = snapshot.projects[action.index ?? 0];
      if (target) onSelectProject(target);
      return;
    }
    if (!inMain || !channel) return;
    switch (action.id) {
      case 'channel.remove': if (can('channels.remove')) setDialog({kind: 'deleteChat', channel}); break;
      case 'threads.toggle': {
        if (panelOpen && panelView.kind !== 'roster') { setPanelView(ROSTER_VIEW); break; }
        const latest = [...runs].reverse().find(item => subAgents(item).length > 0);
        if (latest && (!panelOpen || panelView.kind === 'roster')) openThreads(latest.id);
        else setPanelOpen(open => !open);
        break;
      }
      case 'composer.focus': composer.current?.focus(); break;
      case 'run.stop': if (channel.working) actions.stop(channel.id); break;
    }
  };
  /** A chord pressed while a shortcut is being recorded: Escape stops; anything else is checked, then kept or refused. */
  const record = (chord: string) => {
    if (!recording) return;
    if (chord === 'Escape') { setRecording(null); return; }
    const refusal = bindingError(recording.id, chord, overrides, mac);
    if (refusal) { setRecording({id: recording.id, refusal}); return; }
    actions.setSettings({shortcuts: rebind(recording.id, chord, overrides)});
    setRecording(null);
  };
  const handler = useRef(run);
  handler.current = run;
  useEffect(() => listenShortcuts(event => handler.current(event)), []);

  // Which chords the host takes now. While a dialog or a menu is open only Settings does; while recording, every key.
  // Escape is also taken while any overlay can be dismissed, so it works on macOS even when no view holds focus.
  const held = !!dialog || menuOpen || railMenuOpen || chatsMenuOpen || composerHeld || !!fileRef || !!skillFile || !!openBrowser || !!openComputer || !!freshStage;
  const wanted = useMemo(() => {
    const base = held ? activeChords(overrides, ALWAYS)
      : settingsAt ? activeChords(overrides, [...ALWAYS, ...MOVE])
        : inMain ? activeChords(overrides) : activeChords(overrides, noChat ? OUTSIDE : ALWAYS);
    const extra: string[] = [];
    if (escapeActive) extra.push('Escape');
    if (confirmActive) extra.push('Enter');
    return extra.length ? [...base, ...extra] : base;
  }, [held, settingsAt, inMain, noChat, overrides, escapeActive, confirmActive]);
  useEffect(() => {
    // Every chord here holds ⌘/Ctrl or ⌥/Alt; those that type no character also work from a text field.
    // While a confirm dialog is open, Enter also confirms even if a text field behind the backdrop still held focus.
    const typing = recording ? [] : wanted.filter(worksWhileTyping);
    if (!recording && confirmActive) typing.push('Enter');
    configureShortcuts(recording ? [] : wanted, !!recording, typing);
  }, [wanted, recording, confirmActive]);

  const tip = (label: string, id: string) => withShortcut(label, id, overrides, mac);
  const providerActions = useMemo(() => ({
    onRefresh: actions.refreshProviders,
    onInstall: actions.install,
    onUpdate: actions.update,
    onSignIn: actions.signIn,
    onSignOut: actions.signOut,
    onSubmitCode: actions.submitCode,
    onCancel: actions.cancel,
  }), [actions]);
  const extensions = useMemo(
    () => ({load: actions.extensions, listen: actions.onExtensions, search: actions.plugins, change: actions.extend, readSkill: actions.readSkill}),
    [actions],
  );
  const local = useMemo(() => ({
    list: actions.localModels, listen: actions.onLocal, download: actions.downloadLocal, cancel: actions.cancelLocal, remove: actions.removeLocal,
    unload: actions.unloadLocal, import: actions.importLocal,
    checkEngine: actions.checkLocalEngine, updateEngine: actions.updateLocalEngine, resetEngine: actions.resetLocalEngine,
    dictation: actions.setDictationModel,
    // A GGUF file is chosen with the folder browser every host has, from the home folder.
    pick: (choose: (path: string) => void) => setDialog({kind: 'browse', files: true, start: homePath, choose}),
  }), [actions, homePath]);
  const remoteControl = useMemo(() => ({
    get: () => actions.remote('remote.get', {}), listen: actions.onRemote, set: (on: boolean) => actions.remote('remote.set', {on}),
    tailscale: () => actions.remote('remote.tailscale', {}),
    relay: (origin: string) => actions.remote('remote.relay', {origin}), forget: () => actions.remote('remote.forget', {}),
    pair: () => actions.remote('remote.pair', {}),
    revoke: (id: string) => actions.remote('remote.revoke', {id}),
  }), [actions]);
  // Another computer's Umbratic is updated by its own window: this one sees where it stands and asks it to act. A
  // server over SSH needs none, since it is set up again with this computer's version as it connects.
  const awayServer = !!elsewhere?.server;
  const awayUpdates = useMemo(() => (away && fullControl && !awayServer ? {onUpdate: actions.onUpdate, askUpdate: actions.askUpdate} : undefined),
    [away, fullControl, awayServer, actions]);
  // This computer's window says where its updater stands, and takes the steps a paired computer asks for.
  useEffect(() => {
    if (away || !selfUpdating || !hasSnapshot) return;
    let said = '';
    const report = () => {
      const state = updates.getSnapshot();
      const wire = JSON.stringify(state);
      if (wire !== said) { said = wire; actions.reportUpdate(state); }
    };
    const offs = [updates.subscribe(report), actions.onUpdateAsked(step => {
      void (step === 'restart' ? updates.restart(installUpdate) : updates[step]());
    })];
    report();
    return () => offs.forEach(off => off());
  }, [away, hasSnapshot, actions]);

  const onSaveWidth = useCallback((composerWidth: number) => setView({composerWidth}), [setView]);
  // Access at the foot of the composer: the one the whole team and every DM work with.
  const accessTeam = snapshot?.team;
  const onAccess = useCallback((access: Access) => {
    if (accessTeam) actions.setTeam({...teamSetup(accessTeam), access});
  }, [actions, accessTeam]);
  const send = useCallback((body: string, images?: ImageAttachment[], options?: {queue?: boolean}) => {
    return channelId ? actions.send(body, images, channelId, undefined, options?.queue) : Promise.resolve(false);
  }, [actions, channelId]);
  // Kept while the chat's git-relevant fields are unchanged, so the composer is not drawn again for unread/queued ticks.
  const gitRow = useMemo(
    () => (channel ? <GitActions channel={channel} load={actions.gitState} onSend={send} /> : null),
    [channel?.id, channel?.folder, channel?.worktree, channel?.working, channel?.pausedUntil, channel?.waiting, channel?.landing, channel?.repliedAt, actions.gitState, send],
  );
  // What an agent asks before it uses a tool takes the git buttons' place: those show only while nothing runs.
  const asking = channel?.asking ?? null;
  // A question to the person in its own words takes that place too, as a card of its options.
  const askRow = useMemo(() => {
    if (!asking || !channelId) return null;
    if (asking.questions?.length) return <QuestionCard key={asking.id} asking={asking} questions={asking.questions} speech={speech}
      onAnswer={(id, answers) => actions.allow(channelId, id, true, answers)} onDismiss={id => actions.allow(channelId, id, false)} />;
    return <AskRow key={asking.id} asking={asking} onAnswer={(id, allow, always) => actions.allow(channelId, id, allow, undefined, always)} />;
  }, [asking, channelId, actions, speech]);
  const stop = useCallback(() => { if (channelId) actions.stop(channelId); }, [actions, channelId]);
  const sendNow = useCallback(() => { if (channelId) actions.sendNow(channelId); }, [actions, channelId]);
  const cancelQueued = useCallback((messageId: string) => {
    if (channelId) void actions.cancelQueued(channelId, messageId);
  }, [actions, channelId]);
  const editQueued = useCallback((messageId: string) => {
    if (!channelId) return;
    const msg = messages.find(item => item.id === messageId);
    if (msg?.kind === 'automation') return;
    void actions.cancelQueued(channelId, messageId).then(body => {
      if (typeof body === 'string') composer.current?.putDraft(body);
    });
  }, [actions, channelId, messages]);
  const pendingComposer = useMemo(() => {
    if (!channel?.queued.length) return {queued: undefined};
    const byId = new Map<string, Message>();
    for (const msg of messages) byId.set(msg.id, msg);
    return {
      queued: channel.queued.map((id): PendingMessageItem => queuedMessagePreview(id, byId.get(id))),
    };
  }, [channel?.queued, messages]);
  const land = useCallback((action: LandingAction) => (channelId ? actions.land(channelId, action) : Promise.resolve()), [actions, channelId]);
  const onOpenProvider = useCallback((id: ProviderId) => { if (hasSettings) openSettings('connections', id); }, [hasSettings, openSettings]);
  const folderPath = channel?.folder ?? null;
  const onPickFile = useCallback((insert: (relative: string) => void) => {
    const start = folderPath ?? homePath;
    setDialog({
      kind: 'browse',
      files: true,
      start,
      choose: path => insert(folderPath ? relativePath(folderPath, path) : path),
    });
  }, [folderPath, homePath]);
  const dmFresh = !!dm && !loading && messages.length === 0;
  const onAddContextFolder = useCallback(() => {
    if (!channel) return;
    setDialog({
      kind: 'browse',
      files: false,
      start: channel.folder ?? homePath,
      choose: path => {
        if (path === channel.folder) return;
        actions.setFolder(channel.id, channel.folder, withFolder(channel.extraFolders, path));
      },
    });
  }, [channel, homePath, actions]);
  const contextFolders = useMemo(
    () => (channel ? addedFolders(channel, snapshot?.projects.find(item => item.id === channel.projectId)) : undefined),
    [channel, snapshot?.projects],
  );
  const onRemoveContextFolder = useCallback((path: string) => {
    if (!channel) return;
    actions.setFolder(channel.id, channel.folder, channel.extraFolders.filter(item => item !== path));
  }, [channel, actions]);
  const onResizeEnd = useCallback((nextWidth: number) => setView({panelWidth: nextWidth}), [setView]);
  const onEditProfile = useCallback(() => setDialog({kind: 'profile'}), []);
  const onClosePanel = useCallback(() => setPanelOpen(false), []);
  const onOpenUpdates = useCallback(() => openSettings('updates'), [openSettings]);
  const onRecord = useCallback((id: string | null) => setRecording(id ? {id, refusal: null} : null), []);
  const composerTips = useMemo(() => ({
    send: `Send (${settings.sendWithEnter ? (mac ? '↩' : 'Enter') : (mac ? '⌘↩' : 'Ctrl+Enter')})`,
    // Sends the other way than Queue messages while the team works.
    alternate: settings.sendWithEnter ? (mac ? '⌘↩' : 'Ctrl+Enter') : (mac ? '⇧⌘↩' : 'Ctrl+Shift+Enter'),
    stop: withShortcut(dmName ? `Stop ${dmName}` : 'Stop the team', 'run.stop', overrides, mac),
  }), [settings.sendWithEnter, overrides, mac, dmName]);
  const leadProvider = agents[0]?.provider;
  const leadActions = leadProvider ? extensionsByProvider[leadProvider]?.skills : undefined;
  const extensionsByProviderRef = useRef(extensionsByProvider);
  extensionsByProviderRef.current = extensionsByProvider;
  // The lead CLI's goal command, where it has one that works as Umbratic runs it.
  const leadGoal = leadProvider ? snapshot?.providers.find(item => item.id === leadProvider)?.goal ?? null : null;
  // `@` finds files in the channel's folder or any extra folders attached to it.
  const hasSearchableFolder = !!folderPath || !!channel?.extraFolders.length;
  const onFindFiles = useMemo(
    () => (channelId && hasSearchableFolder ? (query: string, kind?: 'file' | 'folder') => actions.findFiles(channelId, query, 8, kind) : undefined),
    [channelId, hasSearchableFolder, actions],
  );
  const onEnsureLeadActions = useCallback(() => {
    if (leadProvider && !extensionsByProviderRef.current[leadProvider]) actions.extensions(leadProvider).catch(() => undefined);
  }, [leadProvider, actions]);
  // The subagents at work, the same list for as long as they are the same ones: what each is doing changes all the time.
  const atWork = useMemo(() => (providers ? subagentsAtWork(activity, providers) : []), [activity, providers]);
  const atWorkKey = useMemo(() => atWork.map(item => `${item.handle} ${item.provider} ${item.name}`).join('\n'), [atWork]);
  const mentions = useMemo(() => atWork, [atWorkKey]);
  const anyWorking = useMemo(() => !!channels?.some(item => item.working), [channels]);
  const onHome = useCallback(() => { onCloseSettings(); setNotesAt(null); setArtifactsAt(null); setArchivedAt(false); actions.goHome(); }, [onCloseSettings, actions]);
  const onToggleSettings = useCallback(() => (settingsAt ? onCloseSettings() : openSettings('general')), [settingsAt, onCloseSettings, openSettings]);
  const onOpenBoardTask = useCallback((id: string, taskId: string) => {
    if (id === channelId) openTask(taskId);
    else { taskToOpen.current = taskId; setPanelOpen(true); }
    onOpenChannel(id);
  }, [channelId, openTask, onOpenChannel]);
  // A click on a system notification opens its channel, or its task, once this environment's channels are known.
  useEffect(() => {
    const id = pendingNotice?.channelId;
    if (!id || !channels?.some(item => item.id === id)) return;
    const taskId = pendingNotice.taskId;
    onClearPendingNotice?.();
    if (taskId) onOpenBoardTask(id, taskId);
    else onOpenChannel(id);
  }, [pendingNotice, channels, onClearPendingNotice, onOpenBoardTask, onOpenChannel]);
  const onNewProject = useCallback(() => setDialog({kind: 'newProject'}), []);
  const onEditProject = useCallback((project: Project) => setDialog({kind: 'editProject', project}), []);
  const onRemoveProject = useCallback((project: Project) => setDialog({kind: 'removeProject', project}), []);
  const onMarkProjectRead = useCallback((project: Project) => {
    for (const item of channels ?? snapshot?.channels ?? EMPTY_CHANNELS) {
      if (item.projectId === project.id && !item.archived && readable(item)) actions.markRead(item.id);
    }
  }, [channels, snapshot?.channels, actions]);
  const onNewProjectChat = useCallback(() => {
    if (openProject) void actions.newChat(openProject.id);
  }, [openProject, actions]);
  const dms = useMemo(
    () => dmModels(settings.dmModels, snapshot?.providers ?? EMPTY_PROVIDERS),
    [settings.dmModels, snapshot?.providers],
  );
  const onOpenDm = useCallback((seat: Seat) => {
    if (!openProject) return;
    onCloseSettings();
    const existing = modelChat(channels ?? snapshot?.channels ?? EMPTY_CHANNELS, seat, openProject.id, lastChatsRef.current);
    if (existing) { actions.open(existing.id); return; }
    if (!can('dms.create')) return;
    const effort = effortsRef.current[effortKey(seat)] ?? seat.effort;
    void actions.newDirectChat(openProject.id, {...seat, effort});
  }, [openProject, channels, snapshot?.channels, onCloseSettings, actions, can]);
  const onDmSettings = useMemo(
    () => (hasSettings && can('settings.set') ? () => openSettings('dms') : undefined),
    [hasSettings, can, openSettings],
  );
  const onReorderDms = useCallback((keys: string[]) => {
    const byKey = new Map(dms.map(seat => [`${seat.provider}/${seat.model}`, seat]));
    const next = keys.flatMap(key => { const found = byKey.get(key); return found ? [found] : []; });
    actions.setSettings({dmModels: next});
  }, [dms, actions]);
  const automationActions = useMemo(() => ({run: actions.runAutomation, set: actions.setAutomation, remove: actions.removeAutomation}), [actions]);
  const onRenameChat = useCallback((item: Channel) => setDialog({kind: 'renameChat', channel: item}), []);
  const onDeleteChatPrompt = useCallback((item: Channel) => setDialog({kind: 'deleteChat', channel: item}), []);
  const onMarkRead = useCallback((item: Channel) => actions.markRead(item.id), [actions]);
  const liveChats = useMemo(() => new Set((channels ?? []).map(item => item.id)), [channels]);
  const channelRef = useRef(channel);
  channelRef.current = channel;
  const onArchiveChat = useCallback((item: Channel, archived: boolean) => {
    const active = channelRef.current;
    if (archived && active && item.id === active.id) {
      const next = chatAfter(channels ?? [], active, new Set([item.id]));
      if (next) {
        actions.open(next.id);
        void actions.archiveChats([item.id], true);
      } else if (can('channels.create')) {
        void actions.newChat(active.projectId).then(id => { if (id && id !== item.id) void actions.archiveChats([item.id], true); });
      } else {
        actions.goHome();
        void actions.archiveChats([item.id], true);
      }
      return;
    }
    void actions.archiveChats([item.id], archived);
  }, [channels, actions, can]);
  const allChats = useMemo(() => (openProject ? archivable(channels ?? [], automations, openProject.id) : []), [channels, automations, openProject]);
  const onArchiveAll = useCallback(() => setDialog({kind: 'archiveAll', ids: allChats}), [allChats]);
  const onArchiveAllConfirm = useCallback((ids: string[]) => {
    const active = channelRef.current;
    if (!active || !ids.includes(active.id)) { void actions.archiveChats(ids, true); return; }
    if (!can('channels.create')) { actions.goHome(); void actions.archiveChats(ids, true); return; }
    // The new one first, so that no other page shows between them. An empty chat is its own new one.
    void actions.newChat(active.projectId).then(id => {
      const old = ids.filter(one => one !== id);
      if (id && old.length) void actions.archiveChats(old, true);
    });
  }, [actions, can]);
  const onUnarchiveChat = useCallback((item: Channel) => { void actions.archiveChats([item.id], false); }, [actions]);
  const onDeleteChatConfirm = useCallback((item: Channel) => {
    const active = channelRef.current;
    const remove = () => actions.removeChats([item.id]);
    if (!active || item.id !== active.id) { void remove(); return; }
    const next = chatAfter(channels ?? [], active, new Set([item.id]));
    if (next) { actions.open(next.id); void remove(); }
    // The new one first, so that no other page shows between them. An empty chat is its own new one.
    else if (can('channels.create')) void actions.newChat(active.projectId).then(id => { if (id && id !== item.id) void remove(); });
    else { actions.goHome(); void remove(); }
  }, [channels, actions, can]);
  const onSidebarWidth = useCallback((sidebarWidth: number) => setView({sidebarWidth}), [setView]);
  const onBoardWorkers = useCallback((boardWorkers: boolean) => setView({boardWorkers}), [setView]);
  const onBoardHours = useCallback((boardHours: number) => setView({boardHours}), [setView]);
  const onSelectAgent = useCallback((handle: string) => openAgent(handle), [openAgent]);
  const onStopTask = useCallback((taskId: string) => { if (channelId) actions.stop(channelId, taskId); }, [actions, channelId]);
  const onReplyTask = useCallback((body: string, taskId: string) => (channelId ? actions.send(body, undefined, channelId, taskId) : Promise.resolve(false)), [actions, channelId]);
  const onPanelHome = useCallback(() => setPanelView(ROSTER_VIEW), []);
  const onPickModel = useCallback((seat: Seat) => {
    if (!dm) return;
    if (seat.provider === dm.model.provider && seat.model === dm.model.model) {
      if (!can('dms.setEffort')) return;
      actions.setEffort(dm.id, {effort: seat.effort, fast: seat.fast});
      if (seat.effort !== DEFAULT) keepEffort(seat, seat.effort);
      return;
    }
    if (dmFresh) {
      if (can('dms.setModel')) actions.setModel(dm.id, seat);
      return;
    }
    if (can('dms.create')) void actions.newDirectChat(dm.projectId, seat);
  }, [dm, dmFresh, actions, keepEffort, can]);
  const onDmEffort = useCallback((change: {effort?: string; fast?: boolean}) => {
    if (!dm) return;
    actions.setEffort(dm.id, change);
    if (change.effort && change.effort !== DEFAULT) keepEffort(dm.model, change.effort);
  }, [dm, actions, keepEffort]);
  const onWorkspace = useCallback((worktree: boolean) => { if (channelId) actions.setWorkspace(channelId, worktree); }, [channelId, actions]);
  const onCompact = useCallback(() => { if (channelId) actions.compact(channelId); }, [channelId, actions]);
  const onSameModelChat = useCallback(async () => {
    if (!dm) return null;
    const effort = effortsRef.current[effortKey(dm.model)] ?? dm.model.effort;
    return actions.newDirectChat(dm.projectId, {...dm.model, effort});
  }, [dm, actions]);
  const onArchiveDmChats = useCallback((ids: string[], archived: boolean) => {
    if (archived && dm && ids.includes(dm.id)) {
      const next = nextModelChat(channels ?? snapshot?.channels ?? EMPTY_CHANNELS, dm, new Set(ids));
      if (next) {
        actions.open(next.id);
        void actions.archiveChats(ids, true);
      } else if (can('dms.create')) {
        void onSameModelChat().then(id => { const old = ids.filter(one => one !== id); if (id && old.length) void actions.archiveChats(old, true); });
      } else {
        actions.goHome();
        void actions.archiveChats(ids, true);
      }
      return;
    }
    void actions.archiveChats(ids, archived);
  }, [dm, channels, snapshot?.channels, actions, can, onSameModelChat]);
  const onDeleteDmChats = useCallback((ids: string[]) => {
    const remove = (gone = ids) => actions.removeChats(gone);
    if (!dm || !ids.includes(dm.id)) { void remove(); return; }
    const next = nextModelChat(channels ?? snapshot?.channels ?? EMPTY_CHANNELS, dm, new Set(ids));
    if (next) { actions.open(next.id); void remove(); }
    else if (can('dms.create')) void onSameModelChat().then(id => { const old = ids.filter(one => one !== id); if (id && old.length) void remove(old); });
    else { actions.goHome(); void remove(); }
  }, [dm, channels, snapshot?.channels, actions, can, onSameModelChat]);

  const openedTask = !dm && (panelView.kind === 'task' || panelView.kind === 'diff')
    ? tasks.find(item => item.id === panelView.taskId) ?? null
    : null;
  const openedTaskId = openedTask?.id ?? null;
  const openedTaskMessages = useMemo(
    () => (openedTaskId ? taskThread(messages, openedTaskId) : EMPTY_MESSAGES),
    [messages, openedTaskId],
  );
  const onBackToOpenedTask = useCallback(() => { if (openedTaskId) openTask(openedTaskId); }, [openedTaskId, openTask]);
  const onLoadEarlier = useCallback(() => { if (channelId) actions.loadEarlierMessages(channelId); }, [channelId, actions]);
  const hasMoreEarlier = channelId ? !!hasMoreById[channelId] : false;
  const loadingEarlier = channelId ? !!loadingEarlierById[channelId] : false;
  const latestRun = runs.length ? runs[runs.length - 1] : null;
  const settingsPaused = !!settingsAt;

  const onSetChannelTeam = useCallback((setup: TeamSetup) => {
    if (channelId) actions.setTeam(setup, channelId);
  }, [actions, channelId]);

  const dmPanelHome = useMemo(() => {
    if (!dm) return null;
    return <PastChats
      chat={dm}
      channels={channels ?? snapshot?.channels ?? EMPTY_CHANNELS}
      paused={settingsPaused}
      onOpen={onOpenChannel}
      onNewChat={onSameModelChat}
      onClose={onClosePanel}
      onRename={can('channels.rename') ? actions.renameChannel : undefined}
      onArchive={can('dms.archive') ? onArchiveDmChats : undefined}
      onDelete={can('channels.remove') ? onDeleteDmChats : undefined}
      onMenu={setChatsMenuOpen}
    />;
  }, [dm, channels, snapshot?.channels, settingsPaused, onOpenChannel, onSameModelChat, onClosePanel, actions.renameChannel, onArchiveDmChats, onDeleteDmChats, can]);

  const channelPanelHome = useMemo(() => {
    if (!snapshotTeam || !providers || !channel || dm) return null;
    return <Members channelId={channel.id} team={channelTeam ?? snapshotTeam} userName={settings.userName} providers={providers}
      latestRun={latestRun} activity={activity} working={channel.working} paused={settingsPaused}
      onSelectAgent={onSelectAgent} onSetTeam={can('team.set') ? onSetChannelTeam : undefined} onClose={onClosePanel} />;
  }, [snapshotTeam, providers, channel, channelTeam, dm, settings.userName, latestRun, activity, settingsPaused, onSelectAgent, onSetChannelTeam, onClosePanel, can]);

  const panelHome = hasSnapshot ? (dm ? dmPanelHome : channelPanelHome) : null;

  const panelSide = useMemo(() => {
    if (!providers || !channel) return null;
    if (openedTask && panelView.kind === 'diff') {
      return <DiffView channelId={channel.id} task={openedTask} load={actions.taskDiff} onBack={onBackToOpenedTask} onClose={onClosePanel} />;
    }
    if (openedTask) {
      return <TaskThread channelId={channel.id} task={openedTask} messages={openedTaskMessages} agents={agents} providers={providers}
        activity={activity} steps={stepsSource} userName={settings.userName} paused={settingsPaused} changes={changes}
        onBack={onPanelHome} onClose={onClosePanel} onStop={onStopTask} onReply={onReplyTask} onOpenFile={fileOpener}
        disconnected={composerDisconnected} />;
    }
    return null;
  }, [providers, channel, openedTask, panelView.kind, actions.taskDiff, onBackToOpenedTask, onClosePanel, openedTaskMessages, agents, activity, stepsSource, settings.userName, settingsPaused, changes, onPanelHome, onStopTask, onReplyTask, fileOpener, composerDisconnected]);

  const canGit = can('channels.git');
  const composerAbove = useMemo(
    () => askRow ?? <>{canGit ? gitRow : null}{feedbackLink ? <><View style={styles.grow} />{feedbackLink}</> : null}</>,
    [askRow, canGit, gitRow, feedbackLink, styles.grow],
  );

  const sidebarEnvironments = useMemo<SidebarEnvironments | undefined>(() => (environments ? {
    here: thisComputer({macos, windows}),
    list: environments.list.map(item => ({id: item.id, name: item.name, status: environments.presence[item.id], outdated: environments.outdated[item.id], disconnected: !environments.connected.includes(item.id)})),
    open: environments.open,
    onOpen: id => { if (id !== environments.open) environments.onOpen(id); },
    onAdd: () => setDialog({kind: 'addEnvironment'}),
    onRename: item => setDialog({kind: 'renameEnvironment', environment: item}),
    onConnect: (item, on) => environments.connect(item.id, on),
    onRemove: item => setDialog({kind: 'removeEnvironment', environment: item}),
  } : undefined), [environments]);

  const onOpenSkill = useCallback((name: string) => { setOpenSkillName(name); }, []);
  const onSetSettings = useCallback((change: Partial<Settings>) => {
    if (away && change.notifications !== undefined) {
      homeApi.actions.setSettings({notifications: change.notifications});
      const {notifications: _local, ...rest} = change;
      if (Object.keys(rest).length) actions.setSettings(rest);
      return;
    }
    actions.setSettings(change);
  }, [away, homeApi.actions, actions]);
  const canOpenSkill = can('skills.get');
  const canEditSkill = can('skills.save');
  const canRemoveSkill = can('skills.remove');
  const canCreateChannel = can('channels.create');
  const artifactsProjectId = artifactsProject?.id ?? null;
  const onNewArtifact = useMemo(
    () => (artifactsProjectId && canCreateChannel ? () => { void actions.newChat(artifactsProjectId, NEW_ARTIFACT); } : undefined),
    [artifactsProjectId, canCreateChannel, actions],
  );
  const onDeleteArtifact = useCallback((artifact: Artifact) => setDialog({kind: 'deleteArtifact', artifact}), []);

  // Keep the most recent live chat workspace mounted while viewing Board / Artifacts / Notes / Archived.
  const keptEnvRef = useRef(envKey);
  const keptChannelRef = useRef<Channel | null>(null);
  const frozenWorkspaceRef = useRef<React.ReactNode>(null);
  if (keptEnvRef.current !== envKey) {
    keptEnvRef.current = envKey;
    keptChannelRef.current = null;
    frozenWorkspaceRef.current = null;
  }
  const connectionBlocked = !!connectionView && (connectionView.kind === 'error' || connectionView.kind === 'connecting');
  if (connect || freshStage || noProjects || connectionBlocked) {
    keptChannelRef.current = null;
    frozenWorkspaceRef.current = null;
  } else if (channel) {
    keptChannelRef.current = channel;
  } else if (keptChannelRef.current && !liveChats.has(keptChannelRef.current.id)) {
    keptChannelRef.current = null;
    frozenWorkspaceRef.current = null;
  }

  const navShown = !!snapshot && !connect && !unlooked && !freshStage;
  const inChat = navShown && !noProjects && !noChat && !!channel;
  const keptChannel = navShown && !noProjects && !connectionBlocked && keptChannelRef.current && liveChats.has(keptChannelRef.current.id)
    ? keptChannelRef.current
    : null;
  const wsChannel = inChat ? channel : keptChannel;
  const wsDm = wsChannel && wsChannel.kind === 'dm' && wsChannel.model ? wsChannel as Channel & {model: Seat} : null;
  const wsMessages = wsChannel ? (channel && wsChannel.id === channel.id ? messages : (messagesById[wsChannel.id] ?? EMPTY_MESSAGES)) : EMPTY_MESSAGES;
  const wsRuns = wsChannel && channel && wsChannel.id === channel.id ? runs : EMPTY_RUNS;
  const wsActivity = wsChannel ? (channel && wsChannel.id === channel.id ? activity : (activityById[wsChannel.id] ?? EMPTY_ACTIVITY)) : EMPTY_ACTIVITY;
  const wsTasks = wsChannel ? (channel && wsChannel.id === channel.id ? tasks : (tasksById[wsChannel.id] ?? EMPTY_TASKS)) : EMPTY_TASKS;

  let overlay: React.ReactNode = null;
  let body: React.ReactNode = null;
  if (connectionView && connectionView.kind === 'error') {
    const open = environments?.list.find(item => item.id === environments.open);
    const actionsRow = (connectionView.retryLabel && elsewhere) || (connectionView.canRemove && open)
      ? <View style={styles.actionRow}>
          {connectionView.retryLabel && elsewhere ? <Button label={connectionView.retryLabel} onPress={elsewhere.resume} /> : null}
          {connectionView.canRemove && open ? <Button label="Remove…" onPress={() => setDialog({kind: 'removeEnvironment', environment: open})} /> : null}
        </View>
      : null;
    body = <Centered action={actionsRow}>{connectionView.message}</Centered>;
  } else if (connectionView && connectionView.kind === 'connecting') {
    const label = elsewhere ? environmentLoadingLabel(elsewhere.name, elsewhere.state, status) : connectionView.label;
    body = <LoadingSpinner label={label} text={label} />;
  } else if (!snapshot || (!freshStage && unlooked)) {
    const label = elsewhere ? environmentLoadingLabel(elsewhere.name, elsewhere.state, status) : (status === 'reconnecting' ? 'Reconnecting' : 'Loading');
    body = <LoadingSpinner label={label} text={elsewhere ? label : undefined} />;
  } else if (freshStage) {
    body = <FreshStart
      stage={freshStage}
      projects={projects}
      home={homePath}
      browse={can('browse') ? actions.browse : undefined}
      readPicture={can('projects.readPicture') ? actions.readProjectPicture : undefined}
      onReset={async () => {
        await actions.resetApp();
        setFreshSetup(true);
      }}
      onCreateProject={draft => actions.createProject(draft, false)}
      onRemoveProject={can('projects.remove') ? project => actions.removeProject(project.id) : undefined}
      onFinish={target => {
        setFreshSetup(false);
        if (target) onSelectProject(target);
      }}
    />;
  } else if (connect) {
    body = <Connect providers={snapshot.providers} computer={away ? elsewhere?.name : undefined} {...providerActions} onContinue={() => setConnecting(false)} />;
  } else if (noProjects) {
    body = <View style={styles.centered}>
      {can('projects.create') ? <Button label="New project" primary onPress={onNewProject} /> : null}
    </View>;
  } else if (notesProject) {
    overlay = <ProjectNotes key={notesProject.id} project={notesProject} onSave={actions.saveNotes} error={error} onDismissError={actions.dismissError} />;
  } else if (artifactsProject) {
    overlay = <ArtifactsPage key={artifactsProject.id} project={artifactsProject} actions={actions} paused={settingsPaused}
      claude={snapshot.providers.some(provider => provider.id === 'claude' && provider.signedIn)}
      onOpen={onOpenArtifact} onNew={onNewArtifact}
      onDelete={onDeleteArtifact} />;
  } else if (showArchived) {
    overlay = <ArchivedPage
      channels={channels ?? snapshot.channels}
      projects={snapshot.projects}
      openProjectId={openProject?.id ?? null}
      paused={settingsPaused}
      onOpen={onOpenChannel}
      onUnarchive={can('dms.archive') ? onUnarchiveChat : undefined}
      onDelete={can('channels.remove') ? onDeleteChatPrompt : undefined}
    />;
  } else if (atHome || !channel) {
    overlay = <View style={styles.main}>
      <Board channels={snapshot.channels} projects={snapshot.projects} tasksById={tasksById} automations={automations} skills={skills} agents={snapshot.team.agents} providers={snapshot.providers}
        paused={settingsPaused} workers={settings.boardWorkers} onWorkers={onBoardWorkers} hours={settings.boardHours} onHours={onBoardHours} onOpen={onOpenChannel} onOpenTask={onOpenBoardTask}
        onNewChat={openProject && can('channels.create') ? onNewProjectChat : undefined} automationActions={can('automations.set') ? automationActions : undefined}
        onOpenSkill={canOpenSkill ? onOpenSkill : undefined} />
      {feedbackLink ? <View style={styles.boardFeedback}>{feedbackLink}</View> : null}
    </View>;
  }

  if (snapshot && !connect && !unlooked && !freshStage && !noProjects && wsChannel) {
    if (inChat || !frozenWorkspaceRef.current) {
      const panelTip = wsDm
        ? tip(panelOpen ? 'Hide chats' : 'Show chats', 'threads.toggle')
        : tip(panelOpen ? 'Hide members' : 'Show members', 'threads.toggle');
      const showPanel = panelOpen;
      const shownError = error ?? teamError;
      frozenWorkspaceRef.current = <>
        <View style={styles.chatColumn}>
          {wsDm ? <DmHeader channel={wsDm} fresh={dmFresh}
            providers={snapshot.providers} working={wsDm.working}
            panelOpen={panelOpen} panelTip={panelTip}
            loaded={loadedHere} onUnload={actions.unloadLocalNow}
            onPickModel={onPickModel} onWorkspace={can('dms.setWorkspace') ? onWorkspace : undefined}
            onEffort={can('dms.setEffort') ? onDmEffort : undefined} onCompact={can('channels.compact') ? onCompact : undefined}
            onNewChat={onSameModelChat} onTogglePanel={onTogglePanel} />
            : <ChannelHeader channel={wsChannel} panelOpen={panelOpen} panelTip={panelTip}
              loaded={loadedHere} onUnload={actions.unloadLocalNow}
              onTogglePanel={onTogglePanel} />}
          <View style={styles.chatArea}>
            <KeptChats live={liveChats} shell={shellRunner} channelId={wsChannel.id} working={wsChannel.working} limit={limit} agents={agents} messages={wsMessages} runs={wsRuns} tasks={wsTasks}
              landing={wsChannel.landing} providers={snapshot.providers} activity={wsActivity} userName={settings.userName} direct={!!wsDm} paused={settingsPaused} loading={loading}
              hasMoreEarlier={hasMoreEarlier} loadingEarlier={loadingEarlier} onLoadEarlier={onLoadEarlier}
              steps={stepsSource} onSend={send} onLand={can('channels.land') ? land : undefined} onOpenThreads={openThreads} onOpenAgent={openAgent} onOpenTask={openTask} onOpenFile={fileOpener} onOpenChat={onOpenChannel}
              automations={automations} onOpenAutomation={can('automations.set') ? setEditingAutomation : undefined}
              onOpenSkill={canOpenSkill ? onOpenSkill : undefined}
              queued={wsChannel.queued} sent={wsChannel.sent} read={wsChannel.read} onSendNow={wsChannel.sendNow ? sendNow : undefined} />
            <RunningCard channelId={wsChannel.id} direct={!!wsDm} working={wsChannel.working} paused={settingsPaused} runId={latestRun?.id ?? null} activity={wsActivity}
              tasks={wsTasks} agents={agents} providers={snapshot.providers} steps={stepsSource} browsers={channelBrowsers} computers={channelComputers}
              onOpenBrowser={onOpenBrowser} onOpenComputer={onOpenComputer} onOpenAgent={openAgent} onOpenTask={openTask} />
          </View>
          {/* Over the foot of the chat, above the composer: it comes and goes without moving either. */}
          {shownError ? <View style={styles.errorRow}><View style={styles.errorPlace} pointerEvents="box-none">
            <Text accessibilityRole="alert" style={styles.error} onPress={error ? actions.dismissError : actions.dismissTeamError}>{shownError}</Text>
          </View></View> : null}
          <Composer ref={composer} channelId={wsChannel.id} working={wsChannel.working || !!wsChannel.pausedUntil} agentName={dmName ?? undefined}
            sendWithEnter={settings.sendWithEnter} queueMessages={settings.queueMessages} autoFocus={!held && !settingsAt}
            savedWidth={settings.composerWidth} onSaveWidth={onSaveWidth}
            tips={composerTips} mentions={mentions} leadActions={leadActions} onEnsureLeadActions={can('providers.extensions') ? onEnsureLeadActions : undefined}
            connectors={leadProvider ? extensionsByProvider[leadProvider]?.connectors : undefined} goal={leadGoal} onFindFiles={can('files.find') ? onFindFiles : undefined}
            access={snapshot.team.access} onAccess={onAccess}
            onSend={send} onStop={stop} onHeld={setComposerHeld}
            queuedItems={pendingComposer.queued}
            onSendNow={wsChannel.sendNow ? sendNow : undefined}
            onEditQueued={editQueued} onCancelQueued={cancelQueued}
            above={composerAbove} suggestion={suggestedReply(wsChannel, settings.suggestReplies)} speech={speech} dictation={dictationControls}
            onPickFile={onPickFile} extraFolders={contextFolders}
            onAddFolder={can('channels.setFolder') ? onAddContextFolder : undefined}
            onRemoveFolder={can('channels.setFolder') ? onRemoveContextFolder : undefined}
            remote={away && !fullControl} disconnected={composerDisconnected} />
        </View>
        <ThreadsPanel open={showPanel} channelId={wsChannel.id} paused={settingsPaused} view={panelView} width={panelWidth} runs={wsRuns} agents={agents}
          direct={!!wsDm} home={panelHome} side={panelSide} providers={snapshot.providers} activity={wsActivity}
          working={wsChannel.working} steps={stepsSource}
          onView={setPanelView} onResize={setPanelWidth} onResizeEnd={onResizeEnd} onOpenFile={fileOpener} />
      </>;
    }
    // Always keep the exact same `<View style={styles.main}>` wrapper so toggling Board/Artifacts/Notes/Archived
    // never changes React tree depth or unmounts/remounts the live chat workspace.
    body = <View style={styles.main}>
      <FrozenWorkspace active={inChat}>{frozenWorkspaceRef.current}</FrozenWorkspace>
      {overlay}
    </View>;
  } else if (overlay) {
    body = <View style={styles.main}>{overlay}</View>;
  }

  const animateSettingsTransform = !reduceMotion && NATIVE_DRIVER;
  const settingsScale = animateSettingsTransform ? settingsProgress.interpolate({inputRange: [0, 1], outputRange: [0.988, 1]}) : 1;
  const settingsTranslateY = animateSettingsTransform ? settingsProgress.interpolate({inputRange: [0, 1], outputRange: [6, 0]}) : 0;
  const settingsAnimStyle = !animateSettingsTransform
    ? {opacity: settingsProgress}
    : {opacity: settingsProgress, transform: [{scale: settingsScale}, {translateY: settingsTranslateY}]};

  const crumbs = useMemo(() => (settingsAt ? ['Settings'] : atHome ? ['Board'] : []), [settingsAt, atHome]);

  return <View style={styles.root}>
    <TitleBar crumbs={crumbs} notice={notice} onNotice={canRetryNotice && elsewhere ? elsewhere.resume : undefined}
      sidebarOpen={sidebarOpen}
      onToggleSidebar={navShown && !settingsAt ? onToggleSidebar : undefined}
      canBack={canBack} canForward={canForward}
      onBack={navShown ? onBack : undefined}
      onForward={navShown ? onForward : undefined}
      onSearch={navShown ? onSearch : undefined}
      searchTip={tip('Jump to a chat', 'channel.switch')} />
    {feedbackOpen ? <FeedbackDialog onSend={actions.sendFeedback} onClose={() => setFeedbackOpen(false)} /> : null}
    <View style={styles.body}>
      {(navShown || away) && sidebarOpen && <>
        <ProjectRail
          projects={projects}
          channels={channels ?? snapshot?.channels ?? EMPTY_CHANNELS}
          openProjectId={openProject?.id ?? null}
          homeOpen={atHome}
          homeTip={tip('Board', 'home.open')}
          paused={!!settingsAt}
          onHome={onHome}
          onSelect={onSelectProject}
          onCreate={navShown && can('projects.create') ? onNewProject : undefined}
          onEdit={can('projects.update') ? onEditProject : undefined}
          onMarkRead={can('channels.read') ? onMarkProjectRead : undefined}
          onRemove={can('projects.remove') ? onRemoveProject : undefined}
          onReorder={can('projects.reorder') ? actions.reorderProjects : undefined}
          onMenu={setRailMenuOpen}
        />
        <Sidebar
          project={openProject}
          channels={channels ?? snapshot?.channels ?? EMPTY_CHANNELS}
          dms={dms}
          currentId={noChat ? null : channelId}
          notesOpen={!!notesProject}
          onNotes={can('projects.update') ? onNotes : undefined}
          artifactsOpen={!!artifactsProject}
          onArtifacts={can('artifacts.list') ? onArtifacts : undefined}
          archivedOpen={showArchived || !!(channel?.archived && !noChat)}
          onArchived={onArchived}
          onArchiveAll={can('dms.archive') && allChats.length ? onArchiveAll : undefined}
          width={settings.sidebarWidth ?? SIDEBAR_WIDTH}
          providers={snapshot?.providers ?? EMPTY_PROVIDERS}
          userName={settings.userName}
          newChatTip={tip('New chat', 'channel.new')}
          settingsTip={tip('Settings', 'settings.open')}
          settingsOpen={!!settingsAt}
          update={update}
          onUpdate={hasSettings && !away ? onOpenUpdates : undefined}
          onResizeEnd={onSidebarWidth}
          onOpen={onOpenChannel}
          onOpenDm={onOpenDm}
          onDmSettings={onDmSettings}
          onReorderDms={can('settings.set') ? onReorderDms : undefined}
          onNewChat={openProject && can('channels.create') ? onNewProjectChat : undefined}
          onRename={can('channels.rename') ? onRenameChat : undefined}
          onMarkRead={onMarkRead}
          onArchive={can('dms.archive') ? onArchiveChat : undefined}
          onDelete={can('channels.remove') ? onDeleteChatPrompt : undefined}
          onEditProject={can('projects.update') ? onEditProject : undefined}
          onMarkProjectRead={can('channels.read') ? onMarkProjectRead : undefined}
          onRemoveProject={can('projects.remove') ? onRemoveProject : undefined}
          onAskLimits={can('providers.limits') ? actions.askLimits : undefined}
          onOpenProvider={onOpenProvider}
          onProfile={can('settings.set') ? onEditProfile : undefined}
          onSettings={hasSettings ? onToggleSettings : undefined}
          onMenu={setMenuOpen}
          environments={sidebarEnvironments}
          arriving={listsArriving}
          loading={away && (!snapshot || unlooked)}
        />
      </>}
      <Animated.View style={[styles.main, arrivingStyle, dimmed && styles.dimmed]}>{body}</Animated.View>
      {snapshot && settingsShown ? (
        <Animated.View pointerEvents={settingsOpen ? 'auto' : 'none'}
          accessibilityElementsHidden={!settingsOpen}
          importantForAccessibility={settingsOpen ? 'auto' : 'no-hide-descendants'}
          style={[styles.settingsOverlay, {backgroundColor: colors.bg}, settingsAnimStyle]}>
          <SettingsPage
            section={settingsAt ?? lastSection.current}
            onSection={setSettingsAt}
            provider={settingsAt ? providerAt : lastProvider.current}
            onProvider={setProviderAt}
            extensions={extensions}
            approvals={actions}
            local={local}
            remote={away && !awayServer ? undefined : remoteControl}
            awayName={away ? elsewhere?.name : undefined}
            awayUpdates={awayUpdates}
            serverUpdates={away && awayServer ? elsewhere?.serverUpdate : undefined}
            extensionsByProvider={extensionsByProvider}
            skills={skills}
            automations={automations}
            onOpenSkill={canOpenSkill ? onOpenSkill : undefined}
            onRemoveSkill={canRemoveSkill ? actions.removeSkill : undefined}
            onAskLimits={actions.askLimits}
            onOpenSkillFile={onOpenSkillFile}
            settings={settings}
            error={settingsError}
            providerList={snapshot.providers}
            version={snapshot.version}
            dataPath={snapshot.data}
            readLogs={away ? undefined : actions.readLogs}
            working={anyWorking}
            recording={recording}
            onRecord={onRecord}
            onSet={onSetSettings}
            browser={snapshot.browser}
            onDownloadBrowser={actions.downloadBrowser}
            providers={providerActions}
            onEditProfile={onEditProfile}
            active={settingsOpen}
            onClose={onCloseSettings}
          />
        </Animated.View>
      ) : null}
    </View>

    {dialog?.kind === 'newProject' && <ProjectDialog home={homePath} browse={can('browse') ? actions.browse : undefined}
      readPicture={can('projects.readPicture') ? actions.readProjectPicture : undefined} onClose={close}
      onSubmit={draft => { void actions.createProject(draft); }} />}
    {dialog?.kind === 'editProject' && <ProjectDialog project={dialog.project} home={homePath} browse={can('browse') ? actions.browse : undefined}
      readPicture={can('projects.readPicture') ? actions.readProjectPicture : undefined} onClose={close}
      onSubmit={draft => actions.updateProject(dialog.project.id, draft)} />}
    {dialog?.kind === 'removeProject' && <ConfirmDialog title={`Remove ${dialog.project.name}?`} confirm="Remove" onClose={close}
      body="Its chats go with it. Nothing in its folders is touched." onConfirm={() => actions.removeProject(dialog.project.id)} />}
    {dialog?.kind === 'renameChat' && <PromptDialog title="Rename chat" initial={dialog.channel.name} confirm="Rename" onClose={close}
      onSubmit={name => actions.renameChannel(dialog.channel.id, name)} />}
    {dialog?.kind === 'deleteChat' && (() => {
      const autoCount = automations.filter(a => a.channelId === dialog.channel.id).length;
      const body = autoCount === 0
        ? 'Its messages go with it. Nothing in its folder is touched.'
        : autoCount === 1
          ? 'Its messages and its automation go with it. Nothing in its folder is touched.'
          : `Its messages and its ${autoCount} automations go with it. Nothing in its folder is touched.`;
      return <ConfirmDialog title={`Delete ${dialog.channel.name}?`} confirm="Delete" onClose={close} body={body}
        onConfirm={() => onDeleteChatConfirm(dialog.channel)} />;
    })()}
    {dialog?.kind === 'profile' && <PromptDialog title="Your name" initial={settings.userName} placeholder="Your name" confirm="Save" allowEmpty onClose={close}
      onSubmit={userName => actions.setSettings({userName})} />}
    {dialog?.kind === 'jump' && snapshot && <Jump channels={channels ?? snapshot.channels} projects={snapshot.projects} providers={snapshot.providers} onOpen={onOpenChannel} onClose={close} />}
    {dialog?.kind === 'browse' && <FolderBrowser start={dialog.start} files={dialog.files} browse={actions.browse} onChoose={dialog.choose} onClose={close} />}
    {dialog?.kind === 'addEnvironment' && environments && <AddEnvironmentDialog onAdd={environments.add} onAddServer={environments.addServer} resolveHost={environments.resolveHost} browse={environments.browse} onClose={close} />}
    {dialog?.kind === 'renameEnvironment' && environments && <PromptDialog title="Rename environment" initial={dialog.environment.name} confirm="Rename" onClose={close}
      onSubmit={name => environments.rename(dialog.environment.id, name)} />}
    {dialog?.kind === 'archiveAll' && <ConfirmDialog title={dialog.ids.length === 1 ? 'Archive 1 chat?' : `Archive all ${dialog.ids.length} chats?`} confirm="Archive" onClose={close}
      body="Chats that are working, waiting for you or have an automation stay." onConfirm={() => onArchiveAllConfirm(dialog.ids)} />}
    {dialog?.kind === 'deleteArtifact' && <ConfirmDialog title={`Delete ${dialog.artifact.title}?`} confirm="Delete" onClose={close}
      body="This cannot be undone." onConfirm={() => { actions.removeArtifact(dialog.artifact.projectId, dialog.artifact.id).catch(() => undefined); }} />}
    {dialog?.kind === 'removeEnvironment' && environments && <ConfirmDialog title={`Remove ${dialog.environment.name}?`} confirm="Remove" onClose={close}
      body={environments.list.find(item => item.id === dialog.environment.id)?.ssh
        ? 'This computer forgets it. Umbratic, its teams and messages stay on the server.'
        : 'This computer forgets the pairing. To use it again, pair it again.'} onConfirm={() => environments.remove(dialog.environment.id)} />}
    {editingAutomation ? <AutomationDialog automation={editingAutomation} providers={snapshot?.providers ?? []} skills={skills}
      onOpenSkill={canOpenSkill ? onOpenSkill : undefined}
      onClose={() => setEditingAutomation(null)}
      onSave={change => actions.setAutomation(editingAutomation.id, change)} /> : null}
    {openSkillName ? <SkillDialog name={openSkillName} load={actions.getSkill}
      onSave={canEditSkill ? actions.saveSkill : undefined}
      onRemove={canRemoveSkill ? actions.removeSkill : undefined}
      onClose={() => setOpenSkillName(null)} /> : null}
    {(skillFile || fileRef) && <FileViewer channelId={fileRef?.channelId ?? channelId ?? ''} reference={skillFile?.path ?? fileRef!.path} directFile={skillFile ?? undefined} link={skillFile ? fileLink : undefined} from={skillFile ? fileFrom : undefined}
      load={actions.readFile} loadPage={actions.readPage} loadPart={actions.readPart} here={!away} onOpenFile={fileOpener} onClose={closeViewer} />}
    {openBrowser && <BrowserViewer session={liveBrowser ?? openBrowser} live={!!liveBrowser} paused={settingsPaused}
      watch={actions.watchBrowser} listen={actions.onBrowserFrame} onShown={actions.shownBrowserFrame} onClose={closeBrowser} />}
    {openComputer && <ComputerViewer session={liveComputer ?? openComputer} live={!!liveComputer} paused={settingsPaused}
      watch={actions.watchComputer} listen={actions.onComputerFrame} onShown={actions.shownComputerFrame} onClose={closeComputer} />}
  </View>;
}

// A browser that can keeps what is out of sight laid out and does not style it again; elsewhere it is taken out.
const contained = web && !!(globalThis as {CSS?: {supports(name: string, value: string): boolean}}).CSS?.supports('content-visibility', 'hidden');

const useStyles = themed(colors => StyleSheet.create({
  root: {flex: 1, backgroundColor: colors.bg},
  body: {flex: 1, flexDirection: 'row', overflow: 'hidden'},
  main: {flex: 1, minWidth: 0},
  grow: {flex: 1},
  boardFeedback: {position: 'absolute', right: 16, bottom: 14},
  settingsOverlay: {...StyleSheet.absoluteFillObject, zIndex: 2},
  workspace: {flex: 1, flexDirection: 'row', minWidth: 0},
  workspaceAway: {...StyleSheet.absoluteFillObject, zIndex: 0, ...(contained ? {contentVisibility: 'hidden'} as ViewStyle : {display: 'none'})},
  chatColumn: {flex: 1, minWidth: 0, backgroundColor: colors.bg},
  chatArea: {flex: 1, minWidth: 0},
  centered: {flex: 1, alignItems: 'center', justifyContent: 'center', padding: 24, gap: 8},
  // Why the engine did not start, in the host's words: small, and no wider than a paragraph.
  detail: {maxWidth: 520, fontSize: 12, lineHeight: 17, color: colors.muted, textAlign: 'center'},
  spinnerWrap: {alignItems: 'center', gap: 12},
  spinner: {width: SPINNER_SIZE, height: SPINNER_SIZE, alignItems: 'center', justifyContent: 'center'},
  dimmed: {opacity: 0.72},
  actionRow: {flexDirection: 'row', alignItems: 'center', gap: 8, marginTop: 4},
  quiet: {fontSize: 15, color: colors.muted, textAlign: 'center'},
  errorRow: {height: 0, zIndex: 1},
  errorPlace: {position: 'absolute', left: 16, right: 16, bottom: 8, alignItems: 'center'},
  error: {fontSize: 12.5, color: colors.danger, backgroundColor: colors.dangerTint, borderRadius: 8, paddingHorizontal: 10, paddingVertical: 5, overflow: 'hidden'},
}));
