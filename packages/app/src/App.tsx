import React, {useCallback, useEffect, useMemo, useRef, useState} from 'react';
import {Animated, StyleSheet, Text, View} from 'react-native';
import Svg, {Circle} from 'react-native-svg';
import {inFolderOrder, nextWaiting, outstanding, summary} from './attention';
import {Chat} from './Chat';
import {Composer, type ComposerHandle} from './Composer';
import {Connect} from './Connect';
import {Button} from './controls';
import {ConfirmDialog, PromptDialog} from './Dialog';
import {pressEscape, useEscapeActive} from './escape';
import {FileViewer} from './FileViewer';
import {FolderBrowser, relativePath} from './FolderBrowser';
import {Home} from './Home';
import {keyProps, setKeepAwake, windowReady} from './host';
import {Jump} from './Jump';
import {appleKeys, configureShortcuts, listenShortcuts} from './keys';
import {DURATION, EASE_OUT, NATIVE_DRIVER, Spin, useReducedMotion} from './motion';
import {PortalHost} from './Portal';
import type {FileView, Folder, ProviderId, TeamChoice, Workstream} from './protocol';
import {groupRuns, subAgents} from './runs';
import {Rail} from './Rail';
import {SettingsPage, type Recording, type SettingsSection} from './SettingsPage';
import {activeChords, bindingError, rebind, shortcutAction, withShortcut, worksWhileTyping, type ShortcutEvent} from './shortcuts';
import {Sidebar, SIDEBAR_WIDTH} from './Sidebar';
import {ThemeProvider, themed, useTheme} from './theme';
import {DEFAULT_PANEL_WIDTH, ThreadsPanel, type PanelView} from './ThreadsPanel';
import {TitleBar} from './TitleBar';
import {updates, useUpdateNotice} from './updateHost';
import {DEFAULT_SETTINGS, useEngine, type EngineProps} from './useEngine';

type DialogState =
  | {kind: 'newWorkstream'}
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
const MAX_NAV_HISTORY = 50;

function sameNav(a: NavEntry | undefined, b: NavEntry): boolean {
  if (!a || a.kind !== b.kind) return false;
  return a.kind === 'home' || (b.kind === 'workstream' && a.id === b.id);
}

function Screens({api, hasSettings}: {api: ReturnType<typeof useEngine>; hasSettings: boolean}) {
  const {colors} = useTheme(); const styles = useStyles();
  const {status, snapshot, home: homeChosen, workstream, leadContext, folder, messages, loadingMessages, activity, error, teamError, settings, settingsError, reloads, extensionsByProvider, actions} = api;
  const [connecting, setConnecting] = useState(false);
  /** A folder's or a workstream's menu is open. */
  const [menuOpen, setMenuOpen] = useState(false);
  const [dialog, setDialog] = useState<DialogState | null>(null);
  const [sidebarOpen, setSidebarOpen] = useState(true);
  // The team sidebar stays open as a normal docked pane unless the person closes it themselves.
  const [panelOpen, setPanelOpen] = useState(true);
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
  const [teamOpen, setTeamOpen] = useState(false);
  const [fileRef, setFileRef] = useState<string | null>(null);
  const [skillFile, setSkillFile] = useState<FileView | null>(null);
  const composer = useRef<ComposerHandle>(null);
  const update = useUpdateNotice();
  const mac = appleKeys();
  const overrides = settings.shortcuts;
  const escapeActive = useEscapeActive();
  const reduceMotion = useReducedMotion();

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
  useEffect(() => { setPanelView({kind: 'roster'}); }, [workstream?.id]);
  useEffect(() => { setFileRef(null); }, [folder?.id]);
  useEffect(() => { updates.setAutomatic(settings.checkUpdates); }, [settings.checkUpdates]);
  useEffect(() => { setKeepAwake(settings.keepAwake); }, [settings.keepAwake]);
  useEffect(() => { if (settingsAt !== 'keyboard') setRecording(null); }, [settingsAt]);
  const runs = useMemo(() => groupRuns(messages), [messages]);
  // A new source each time the window has asked for everything again: an open log then asks for its steps again too.
  const stepsSource = useMemo(() => ({
    load: actions.loadSteps,
    listen: actions.onStep,
    cached: actions.cachedSteps,
    cache: actions.cacheSteps,
    watch: actions.watchSteps,
  }), [actions, reloads]);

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
  const openThreads = useCallback((runId: string) => { setPanelView({kind: 'threads', runId}); setPanelOpen(true); }, []);
  const openAgent = useCallback((handle: string, runId?: string) => {
    setPanelView({kind: 'agent', handle, runId});
    setPanelOpen(true);
  }, []);
  const openFile = useCallback((path: string) => { setSkillFile(null); setFileRef(path); }, []);
  const onOpenSkillFile = useCallback((file: FileView) => { setFileRef(null); setSkillFile(file); }, []);
  const closeViewer = useCallback(() => { setFileRef(null); setSkillFile(null); }, []);

  const atHome = !!snapshot && !connect && (homeChosen || !folder);
  const inMain = !!snapshot && !connect && !atHome;
  const hasSnapshot = !!snapshot;
  const allWorkstreams = snapshot?.workstreams;
  const folderId = folder?.id ?? null;
  const workstreamId = workstream?.id ?? null;
  const folderWorkstreams = useMemo(
    () => (allWorkstreams && folderId ? allWorkstreams.filter(item => item.folderId === folderId) : []),
    [allWorkstreams, folderId],
  );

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
        const target = nextWaiting(inFolderOrder(snapshot.folders, snapshot.workstreams), atHome ? null : workstream?.id ?? null,
          action.id === 'waiting.next' ? 1 : -1);
        if (target) { onCloseSettings(); actions.open(target.id); }
        return;
      }
    }
    if (settingsAt) return;
    if (action.id === 'folder.add') { if (atHome || inMain) browseFolders(); return; }
    if (!inMain) return;
    switch (action.id) {
      case 'workstream.new': setDialog({kind: 'newWorkstream'}); break;
      case 'workstream.jump': {
        const target = folderWorkstreams[action.index ?? 0];
        if (target) actions.open(target.id);
        break;
      }
      case 'workstream.remove': if (workstream) setDialog({kind: 'removeWorkstream', workstream}); break;
      case 'threads.toggle': {
        if (panelOpen && panelView.kind !== 'roster') { setPanelView({kind: 'roster'}); break; }
        const latest = [...runs].reverse().find(item => subAgents(item).length > 0);
        if (latest && (!panelOpen || panelView.kind === 'roster')) {
          openThreads(latest.id);
        } else {
          setPanelOpen(open => !open);
        }
        break;
      }
      case 'team.edit': composer.current?.toggleTeam(); break;
      case 'composer.focus': composer.current?.focus(); break;
      case 'run.stop': if (workstream?.working) actions.stop(); break;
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
  const onTeamEditor = useCallback((open: boolean) => setTeamOpen(open), []);
  const onSaveWidth = useCallback((composerWidth: number) => actions.setSettings({composerWidth}), [actions]);
  const onSetTeam = useCallback((team: TeamChoice) => { if (workstreamId) actions.setTeam(workstreamId, team); }, [actions, workstreamId]);
  const onCompact = useCallback(() => { if (workstreamId) actions.compactSession(workstreamId); }, [actions, workstreamId]);
  const onNewSession = useCallback(() => { if (workstreamId) actions.newSession(workstreamId); }, [actions, workstreamId]);
  const onOpenProvider = useCallback((id: ProviderId) => { if (hasSettings) openSettings('connections', id); }, [hasSettings, openSettings]);
  const folderPath = folder?.path ?? null;
  const onPickFile = useCallback((insert: (relative: string) => void) => {
    if (!folderPath) return;
    setDialog({kind: 'browse', files: true, start: folderPath, choose: path => insert(relativePath(folderPath, path))});
  }, [folderPath]);
  const onPickFolder = useCallback((insert: (relative: string) => void) => {
    if (!folderPath) return;
    setDialog({kind: 'browse', files: false, start: folderPath, choose: path => insert(relativePath(folderPath, path))});
  }, [folderPath]);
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
  const leadProvider = workstream?.team.agents.find(agent => agent.role === 'lead')?.provider;
  const leadActions = leadProvider ? extensionsByProvider[leadProvider]?.skills : undefined;
  const extensionsByProviderRef = useRef(extensionsByProvider);
  extensionsByProviderRef.current = extensionsByProvider;
  const onEnsureLeadActions = useCallback(() => {
    if (leadProvider && !extensionsByProviderRef.current[leadProvider]) {
      actions.extensions(leadProvider).catch(() => undefined);
    }
  }, [leadProvider, actions]);
  const anyWorking = useMemo(() => !!allWorkstreams?.some(item => item.working), [allWorkstreams]);
  const homeDot = useMemo(() => summary(allWorkstreams ?? []), [allWorkstreams]);
  const homeCount = useMemo(() => (allWorkstreams ?? []).filter(outstanding).length, [allWorkstreams]);
  const onOpenFolder = useCallback((id: string) => { onCloseSettings(); actions.openFolder(id); }, [onCloseSettings, actions]);
  const onOpenWorkstream = useCallback((id: string) => { onCloseSettings(); actions.open(id); }, [onCloseSettings, actions]);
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

  let body: React.ReactNode;
  if (!snapshot) body = <LoadingSpinner label={status === 'reconnecting' ? 'Reconnecting' : 'Loading'} />;
  else if (connect) {
    body = <Connect providers={snapshot.providers} {...providerActions} onContinue={() => setConnecting(false)} />;
  } else if (atHome) {
    body = <Home folders={snapshot.folders} workstreams={snapshot.workstreams} onOpen={onOpenWorkstream} onMarkRead={onMarkAllRead} onAddFolder={browseFolders} />;
  } else if (folder) {
    body = <View style={styles.workspace}>
      {sidebarOpen && <Sidebar folder={folder} workstreams={folderWorkstreams} currentId={workstream?.id ?? null} width={settings.sidebarWidth ?? SIDEBAR_WIDTH}
        providers={snapshot.providers} newTip={tip('New workstream', 'workstream.new')}
        onResizeEnd={onSidebarWidth} onOpen={onOpenWorkstream} onCreate={onNewWorkstream} onRenameFolder={onRenameOpenFolder}
        onRename={onRenameWorkstream} onMarkRead={onMarkRead} onRemove={onRemoveWorkstream}
        onAskLimits={actions.askLimits} onOpenProvider={onOpenProvider} onMenu={setMenuOpen} />}
      <View style={styles.chatPane}>
        {workstream
          ? <Chat workstreamId={workstream.id} working={workstream.working} agents={workstream.team.agents} messages={messages} runs={runs} providers={snapshot.providers} activity={activity} userName={settings.userName} paused={!!settingsAt} loading={loadingMessages}
            onSend={actions.send} onOpenThreads={openThreads} onOpenAgent={openAgent} onOpenFile={openFile} onReadImage={actions.readImage} />
          : <View style={styles.centered}>
            <Text style={styles.quiet}>No workstreams yet.</Text>
            <Button label="New workstream" primary onPress={onNewWorkstream} style={styles.firstButton} />
          </View>}
        {/* Over the foot of the chat, above the composer: it comes and goes without moving either. */}
        {error && <View style={styles.errorRow}><View style={styles.errorPlace} pointerEvents="box-none">
          <Text accessibilityRole="alert" style={styles.error} onPress={actions.dismissError}>{error}</Text>
        </View></View>}
        {workstream && <Composer ref={composer} key={workstream.id} workstream={workstream} context={leadContext} providers={snapshot.providers} sendWithEnter={settings.sendWithEnter}
          autoFocus={!held && !settingsAt}
          savedWidth={settings.composerWidth} onSaveWidth={onSaveWidth}
          tips={composerTips}
          leadActions={leadActions}
          onEnsureLeadActions={onEnsureLeadActions}
          onSend={actions.send} onStop={actions.stop} onSetTeam={onSetTeam} onTeamEditor={onTeamEditor}
          teamError={teamError} onClearTeamError={actions.dismissTeamError}
          showContext={settings.showContext}
          onCompact={onCompact} onNewSession={onNewSession}
          onPickFile={onPickFile} onPickFolder={onPickFolder} />}
      </View>
      {workstream && <ThreadsPanel open={panelOpen} paused={!!settingsAt} view={panelView} width={panelWidth} runs={runs} agents={workstream.team.agents} asNeeded={!!workstream.team.auto}
        userName={settings.userName}
        providers={snapshot.providers} activity={activity}
        working={workstream.working} steps={stepsSource}
        onView={setPanelView} onResize={setPanelWidth} onResizeEnd={onResizeEnd}
        onOpenFile={openFile}
        onClose={onClosePanel} />}
    </View>;
  }

  const animateSettingsTransform = !reduceMotion && NATIVE_DRIVER;
  const settingsScale = animateSettingsTransform ? settingsProgress.interpolate({inputRange: [0, 1], outputRange: [0.988, 1]}) : 1;
  const settingsTranslateY = animateSettingsTransform ? settingsProgress.interpolate({inputRange: [0, 1], outputRange: [6, 0]}) : 0;
  const settingsAnimStyle = !animateSettingsTransform
    ? {opacity: settingsProgress}
    : {opacity: settingsProgress, transform: [{scale: settingsScale}, {translateY: settingsTranslateY}]};

  const folderName = folder?.name ?? null;
  const workstreamName = workstream?.name ?? null;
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
      panelOpen={panelOpen}
      panelTip={tip(panelOpen ? 'Hide the team' : 'Show the team', 'threads.toggle')}
      update={update} onUpdate={onOpenUpdates}
      onTogglePanel={inMain && !settingsAt && workstream ? onTogglePanel : undefined} />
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

    {dialog?.kind === 'newWorkstream' && folder && <PromptDialog title="New workstream" placeholder="Name" confirm="Create" onClose={close}
      onSubmit={name => actions.createWorkstream(folder.id, name)} />}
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
    {(skillFile || (fileRef && folder)) && <FileViewer folderId={folder?.id ?? ''} reference={skillFile?.path ?? fileRef!} directFile={skillFile ?? undefined}
      load={actions.readFile} onClose={closeViewer} />}
  </View>;
}

const useStyles = themed(colors => StyleSheet.create({
  root: {flex: 1, backgroundColor: colors.bg},
  body: {flex: 1, flexDirection: 'row', overflow: 'hidden'},
  main: {flex: 1, minWidth: 0},
  settingsOverlay: {...StyleSheet.absoluteFillObject},
  workspace: {flex: 1, flexDirection: 'row', minWidth: 0},
  chatPane: {flex: 1, minWidth: 0, backgroundColor: colors.bg},
  centered: {flex: 1, alignItems: 'center', justifyContent: 'center', padding: 24},
  spinner: {width: SPINNER_SIZE, height: SPINNER_SIZE, alignItems: 'center', justifyContent: 'center'},
  quiet: {fontSize: 15, color: colors.muted, textAlign: 'center'},
  firstButton: {marginTop: 16, height: 32, paddingHorizontal: 14},
  errorRow: {height: 0, zIndex: 1},
  errorPlace: {position: 'absolute', left: 16, right: 16, bottom: 8, alignItems: 'center'},
  error: {fontSize: 12.5, color: colors.danger, backgroundColor: colors.dangerTint, borderRadius: 8, paddingHorizontal: 10, paddingVertical: 5, overflow: 'hidden'},
}));
