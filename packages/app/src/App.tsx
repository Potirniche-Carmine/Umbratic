import React, {memo, useCallback, useEffect, useMemo, useRef, useState} from 'react';
import {Animated, PanResponder, StyleSheet, Text, View} from 'react-native';
import Svg, {Circle} from 'react-native-svg';
import {dot, inFolderOrder, nextWaiting, outstanding, summary} from './attention';
import {Chat} from './Chat';
import {Composer, type ComposerHandle} from './Composer';
import {Connect} from './Connect';
import {Button, Hoverable} from './controls';
import {ConfirmDialog, PromptDialog} from './Dialog';
import {pressEscape, useEscapeActive} from './escape';
import {FileViewer} from './FileViewer';
import {FolderBrowser, relativePath} from './FolderBrowser';
import {Home} from './Home';
import {cursorStyle, hoverProps, keyProps, lockDragCursor, setKeepAwake, useHoverCursor, windowReady} from './host';
import {Icon} from './Icon';
import {Jump} from './Jump';
import {appleKeys, configureShortcuts, listenShortcuts} from './keys';
import {measure} from './Menu';
import {DURATION, EASE_OUT, NATIVE_DRIVER, Spin, useReducedMotion} from './motion';
import {Portal, PortalHost} from './Portal';
import type {Activity, ContextUsage, Extensions, FileView, Folder, ImageAttachment, LandingAction, Message, Provider, ProviderId, Settings, TeamChoice, Workstream} from './protocol';
import {groupRuns, subAgents, type Run} from './runs';
import {Rail} from './Rail';
import {SettingsPage, type Recording, type SettingsSection} from './SettingsPage';
import {showContextRing} from './settings';
import {activeChords, bindingError, rebind, shortcutAction, withShortcut, worksWhileTyping, type ShortcutEvent} from './shortcuts';
import {Sidebar, SIDEBAR_WIDTH, StatusDot} from './Sidebar';
import {applyDropToSplit, clampSplitRatio, closeSplitPane, DEFAULT_SPLIT_RATIO, dropSideForPoint, pickSplitTarget, type Pane, type SplitRect, type SplitSide} from './split';
import {ThemeProvider, themed, useTheme} from './theme';
import {DEFAULT_PANEL_WIDTH, ThreadsPanel, type PanelView} from './ThreadsPanel';
import {subagentsAtWork, teamMode} from './team';
import {TitleBar} from './TitleBar';
import {updates, useUpdateNotice} from './updateHost';
import {DEFAULT_SETTINGS, useEngine, type Actions, type EngineProps} from './useEngine';
import type {StepsSource} from './Work';

type DialogState =
  | {kind: 'newWorkstream'; split?: boolean}
  | {kind: 'renameWorkstream' | 'removeWorkstream'; workstream: Workstream}
  | {kind: 'renameFolder' | 'removeFolder'; folder: Folder}
  | {kind: 'profile'}
  | {kind: 'jump'}
  | {kind: 'browse'; files?: boolean; start?: string; choose: (path: string) => void};

/** What every screen keeps whatever the engine says: open Settings from anywhere, or at its Keyboard section. */
const ALWAYS = ['settings.open', 'shortcuts.open'];
/** Going somewhere else: from a folder, from Home and from Settings alike. */
const MOVE = ['home.open', 'workstream.switch', 'waiting.next', 'waiting.previous'];
/** What works on Home too, where no folder is open. */
const OUTSIDE = [...ALWAYS, ...MOVE, 'folder.add'];

const SPINNER_SIZE = 24;
const SPINNER_STROKE = 2.25;
const SPINNER_RADIUS = (SPINNER_SIZE - SPINNER_STROKE) / 2;
const SPINNER_AROUND = 2 * Math.PI * SPINNER_RADIUS;
const EMPTY_MESSAGES: Message[] = [];
const EMPTY_ACTIVITY: Record<string, Activity> = {};

function Centered({children}: {children: string}) {
  const styles = useStyles();
  return <View style={styles.centered}><Text style={styles.quiet}>{children}</Text></View>;
}

/** Shown while the window waits for the local engine's first snapshot: a clean arc spinner with no text clutter. */
function LoadingSpinner({label}: {label: string}) {
  const {colors} = useTheme(); const styles = useStyles();
  const opacity = useRef(new Animated.Value(0)).current;
  useEffect(() => {
    const fade = Animated.timing(opacity, {toValue: 1, duration: 160, easing: EASE_OUT, useNativeDriver: NATIVE_DRIVER});
    fade.start();
    return () => fade.stop();
  }, [opacity]);
  return <View style={styles.centered} accessibilityRole="progressbar" accessibilityLabel={label}>
    <Animated.View style={{opacity}}>
      <Spin active style={styles.spinner}>
        <Svg width={SPINNER_SIZE} height={SPINNER_SIZE}>
          <Circle cx={SPINNER_SIZE / 2} cy={SPINNER_SIZE / 2} r={SPINNER_RADIUS} stroke={colors.hairline} strokeWidth={SPINNER_STROKE} fill="none" />
          <Circle cx={SPINNER_SIZE / 2} cy={SPINNER_SIZE / 2} r={SPINNER_RADIUS} stroke={colors.secondary} strokeWidth={SPINNER_STROKE}
            fill="none" strokeLinecap="round" strokeDasharray={`${SPINNER_AROUND * 0.28} ${SPINNER_AROUND}`} />
        </Svg>
      </Spin>
    </Animated.View>
  </View>;
}

/** Draggable divider between two split chat panes; double-click resets to 50/50. */
const SplitDivider = memo(function SplitDivider({ratio, containerWidthRef, onChange}: {
  ratio: number; containerWidthRef: React.RefObject<number>; onChange: (next: number) => void;
}) {
  const {colors} = useTheme(); const styles = useStyles();
  const [hovered, setHovered] = useState(false);
  const [dragging, setDragging] = useState(false);
  const ratioRef = useRef(ratio);
  ratioRef.current = ratio;
  const startRatio = useRef(ratio);
  const clickedAt = useRef(0);
  const onChangeRef = useRef(onChange);
  onChangeRef.current = onChange;
  useHoverCursor('col-resize', hovered);
  useEffect(() => () => lockDragCursor(null), []);

  const pan = useMemo(() => PanResponder.create({
    onStartShouldSetPanResponder: () => true,
    onMoveShouldSetPanResponder: () => true,
    onPanResponderTerminationRequest: () => false,
    onPanResponderGrant: () => {
      startRatio.current = ratioRef.current;
      setDragging(true);
      lockDragCursor('col-resize');
    },
    onPanResponderMove: (_, g) => {
      const width = containerWidthRef.current || 0;
      if (width <= 0) return;
      onChangeRef.current(clampSplitRatio(startRatio.current + g.dx / width));
    },
    onPanResponderRelease: (_, g) => {
      setDragging(false);
      lockDragCursor(null);
      if (Math.abs(g.dx) > 2) { clickedAt.current = 0; return; }
      const now = Date.now();
      if (now - clickedAt.current < 400) {
        clickedAt.current = 0;
        onChangeRef.current(DEFAULT_SPLIT_RATIO);
      } else {
        clickedAt.current = now;
      }
    },
    onPanResponderTerminate: () => {
      setDragging(false);
      lockDragCursor(null);
    },
  }), [containerWidthRef]);

  return <View style={[styles.splitDividerWrap, cursorStyle('col-resize')]} {...pan.panHandlers} {...hoverProps(setHovered)}
    accessibilityLabel="Resize split panes">
    <View style={[styles.splitDividerLine, (hovered || dragging) && {backgroundColor: colors.faint, width: 2}]} />
  </View>;
});

type ChatPaneProps = {
  pane: Pane;
  flex?: number;
  split: boolean;
  active: boolean;
  workstream: Workstream;
  folder: Folder | null;
  folderPrefix: string | null;
  messages: Message[];
  runs: Run[];
  loading: boolean;
  activity: Record<string, Activity>;
  steps: StepsSource;
  context: ContextUsage | null;
  providers: Provider[];
  settings: Settings;
  paused: boolean;
  autoFocus: boolean;
  tips: {send: string; stop: string; team: string};
  extensionsByProvider: Partial<Record<ProviderId, Extensions>>;
  error: string | null;
  teamError: string | null;
  composerRef: React.RefObject<ComposerHandle | null>;
  onActivate: (pane: Pane) => void;
  onClosePane: (pane: Pane) => void;
  onSend: (workstreamId: string, body: string, images?: ImageAttachment[]) => void;
  onStop: (workstreamId: string) => void;
  onLand: (workstreamId: string, action: LandingAction) => Promise<unknown>;
  onSetTeam: (workstreamId: string, team: TeamChoice) => void;
  onCompact: (workstreamId: string) => void;
  onNewSession: (workstreamId: string) => void;
  onOpenThreads: (pane: Pane, runId: string) => void;
  onOpenAgent: (pane: Pane, handle: string, runId?: string) => void;
  onOpenFile: (folderId: string, path: string, workstreamId?: string) => void;
  onReadImage: (path: string) => Promise<string>;
  onPickFile: (folderPath: string, insert: (relative: string) => void) => void;
  onPickFolder: (folderPath: string, insert: (relative: string) => void) => void;
  onEnsureLeadActions: (provider: ProviderId) => void;
  onSaveWidth: (width: number) => void;
  onTeamEditor: (pane: Pane, open: boolean) => void;
  onClearTeamError: () => void;
  onDismissError: () => void;
};

/** One chat + composer pane. In single view it renders with zero header chrome; in split view it adds a quiet header bar. */
const ChatPane = memo(function ChatPane({
  pane, flex = 1, split, active, workstream, folder, folderPrefix, messages, runs, loading, activity, steps, context,
  providers, settings, paused, autoFocus, tips, extensionsByProvider, error, teamError, composerRef,
  onActivate, onClosePane, onSend, onStop, onLand, onSetTeam, onCompact, onNewSession,
  onOpenThreads, onOpenAgent, onOpenFile, onReadImage, onPickFile, onPickFolder,
  onEnsureLeadActions, onSaveWidth, onTeamEditor, onClearTeamError, onDismissError,
}: ChatPaneProps) {
  const {colors} = useTheme(); const styles = useStyles();
  const wsId = workstream.id;
  const folderId = folder?.id ?? workstream.folderId;
  const folderPath = folder?.path ?? null;
  const leadProvider = workstream.team.agents.find(agent => agent.role === 'lead')?.provider;
  const leadActions = leadProvider ? extensionsByProvider[leadProvider]?.skills : undefined;
  const direct = teamMode(workstream.team) === 'direct';
  const stateDot = dot(workstream);
  // The subagents at work, the same list for as long as they are the same ones: what each is doing changes all the time.
  const atWork = subagentsAtWork(activity, providers);
  const atWorkKey = atWork.map(item => `${item.handle} ${item.provider} ${item.name}`).join('\n');
  const mentions = useMemo(() => atWork, [atWorkKey]);

  const activate = useCallback(() => onActivate(pane), [onActivate, pane]);
  const closePane = useCallback(() => onClosePane(pane), [onClosePane, pane]);
  const send = useCallback((body: string, images?: ImageAttachment[]) => onSend(wsId, body, images), [onSend, wsId]);
  const stop = useCallback(() => onStop(wsId), [onStop, wsId]);
  const land = useCallback((action: LandingAction) => onLand(wsId, action), [onLand, wsId]);
  const setTeam = useCallback((team: TeamChoice) => onSetTeam(wsId, team), [onSetTeam, wsId]);
  const compact = useCallback(() => onCompact(wsId), [onCompact, wsId]);
  const newSession = useCallback(() => onNewSession(wsId), [onNewSession, wsId]);
  const openThreads = useCallback((runId: string) => onOpenThreads(pane, runId), [onOpenThreads, pane]);
  const openAgent = useCallback((handle: string, runId?: string) => onOpenAgent(pane, handle, runId), [onOpenAgent, pane]);
  const openFile = useCallback((path: string) => onOpenFile(folderId, path, wsId), [onOpenFile, folderId, wsId]);
  const pickFile = useCallback((insert: (relative: string) => void) => {
    if (folderPath) onPickFile(folderPath, insert);
  }, [folderPath, onPickFile]);
  const pickFolder = useCallback((insert: (relative: string) => void) => {
    if (folderPath) onPickFolder(folderPath, insert);
  }, [folderPath, onPickFolder]);
  const ensureLeadActions = useCallback(() => {
    if (leadProvider) onEnsureLeadActions(leadProvider);
  }, [leadProvider, onEnsureLeadActions]);
  const teamEditor = useCallback((open: boolean) => onTeamEditor(pane, open), [onTeamEditor, pane]);

  return <View style={[styles.chatPane, {flex}]}
    onStartShouldSetResponderCapture={() => { if (!active) onActivate(pane); return false; }}>
    {split ? <View style={[styles.paneHeader, active && styles.paneHeaderActive]}>
      <View style={styles.paneTitleWrap}>
        {folderPrefix ? <Text selectable={false} numberOfLines={1} style={styles.paneFolder}>{`${folderPrefix} / `}</Text> : null}
        <Text selectable={false} numberOfLines={1} style={[styles.paneTitle, active && styles.paneTitleActive]}>{workstream.name}</Text>
        {stateDot ? <StatusDot state={stateDot} size={7} /> : null}
      </View>
      <Hoverable accessibilityRole="button" accessibilityLabel={`Close ${workstream.name}`} onPress={closePane} hitSlop={4}
        style={({hovered, pressed}) => [styles.paneClose, hovered && {backgroundColor: colors.fill}, pressed && {opacity: 0.72}]}>
        {({hovered}) => <Icon name="close" color={hovered ? colors.text : colors.muted} size={13} stroke={1.8} />}
      </Hoverable>
    </View> : null}
    <Chat workstreamId={wsId} working={workstream.working} agents={workstream.team.agents} messages={messages} runs={runs}
      landing={workstream.landing} providers={providers} activity={activity} steps={steps} userName={settings.userName} direct={direct} paused={paused} loading={loading}
      onSend={send} onLand={land} onOpenThreads={openThreads} onOpenAgent={openAgent} onOpenFile={openFile} onReadImage={onReadImage} />
    {/* Over the foot of the chat, above the composer: it comes and goes without moving either. */}
    {active && error ? <View style={styles.errorRow}><View style={styles.errorPlace} pointerEvents="box-none">
      <Text accessibilityRole="alert" style={styles.error} onPress={onDismissError}>{error}</Text>
    </View></View> : null}
    <Composer ref={composerRef} key={wsId} workstream={workstream} context={context} providers={providers}
      sendWithEnter={settings.sendWithEnter} autoFocus={autoFocus}
      savedWidth={settings.composerWidth} onSaveWidth={onSaveWidth}
      tips={tips} mentions={mentions} leadActions={leadActions} onEnsureLeadActions={ensureLeadActions}
      onSend={send} onStop={stop} onSetTeam={setTeam} onTeamEditor={teamEditor} onFocus={activate}
      expert={settings.expert}
      teamError={active ? teamError : null} onClearTeamError={onClearTeamError}
      showContext={showContextRing(settings, workstream.team)} onCompact={compact} onNewSession={newSession}
      onPickFile={pickFile} onPickFolder={pickFolder} />
  </View>;
});

/**
 * The whole interface. The host hands it the engine's address and the key of this launch; everything else comes from the
 * engine. `settings` is false only in the website's demo, which has no Settings to open.
 */
export default function App(props: {engine?: EngineProps; settings?: boolean}) {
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
  if (!props.engine) {
    return <ThemeProvider theme={DEFAULT_SETTINGS.theme}><Frame>
      <TitleBar crumbs={[]} />
      <Centered>The Umbratic engine did not start.</Centered>
    </Frame></ThemeProvider>;
  }
  return <Main engine={props.engine} hasSettings={props.settings !== false} />;
}

/** The window's background, where Escape lands when nothing else has the focus, and the layer menus draw in. */
function Frame({children}: {children: React.ReactNode}) {
  const styles = useStyles();
  return <View style={styles.root} {...keyProps(['Escape'], () => pressEscape())}>
    <PortalHost>{children}</PortalHost>
  </View>;
}

function Main({engine, hasSettings}: {engine: EngineProps; hasSettings: boolean}) {
  const api = useEngine(engine);
  const theme = api.snapshot ? api.settings.theme : (engine.theme ?? api.settings.theme);
  return <ThemeProvider theme={theme} syncNative={!!api.snapshot || !!engine.theme}><Frame><Screens api={api} hasSettings={hasSettings} /></Frame></ThemeProvider>;
}

type NavEntry = {kind: 'home'} | {kind: 'workstream'; id: string};

/** Where the steps of one workstream's agents come from. */
function stepsOf(actions: Actions, workstreamId: string | undefined): StepsSource {
  return {
    load: (runId, handle, options) => actions.loadSteps(runId, handle, options, workstreamId),
    listen: actions.onStep,
    cached: (runId, handle) => actions.cachedSteps(runId, handle, workstreamId),
    cache: (runId, handle, steps, hasMore) => actions.cacheSteps(runId, handle, steps, hasMore, workstreamId),
    watch: target => actions.watchSteps(target, workstreamId),
  };
}
const MAX_NAV_HISTORY = 50;

function sameNav(a: NavEntry | undefined, b: NavEntry): boolean {
  if (!a || a.kind !== b.kind) return false;
  return a.kind === 'home' || (b.kind === 'workstream' && a.id === b.id);
}

function Screens({api, hasSettings}: {api: ReturnType<typeof useEngine>; hasSettings: boolean}) {
  const {colors} = useTheme(); const styles = useStyles();
  const {
    status, snapshot, home: homeChosen, workstream, secondaryWorkstream, liveContexts, folder,
    messagesById, loadingById, activityById, error, teamError, settings, settingsError, reloads, extensionsByProvider, actions,
  } = api;
  const [connecting, setConnecting] = useState(false);
  /** A folder's or a workstream's menu is open. */
  const [menuOpen, setMenuOpen] = useState(false);
  const [dialog, setDialog] = useState<DialogState | null>(null);
  const [sidebarOpen, setSidebarOpen] = useState(true);
  // The team sidebar stays open as a normal docked pane unless the person closes it themselves.
  const [panelOpen, setPanelOpen] = useState(true);
  const [activePane, setActivePane] = useState<Pane>('primary');
  const [splitRatio, setSplitRatio] = useState(DEFAULT_SPLIT_RATIO);
  const [dragState, setDragState] = useState<{workstream: Workstream; point: {x: number; y: number}; side: SplitSide | null} | null>(null);
  const [nav, setNav] = useState<{entries: NavEntry[]; index: number}>({entries: [], index: -1});
  const navSkipRef = useRef(false);
  const [panelWidth, setPanelWidth] = useState(() => settings.panelWidth ?? DEFAULT_PANEL_WIDTH);
  useEffect(() => {
    if (settings.panelWidth != null) setPanelWidth(settings.panelWidth);
  }, [settings.panelWidth]);
  const [panelView, setPanelView] = useState<PanelView>({kind: 'roster'});
  const [settingsAt, setSettingsAt] = useState<SettingsSection | null>(null);
  /** The CLI whose page is open in Settings › Connections. */
  const [providerAt, setProviderAt] = useState<ProviderId | null>(null);
  const [recording, setRecording] = useState<Recording | null>(null);
  const [teamOpenPanes, setTeamOpenPanes] = useState<{primary: boolean; secondary: boolean}>({primary: false, secondary: false});
  const [fileRef, setFileRef] = useState<{folderId: string; path: string; workstreamId?: string} | null>(null);
  const [skillFile, setSkillFile] = useState<FileView | null>(null);
  const primaryComposer = useRef<ComposerHandle>(null);
  const secondaryComposer = useRef<ComposerHandle>(null);
  const splitAreaRef = useRef<View>(null);
  const splitAreaWidthRef = useRef(0);
  const dragRectRef = useRef<SplitRect | null>(null);
  const dragMeasuringRef = useRef(false);
  const update = useUpdateNotice();
  const mac = appleKeys();
  const overrides = settings.shortcuts;
  const escapeActive = useEscapeActive();
  const reduceMotion = useReducedMotion();

  const isSplit = !!workstream && !!secondaryWorkstream;
  const effectiveActivePane: Pane = isSplit ? activePane : 'primary';
  useEffect(() => {
    if (!isSplit && activePane !== 'primary') setActivePane('primary');
  }, [isSplit, activePane]);

  const activeWorkstream = effectiveActivePane === 'secondary' && secondaryWorkstream ? secondaryWorkstream : workstream;
  const activeWorkstreamId = activeWorkstream?.id ?? null;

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
  // With no CLI signed in the Connect screen shows at once; having shown, it stays until Continue.
  useEffect(() => { if (snapshot && !signedIn) setConnecting(true); }, [snapshot, signedIn]);
  const connect = connecting || (!!snapshot && !signedIn);
  useEffect(() => { setPanelView({kind: 'roster'}); }, [activeWorkstreamId]);
  useEffect(() => { setFileRef(null); }, [folder?.id]);
  useEffect(() => { updates.setAutomatic(settings.checkUpdates); }, [settings.checkUpdates]);
  useEffect(() => { setKeepAwake(settings.keepAwake); }, [settings.keepAwake]);
  useEffect(() => { if (settingsAt !== 'keyboard') setRecording(null); }, [settingsAt]);

  const primaryMessages = workstream ? (messagesById[workstream.id] ?? EMPTY_MESSAGES) : EMPTY_MESSAGES;
  const secondaryMessages = secondaryWorkstream ? (messagesById[secondaryWorkstream.id] ?? EMPTY_MESSAGES) : EMPTY_MESSAGES;
  const primaryRuns = useMemo(() => groupRuns(primaryMessages), [primaryMessages]);
  const secondaryRuns = useMemo(() => groupRuns(secondaryMessages), [secondaryMessages]);
  const activeRuns = effectiveActivePane === 'secondary' && secondaryWorkstream ? secondaryRuns : primaryRuns;
  const activeActivity = activeWorkstreamId ? (activityById[activeWorkstreamId] ?? EMPTY_ACTIVITY) : EMPTY_ACTIVITY;

  // A workstream's steps, for its chat and for the panel beside it. A new source each time the workstream or reconnect
  // generation changes: an open log asks for its steps again.
  const primaryStepsId = workstream?.id;
  const secondaryStepsId = secondaryWorkstream?.id;
  const primarySteps = useMemo(() => stepsOf(actions, primaryStepsId), [actions, reloads, primaryStepsId]);
  const secondarySteps = useMemo(() => stepsOf(actions, secondaryStepsId), [actions, reloads, secondaryStepsId]);
  const stepsSource = effectiveActivePane === 'secondary' && secondaryWorkstream ? secondarySteps : primarySteps;

  const notice = status === 'reconnecting' ? 'Reconnecting…' : null;
  const close = useCallback(() => setDialog(null), []);
  const home = snapshot?.home;
  const browseFolders = useCallback(() => {
    setDialog({kind: 'browse', start: home, choose: path => actions.addFolder(path)});
  }, [home, actions]);
  const openSettings = useCallback((section: SettingsSection, provider: ProviderId | null = null) => {
    setDialog(null); setFileRef(null); setSkillFile(null); setProviderAt(provider); setSettingsAt(section);
  }, []);
  const onCloseSettings = useCallback(() => { setRecording(null); setSettingsAt(null); }, []);
  const openThreads = useCallback((pane: Pane, runId: string) => {
    setActivePane(pane);
    setPanelView({kind: 'threads', runId});
    setPanelOpen(true);
  }, []);
  const openAgent = useCallback((pane: Pane, handle: string, runId?: string) => {
    setActivePane(pane);
    setPanelView({kind: 'agent', handle, runId});
    setPanelOpen(true);
  }, []);
  const openFile = useCallback((targetFolderId: string, path: string, workstreamId?: string) => {
    setSkillFile(null);
    setFileRef({folderId: targetFolderId, path, workstreamId});
  }, []);
  const openActiveFile = useCallback((path: string) => {
    const targetFolderId = activeWorkstream?.folderId ?? folder?.id ?? '';
    if (!targetFolderId) return;
    setSkillFile(null);
    setFileRef({folderId: targetFolderId, path, workstreamId: activeWorkstream?.id});
  }, [activeWorkstream?.folderId, activeWorkstream?.id, folder?.id]);
  const onOpenSkillFile = useCallback((file: FileView) => { setFileRef(null); setSkillFile(file); }, []);
  const closeViewer = useCallback(() => { setFileRef(null); setSkillFile(null); }, []);

  const atHome = !!snapshot && !connect && (homeChosen || !folder);
  const inMain = !!snapshot && !connect && !atHome;
  const hasSnapshot = !!snapshot;
  const allWorkstreams = snapshot?.workstreams;
  const folderId = folder?.id ?? null;
  const workstreamId = workstream?.id ?? null;
  const secondaryId = secondaryWorkstream?.id ?? null;
  const folderWorkstreams = useMemo(
    () => (allWorkstreams && folderId ? allWorkstreams.filter(item => item.folderId === folderId) : []),
    [allWorkstreams, folderId],
  );
  const foldersById = useMemo(() => {
    const map = new Map<string, Folder>();
    if (snapshot?.folders) for (const item of snapshot.folders) map.set(item.id, item);
    return map;
  }, [snapshot?.folders]);

  // Track visited Home/workstream destinations for Back / Forward toolbar navigation and prune removed workstreams.
  useEffect(() => {
    if (!allWorkstreams || connect) return;
    const liveIds = new Set(allWorkstreams.map(item => item.id));
    setNav(state => {
      const pruned: NavEntry[] = [];
      let nextIndex = -1;
      for (let i = 0; i < state.entries.length; i++) {
        const entry = state.entries[i];
        if (entry.kind === 'workstream' && !liveIds.has(entry.id)) continue;
        if (!sameNav(pruned[pruned.length - 1], entry)) {
          pruned.push(entry);
        }
        if (i <= state.index) nextIndex = pruned.length - 1;
      }
      if (pruned.length === state.entries.length && nextIndex === state.index) return state;
      return {entries: pruned, index: Math.max(-1, Math.min(pruned.length - 1, nextIndex))};
    });
  }, [allWorkstreams, connect]);

  useEffect(() => {
    if (!hasSnapshot || connect) return;
    const entry: NavEntry | null = atHome ? {kind: 'home'} : workstreamId ? {kind: 'workstream', id: workstreamId} : null;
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
  }, [hasSnapshot, connect, atHome, workstreamId]);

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
    if (target.kind === 'home') actions.goHome();
    else actions.open(target.id);
  }, [onCloseSettings, actions]);
  const onBack = useCallback(() => navigateHistory(-1), [navigateHistory]);
  const onForward = useCallback(() => navigateHistory(1), [navigateHistory]);
  const onSearch = useCallback(() => { onCloseSettings(); setDialog({kind: 'jump'}); }, [onCloseSettings]);
  const onToggleSidebar = useCallback(() => setSidebarOpen(open => !open), []);
  const onTogglePanel = useCallback(() => setPanelOpen(open => !open), []);

  const onCloseSplitPane = useCallback((pane: Pane) => {
    const next = closeSplitPane(workstreamId, secondaryId, pane);
    actions.setSplit(next.primaryId, null);
    setActivePane('primary');
  }, [workstreamId, secondaryId, actions]);

  const onToggleSplit = useCallback(() => {
    if (!snapshot || !workstreamId) return;
    if (secondaryId) {
      const next = closeSplitPane(workstreamId, secondaryId, effectiveActivePane === 'secondary' ? 'primary' : 'secondary');
      actions.setSplit(next.primaryId, null);
      setActivePane('primary');
      return;
    }
    const target = pickSplitTarget(snapshot.workstreams, workstreamId, folderId);
    if (target) {
      actions.openSecondary(target);
      setActivePane('secondary');
    } else if (folder) {
      setDialog({kind: 'newWorkstream', split: true});
    }
  }, [snapshot, workstreamId, secondaryId, effectiveActivePane, folderId, folder, actions]);

  const onOpenSide = useCallback((id: string) => {
    if (!workstreamId || id === workstreamId) return;
    onCloseSettings();
    actions.openSecondary(id);
    setActivePane('secondary');
  }, [workstreamId, onCloseSettings, actions]);

  const onDragMove = useCallback((dragged: Workstream, point: {x: number; y: number}) => {
    if (!dragRectRef.current && !dragMeasuringRef.current) {
      dragMeasuringRef.current = true;
      measure(splitAreaRef).then(rect => {
        dragMeasuringRef.current = false;
        if (rect.width > 0 && rect.height > 0) {
          dragRectRef.current = rect;
          setDragState(prev => (prev ? {...prev, side: dropSideForPoint(prev.point.x, prev.point.y, rect)} : prev));
        }
      });
    }
    const side = dropSideForPoint(point.x, point.y, dragRectRef.current);
    setDragState({workstream: dragged, point, side});
  }, []);

  const onDragEnd = useCallback((dragged: Workstream, point: {x: number; y: number} | null) => {
    const rect = dragRectRef.current;
    dragRectRef.current = null;
    dragMeasuringRef.current = false;
    setDragState(null);
    if (!point) return;
    const side = dropSideForPoint(point.x, point.y, rect);
    if (!side) return;
    const result = applyDropToSplit(workstreamId, secondaryId, dragged.id, side);
    actions.setSplit(result.primaryId, result.secondaryId);
    setActivePane(result.activePane);
  }, [workstreamId, secondaryId, actions]);

  const onOpenWorkstream = useCallback((id: string) => {
    onCloseSettings();
    if (isSplit) {
      if (id === workstreamId) { setActivePane('primary'); return; }
      if (id === secondaryId) { setActivePane('secondary'); return; }
      if (effectiveActivePane === 'secondary') {
        actions.openSecondary(id);
        return;
      }
    }
    actions.open(id);
  }, [onCloseSettings, isSplit, workstreamId, secondaryId, effectiveActivePane, actions]);

  // What the shortcuts do. Read through a ref, so the host's listener is set once and always sees the latest state.
  const run = (event: ShortcutEvent) => {
    if (recording) { record(event.chord); return; }
    if (event.chord === 'Escape') { pressEscape(); return; }
    const action = shortcutAction(event, overrides);
    if (!action) return;
    if (!hasSettings && ALWAYS.includes(action.id)) return;
    if (action.id === 'settings.open') { openSettings(settingsAt ?? 'general', settingsAt ? providerAt : null); return; }
    if (action.id === 'shortcuts.open') { openSettings('keyboard'); return; }
    if (!atHome && !inMain) return;
    switch (action.id) {
      case 'home.open': onCloseSettings(); actions.goHome(); return;
      case 'workstream.switch': setDialog({kind: 'jump'}); return;
      case 'waiting.next': case 'waiting.previous': {
        const target = nextWaiting(inFolderOrder(snapshot.folders, snapshot.workstreams), atHome ? null : activeWorkstream?.id ?? null,
          action.id === 'waiting.next' ? 1 : -1);
        if (target) { onCloseSettings(); onOpenWorkstream(target.id); }
        return;
      }
    }
    if (settingsAt) return;
    if (action.id === 'folder.add') { if (atHome || inMain) browseFolders(); return; }
    if (!inMain) return;
    const activeComposer = effectiveActivePane === 'secondary' && secondaryWorkstream ? secondaryComposer : primaryComposer;
    switch (action.id) {
      case 'workstream.new': setDialog({kind: 'newWorkstream'}); break;
      case 'workstream.jump': {
        const target = folderWorkstreams[action.index ?? 0];
        if (target) onOpenWorkstream(target.id);
        break;
      }
      case 'workstream.remove': if (activeWorkstream) setDialog({kind: 'removeWorkstream', workstream: activeWorkstream}); break;
      case 'chat.split': onToggleSplit(); break;
      case 'threads.toggle': {
        if (panelOpen && panelView.kind !== 'roster') { setPanelView({kind: 'roster'}); break; }
        const latest = [...activeRuns].reverse().find(item => subAgents(item).length > 0);
        if (latest && (!panelOpen || panelView.kind === 'roster')) {
          openThreads(effectiveActivePane, latest.id);
        } else {
          setPanelOpen(open => !open);
        }
        break;
      }
      case 'team.edit': activeComposer.current?.toggleTeam(); break;
      case 'composer.focus': activeComposer.current?.focus(); break;
      case 'run.stop': if (activeWorkstream?.working) actions.stop(activeWorkstream.id); break;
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
  const teamOpen = teamOpenPanes.primary || teamOpenPanes.secondary;
  const held = !!dialog || menuOpen || teamOpen || !!fileRef || !!skillFile;
  const wanted = useMemo(() => {
    const base = held ? activeChords(overrides, ALWAYS)
      : settingsAt ? activeChords(overrides, [...ALWAYS, ...MOVE])
        : inMain ? activeChords(overrides) : activeChords(overrides, atHome ? OUTSIDE : ALWAYS);
    return escapeActive ? [...base, 'Escape'] : base;
  }, [held, settingsAt, inMain, atHome, overrides, escapeActive]);
  useEffect(() => {
    // Every chord here holds ⌘/Ctrl or ⌥/Alt; those that type no character also work from a text field.
    configureShortcuts(recording ? [] : wanted, !!recording, recording ? [] : wanted.filter(worksWhileTyping));
  }, [wanted, recording]);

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
  const onTeamEditor = useCallback((pane: Pane, open: boolean) => {
    setTeamOpenPanes(prev => (prev[pane] === open ? prev : {...prev, [pane]: open}));
  }, []);
  const onSaveWidth = useCallback((composerWidth: number) => actions.setSettings({composerWidth}), [actions]);
  const onSendInPane = useCallback((wsId: string, body: string, images?: ImageAttachment[]) => actions.send(body, images, wsId), [actions]);
  const onStopInPane = useCallback((wsId: string) => actions.stop(wsId), [actions]);
  const onLandInPane = useCallback((wsId: string, action: LandingAction) => actions.land(wsId, action), [actions]);
  const onSetTeamInPane = useCallback((wsId: string, team: TeamChoice) => actions.setTeam(wsId, team), [actions]);
  const onCompactInPane = useCallback((wsId: string) => actions.compactSession(wsId), [actions]);
  const onNewSessionInPane = useCallback((wsId: string) => actions.newSession(wsId), [actions]);
  const onOpenProvider = useCallback((id: ProviderId) => { if (hasSettings) openSettings('connections', id); }, [hasSettings, openSettings]);
  const onPickFileInFolder = useCallback((targetPath: string, insert: (relative: string) => void) => {
    setDialog({kind: 'browse', files: true, start: targetPath, choose: path => insert(relativePath(targetPath, path))});
  }, []);
  const onPickFolderInFolder = useCallback((targetPath: string, insert: (relative: string) => void) => {
    setDialog({kind: 'browse', files: false, start: targetPath, choose: path => insert(relativePath(targetPath, path))});
  }, []);
  const onResizeEnd = useCallback((nextWidth: number) => actions.setSettings({panelWidth: nextWidth}), [actions]);
  const onEditProfile = useCallback(() => setDialog({kind: 'profile'}), []);
  const onClosePanel = useCallback(() => setPanelOpen(false), []);
  const onOpenUpdates = useCallback(() => openSettings('updates'), [openSettings]);
  const onRecord = useCallback((id: string | null) => setRecording(id ? {id, refusal: null} : null), []);
  const composerTips = useMemo(() => ({
    send: `Send (${settings.sendWithEnter ? (mac ? '↩' : 'Enter') : (mac ? '⌘↩' : 'Ctrl+Enter')})`,
    stop: withShortcut('Stop the team', 'run.stop', overrides, mac),
    team: withShortcut('Edit team', 'team.edit', overrides, mac),
  }), [settings.sendWithEnter, overrides, mac]);
  const extensionsByProviderRef = useRef(extensionsByProvider);
  extensionsByProviderRef.current = extensionsByProvider;
  const onEnsureLeadActions = useCallback((provider: ProviderId) => {
    if (!extensionsByProviderRef.current[provider]) {
      actions.extensions(provider).catch(() => undefined);
    }
  }, [actions]);
  const anyWorking = useMemo(() => !!allWorkstreams?.some(item => item.working), [allWorkstreams]);
  const homeDot = useMemo(() => summary(allWorkstreams ?? []), [allWorkstreams]);
  const homeCount = useMemo(() => (allWorkstreams ?? []).filter(outstanding).length, [allWorkstreams]);
  const onOpenFolder = useCallback((id: string) => { onCloseSettings(); actions.openFolder(id); }, [onCloseSettings, actions]);
  const onHome = useCallback(() => { onCloseSettings(); actions.goHome(); }, [onCloseSettings, actions]);
  const onToggleSettings = useCallback(() => (settingsAt ? onCloseSettings() : openSettings('general')), [settingsAt, onCloseSettings, openSettings]);
  const onRenameFolder = useCallback((item: Folder) => setDialog({kind: 'renameFolder', folder: item}), []);
  const onRemoveFolder = useCallback((item: Folder) => setDialog({kind: 'removeFolder', folder: item}), []);
  const onMarkAllRead = useCallback((list: Workstream[]) => list.forEach(item => actions.markRead(item.id)), [actions]);
  const onNewWorkstream = useCallback(() => setDialog({kind: 'newWorkstream'}), []);
  const onRenameWorkstream = useCallback((item: Workstream) => setDialog({kind: 'renameWorkstream', workstream: item}), []);
  const onRemoveWorkstream = useCallback((item: Workstream) => setDialog({kind: 'removeWorkstream', workstream: item}), []);
  const onMarkRead = useCallback((item: Workstream) => actions.markRead(item.id), [actions]);
  const onSidebarWidth = useCallback((sidebarWidth: number) => actions.setSettings({sidebarWidth}), [actions]);
  const onRenameOpenFolder = useCallback(() => { if (folder) setDialog({kind: 'renameFolder', folder}); }, [folder]);
  const onSplitAreaLayout = useCallback((event: {nativeEvent: {layout: {width: number}}}) => {
    splitAreaWidthRef.current = event.nativeEvent.layout.width;
  }, []);

  let body: React.ReactNode;
  if (!snapshot) body = <LoadingSpinner label={status === 'reconnecting' ? 'Reconnecting' : 'Loading'} />;
  else if (connect) {
    body = <Connect providers={snapshot.providers} {...providerActions} onContinue={() => setConnecting(false)} />;
  } else if (atHome) {
    body = <Home folders={snapshot.folders} workstreams={snapshot.workstreams} onOpen={onOpenWorkstream} onMarkRead={onMarkAllRead} onAddFolder={browseFolders} />;
  } else if (folder) {
    const primaryFolder = workstream ? (foldersById.get(workstream.folderId) ?? folder) : folder;
    const secondaryFolder = secondaryWorkstream ? (foldersById.get(secondaryWorkstream.folderId) ?? null) : null;
    body = <View style={styles.workspace}>
      {sidebarOpen && <Sidebar folder={folder} workstreams={folderWorkstreams}
        currentId={workstream?.id ?? null} secondaryId={secondaryId} activeId={activeWorkstreamId}
        width={settings.sidebarWidth ?? SIDEBAR_WIDTH}
        providers={snapshot.providers} newTip={tip('New workstream', 'workstream.new')}
        onResizeEnd={onSidebarWidth} onOpen={onOpenWorkstream} onOpenSide={onOpenSide} onCreate={onNewWorkstream} onRenameFolder={onRenameOpenFolder}
        onRename={onRenameWorkstream} onMarkRead={onMarkRead} onRemove={onRemoveWorkstream}
        onAskLimits={actions.askLimits} onOpenProvider={onOpenProvider} onMenu={setMenuOpen}
        onDragMove={onDragMove} onDragEnd={onDragEnd} />}
      <View ref={splitAreaRef} collapsable={false} onLayout={onSplitAreaLayout} style={styles.splitArea}>
        {workstream ? <>
          <ChatPane
            pane="primary"
            flex={isSplit ? splitRatio : 1}
            split={isSplit}
            active={effectiveActivePane === 'primary'}
            workstream={workstream}
            folder={primaryFolder}
            folderPrefix={isSplit && primaryFolder && primaryFolder.id !== folder.id ? primaryFolder.name : null}
            messages={primaryMessages}
            runs={primaryRuns}
            loading={!!loadingById[workstream.id]}
            activity={activityById[workstream.id] ?? EMPTY_ACTIVITY}
            steps={primarySteps}
            context={liveContexts[workstream.id] ?? workstream.context ?? null}
            providers={snapshot.providers}
            settings={settings}
            paused={!!settingsAt}
            autoFocus={!held && !settingsAt && effectiveActivePane === 'primary'}
            tips={composerTips}
            extensionsByProvider={extensionsByProvider}
            error={error}
            teamError={teamError}
            composerRef={primaryComposer}
            onActivate={setActivePane}
            onClosePane={onCloseSplitPane}
            onSend={onSendInPane}
            onStop={onStopInPane}
            onLand={onLandInPane}
            onSetTeam={onSetTeamInPane}
            onCompact={onCompactInPane}
            onNewSession={onNewSessionInPane}
            onOpenThreads={openThreads}
            onOpenAgent={openAgent}
            onOpenFile={openFile}
            onReadImage={actions.readImage}
            onPickFile={onPickFileInFolder}
            onPickFolder={onPickFolderInFolder}
            onEnsureLeadActions={onEnsureLeadActions}
            onSaveWidth={onSaveWidth}
            onTeamEditor={onTeamEditor}
            onClearTeamError={actions.dismissTeamError}
            onDismissError={actions.dismissError}
          />
          {isSplit && secondaryWorkstream ? <>
            <SplitDivider ratio={splitRatio} containerWidthRef={splitAreaWidthRef} onChange={setSplitRatio} />
            <ChatPane
              pane="secondary"
              flex={1 - splitRatio}
              split
              active={effectiveActivePane === 'secondary'}
              workstream={secondaryWorkstream}
              folder={secondaryFolder}
              folderPrefix={secondaryFolder && secondaryFolder.id !== folder.id ? secondaryFolder.name : null}
              messages={secondaryMessages}
              runs={secondaryRuns}
              loading={!!loadingById[secondaryWorkstream.id]}
              activity={activityById[secondaryWorkstream.id] ?? EMPTY_ACTIVITY}
              steps={secondarySteps}
              context={liveContexts[secondaryWorkstream.id] ?? secondaryWorkstream.context ?? null}
              providers={snapshot.providers}
              settings={settings}
              paused={!!settingsAt}
              autoFocus={!held && !settingsAt && effectiveActivePane === 'secondary'}
              tips={composerTips}
              extensionsByProvider={extensionsByProvider}
              error={error}
              teamError={teamError}
              composerRef={secondaryComposer}
              onActivate={setActivePane}
              onClosePane={onCloseSplitPane}
              onSend={onSendInPane}
              onStop={onStopInPane}
              onLand={onLandInPane}
              onSetTeam={onSetTeamInPane}
              onCompact={onCompactInPane}
              onNewSession={onNewSessionInPane}
              onOpenThreads={openThreads}
              onOpenAgent={openAgent}
              onOpenFile={openFile}
              onReadImage={actions.readImage}
              onPickFile={onPickFileInFolder}
              onPickFolder={onPickFolderInFolder}
              onEnsureLeadActions={onEnsureLeadActions}
              onSaveWidth={onSaveWidth}
              onTeamEditor={onTeamEditor}
              onClearTeamError={actions.dismissTeamError}
              onDismissError={actions.dismissError}
            />
          </> : null}
        </> : <View style={styles.centered}>
          <Text style={styles.quiet}>No workstreams yet.</Text>
          <Button label="New workstream" primary onPress={onNewWorkstream} style={styles.firstButton} />
        </View>}
        {dragState?.side ? <View pointerEvents="none" style={[
          styles.dropOverlay,
          dragState.side === 'left' ? styles.dropLeft : styles.dropRight,
        ]} /> : null}
      </View>
      {activeWorkstream && <ThreadsPanel open={panelOpen} paused={!!settingsAt} view={panelView} width={panelWidth} runs={activeRuns} agents={activeWorkstream.team.agents}
        mode={teamMode(activeWorkstream.team)}
        userName={settings.userName}
        providers={snapshot.providers} activity={activeActivity}
        working={activeWorkstream.working} steps={stepsSource}
        onView={setPanelView} onResize={setPanelWidth} onResizeEnd={onResizeEnd}
        onOpenFile={openActiveFile}
        onClose={onClosePanel} />}
    </View>;
  }

  const animateSettingsTransform = !reduceMotion && NATIVE_DRIVER;
  const settingsScale = animateSettingsTransform ? settingsProgress.interpolate({inputRange: [0, 1], outputRange: [0.988, 1]}) : 1;
  const settingsTranslateY = animateSettingsTransform ? settingsProgress.interpolate({inputRange: [0, 1], outputRange: [6, 0]}) : 0;
  const settingsAnimStyle = !animateSettingsTransform
    ? {opacity: settingsProgress}
    : {opacity: settingsProgress, transform: [{scale: settingsScale}, {translateY: settingsTranslateY}]};

  const activeFolder = activeWorkstream ? (foldersById.get(activeWorkstream.folderId) ?? folder) : folder;
  const folderName = activeFolder?.name ?? null;
  const workstreamName = activeWorkstream?.name ?? null;
  const crumbs = useMemo(
    () => (settingsAt ? ['Settings'] : inMain && folderName ? [folderName, ...(workstreamName ? [workstreamName] : [])] : atHome ? ['Home'] : []),
    [settingsAt, inMain, folderName, workstreamName, atHome],
  );
  const railShown = !!snapshot && !connect;

  return <View style={styles.root}>
    <TitleBar crumbs={crumbs} notice={notice}
      sidebarOpen={sidebarOpen}
      onToggleSidebar={inMain && !settingsAt && folder ? onToggleSidebar : undefined}
      canBack={canBack} canForward={canForward}
      onBack={railShown ? onBack : undefined}
      onForward={railShown ? onForward : undefined}
      onSearch={railShown ? onSearch : undefined}
      searchTip={tip('Search chats', 'workstream.switch')}
      splitOpen={isSplit}
      splitTip={tip(isSplit ? 'Close split view' : 'Split view', 'chat.split')}
      onToggleSplit={inMain && !settingsAt && workstream ? onToggleSplit : undefined}
      panelOpen={panelOpen}
      panelTip={tip(panelOpen ? 'Hide the team' : 'Show the team', 'threads.toggle')}
      update={update} onUpdate={onOpenUpdates}
      onTogglePanel={inMain && !settingsAt && activeWorkstream ? onTogglePanel : undefined} />
    <View style={styles.body}>
      {railShown && <Rail folders={snapshot.folders} workstreams={snapshot.workstreams} currentId={settingsAt || atHome ? null : folder?.id ?? null}
        homeOpen={atHome && !settingsAt} homeDot={homeDot} homeCount={homeCount} homeTip={tip('Umbratic', 'home.open')}
        settingsOpen={!!settingsAt} userName={settings.userName} addTip={tip('Add folder', 'folder.add')} settingsTip={tip('Settings', 'settings.open')}
        onHome={onHome} onOpen={onOpenFolder} onAdd={browseFolders} onSettings={hasSettings ? onToggleSettings : undefined} onProfile={onEditProfile}
        onRename={onRenameFolder} onMarkRead={onMarkAllRead} onRemove={onRemoveFolder} onMenu={setMenuOpen} />}
      <View style={styles.main}>
      {body}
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
            extensionsByProvider={extensionsByProvider}
            onAskLimits={actions.askLimits}
            onOpenSkillFile={onOpenSkillFile}
            settings={settings}
            error={settingsError}
            providerList={snapshot.providers}
            version={snapshot.version}
            dataPath={snapshot.data}
            working={anyWorking}
            recording={recording}
            onRecord={onRecord}
            onSet={actions.setSettings}
            providers={providerActions}
            onEditProfile={onEditProfile}
            active={settingsOpen}
            onClose={onCloseSettings}
          />
        </Animated.View>
      ) : null}
      </View>
    </View>

    {dragState ? <Portal>
      <View pointerEvents="none" style={[styles.dragGhost, {left: Math.max(8, dragState.point.x + 14), top: Math.max(8, dragState.point.y - 16)}]}>
        <Icon name="chatDots" color={colors.text} size={14} />
        <Text selectable={false} numberOfLines={1} style={styles.dragGhostText}>{dragState.workstream.name}</Text>
      </View>
    </Portal> : null}

    {dialog?.kind === 'newWorkstream' && folder && <PromptDialog title="New workstream" placeholder="Name" confirm="Create" onClose={close}
      onSubmit={name => {
        const split = !!dialog.split;
        actions.createWorkstream(folder.id, name, {split}).then(createdId => {
          if (split && createdId) setActivePane('secondary');
        });
      }} />}
    {dialog?.kind === 'renameWorkstream' && <PromptDialog title="Rename workstream" initial={dialog.workstream.name} confirm="Rename" onClose={close}
      onSubmit={name => actions.renameWorkstream(dialog.workstream.id, name)} />}
    {dialog?.kind === 'removeWorkstream' && <ConfirmDialog title={`Remove ${dialog.workstream.name}?`} confirm="Remove" onClose={close}
      body="Its chat goes with it." onConfirm={() => actions.removeWorkstream(dialog.workstream.id)} />}
    {dialog?.kind === 'renameFolder' && <PromptDialog title="Rename folder" initial={dialog.folder.name} confirm="Rename" onClose={close}
      onSubmit={name => actions.renameFolder(dialog.folder.id, name)} />}
    {dialog?.kind === 'removeFolder' && <ConfirmDialog title={`Remove ${dialog.folder.name}?`} confirm="Remove" onClose={close}
      body="It comes off the rail with its workstreams. Nothing on disk is touched." onConfirm={() => actions.removeFolder(dialog.folder.id)} />}
    {dialog?.kind === 'profile' && <PromptDialog title="Your name" initial={settings.userName} placeholder="Your name" confirm="Save" allowEmpty onClose={close}
      onSubmit={userName => actions.setSettings({userName})} />}
    {dialog?.kind === 'jump' && snapshot && <Jump folders={snapshot.folders} workstreams={snapshot.workstreams} onOpen={onOpenWorkstream} onClose={close} />}
    {dialog?.kind === 'browse' && <FolderBrowser start={dialog.start} files={dialog.files} browse={actions.browse} onChoose={dialog.choose} onClose={close} />}
    {(skillFile || fileRef) && <FileViewer folderId={fileRef?.folderId ?? folder?.id ?? ''} reference={skillFile?.path ?? fileRef!.path} workstreamId={fileRef?.workstreamId} directFile={skillFile ?? undefined}
      load={actions.readFile} onClose={closeViewer} />}
  </View>;
}

const useStyles = themed(colors => StyleSheet.create({
  root: {flex: 1, backgroundColor: colors.bg},
  body: {flex: 1, flexDirection: 'row', overflow: 'hidden'},
  main: {flex: 1, minWidth: 0},
  settingsOverlay: {...StyleSheet.absoluteFillObject},
  workspace: {flex: 1, flexDirection: 'row', minWidth: 0},
  splitArea: {flex: 1, flexDirection: 'row', minWidth: 0, backgroundColor: colors.bg},
  chatPane: {flex: 1, minWidth: 0, backgroundColor: colors.bg},
  paneHeader: {height: 34, flexDirection: 'row', alignItems: 'center', justifyContent: 'space-between', gap: 8, paddingLeft: 14, paddingRight: 8,
    borderBottomWidth: StyleSheet.hairlineWidth, borderColor: colors.hairline, backgroundColor: colors.panel},
  paneHeaderActive: {backgroundColor: colors.bg},
  paneTitleWrap: {flex: 1, minWidth: 0, flexDirection: 'row', alignItems: 'center', gap: 6},
  paneFolder: {fontSize: 12.5, color: colors.muted, flexShrink: 1},
  paneTitle: {fontSize: 13, fontWeight: '500', color: colors.secondary, flexShrink: 1},
  paneTitleActive: {color: colors.text, fontWeight: '600'},
  paneClose: {width: 24, height: 24, borderRadius: 6, alignItems: 'center', justifyContent: 'center', flexShrink: 0},
  splitDividerWrap: {width: 9, marginHorizontal: -4, zIndex: 4, alignItems: 'center', justifyContent: 'center'},
  splitDividerLine: {width: StyleSheet.hairlineWidth, flex: 1, backgroundColor: colors.hairline},
  dropOverlay: {position: 'absolute', top: 8, bottom: 8, borderRadius: 12, backgroundColor: colors.mention,
    borderWidth: 1.5, borderColor: colors.link, zIndex: 5},
  dropLeft: {left: 8, right: '50%', marginRight: 4},
  dropRight: {left: '50%', right: 8, marginLeft: 4},
  dragGhost: {position: 'absolute', flexDirection: 'row', alignItems: 'center', gap: 7, maxWidth: 220, height: 30, paddingHorizontal: 10,
    borderRadius: 8, backgroundColor: colors.menu, borderWidth: StyleSheet.hairlineWidth, borderColor: colors.menuBorder,
    shadowColor: colors.shadow, shadowOpacity: 0.22, shadowRadius: 14, shadowOffset: {width: 0, height: 6}},
  dragGhostText: {fontSize: 13, fontWeight: '500', color: colors.text, flexShrink: 1},
  centered: {flex: 1, alignItems: 'center', justifyContent: 'center', padding: 24},
  spinner: {width: SPINNER_SIZE, height: SPINNER_SIZE, alignItems: 'center', justifyContent: 'center'},
  quiet: {fontSize: 15, color: colors.muted, textAlign: 'center'},
  firstButton: {marginTop: 16, height: 32, paddingHorizontal: 14},
  errorRow: {height: 0, zIndex: 1},
  errorPlace: {position: 'absolute', left: 16, right: 16, bottom: 8, alignItems: 'center'},
  error: {fontSize: 12.5, color: colors.danger, backgroundColor: colors.dangerTint, borderRadius: 8, paddingHorizontal: 10, paddingVertical: 5, overflow: 'hidden'},
}));
