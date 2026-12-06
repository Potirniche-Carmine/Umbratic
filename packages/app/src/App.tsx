import React, {useCallback, useEffect, useMemo, useRef, useState} from 'react';
import {StyleSheet, Text, View} from 'react-native';
import {Chat} from './Chat';
import {Composer, type ComposerHandle} from './Composer';
import {Connect, NoFolder} from './Connect';
import {ConfirmDialog, PromptDialog} from './Dialog';
import {pressEscape, useEscapeActive} from './escape';
import {FileViewer} from './FileViewer';
import {FolderBrowser, relativePath} from './FolderBrowser';
import {FolderMenu} from './FolderMenu';
import {keyProps} from './host';
import {appleKeys, configureShortcuts, listenShortcuts} from './keys';
import {measure, type Rect} from './Menu';
import {PortalHost} from './Portal';
import type {Folder, ProviderId, Workstream} from './protocol';
import {groupRuns, subAgents} from './runs';
import {SettingsPage, type Recording, type SettingsSection} from './SettingsPage';
import {activeChords, binding, bindingError, rebind, shortcutAction, withShortcut, type ShortcutEvent} from './shortcuts';
import {ThemeProvider, themed} from './theme';
import {DEFAULT_PANEL_WIDTH, ThreadsPanel, type PanelView} from './ThreadsPanel';
import {TitleBar} from './TitleBar';
import {updates, useUpdateNotice} from './updateHost';
import {DEFAULT_SETTINGS, useEngine, type EngineProps} from './useEngine';
import {WorkstreamMenu} from './WorkstreamMenu';

type Menu = {kind: 'folder' | 'workstream'; anchor: Rect};
type DialogState =
  | {kind: 'newWorkstream'}
  | {kind: 'renameWorkstream' | 'removeWorkstream'; workstream: Workstream}
  | {kind: 'renameFolder' | 'removeFolder'; folder: Folder}
  | {kind: 'profile'}
  | {kind: 'browse'; files?: boolean; start?: string; choose: (path: string) => void};

/** What every screen keeps whatever the engine says: open Settings from anywhere, or at its Keyboard section. */
const ALWAYS = ['settings.open', 'shortcuts.open'];

function Centered({children}: {children: string}) {
  const styles = useStyles();
  return <View style={styles.centered}><Text style={styles.quiet}>{children}</Text></View>;
}

/** The whole interface. The host hands it the engine's address and the key of this launch; everything else comes from the engine. */
export default function App(props: {engine?: EngineProps}) {
  if (!props.engine) {
    return <ThemeProvider theme={DEFAULT_SETTINGS.theme}><Frame>
      <TitleBar folderName={null} workstreamName={null} open={null} onFolder={() => undefined} onWorkstream={() => undefined} />
      <Centered>The Umbratic engine did not start.</Centered>
    </Frame></ThemeProvider>;
  }
  return <Main engine={props.engine} />;
}

/** The window's background, where Escape lands when nothing else has the focus, and the layer menus draw in. */
function Frame({children}: {children: React.ReactNode}) {
  const styles = useStyles();
  return <View style={styles.root} {...keyProps(['Escape'], () => pressEscape())}>
    <PortalHost>{children}</PortalHost>
  </View>;
}

function Main({engine}: {engine: EngineProps}) {
  const api = useEngine(engine);
  return <ThemeProvider theme={api.settings.theme}><Frame><Screens api={api} /></Frame></ThemeProvider>;
}

function Screens({api}: {api: ReturnType<typeof useEngine>}) {
  const styles = useStyles();
  const {status, snapshot, workstream, folder, messages, activity, last, error, settings, settingsError, reloads, actions} = api;
  const [connecting, setConnecting] = useState(false);
  const [menu, setMenu] = useState<Menu | null>(null);
  const [dialog, setDialog] = useState<DialogState | null>(null);
  // The team sidebar stays open as a normal docked pane unless the person closes it themselves.
  const [panelOpen, setPanelOpen] = useState(true);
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
  const composer = useRef<ComposerHandle>(null);
  const workstreamButton = useRef<View>(null);
  const update = useUpdateNotice();
  const mac = appleKeys();
  const overrides = settings.shortcuts;
  const escapeActive = useEscapeActive();

  const signedIn = !!snapshot?.providers.some(provider => provider.signedIn);
  // With no CLI signed in the Connect screen shows at once; having shown, it stays until Continue.
  useEffect(() => { if (snapshot && !signedIn) setConnecting(true); }, [snapshot, signedIn]);
  const connect = connecting || (!!snapshot && !signedIn);
  useEffect(() => { setPanelView({kind: 'roster'}); }, [workstream?.id]);
  useEffect(() => { setFileRef(null); }, [folder?.id]);
  useEffect(() => { updates.setAutomatic(settings.checkUpdates); }, [settings.checkUpdates]);
  useEffect(() => { if (settingsAt !== 'keyboard') setRecording(null); }, [settingsAt]);
  const runs = useMemo(() => groupRuns(messages), [messages]);
  // A new source each time the window has asked for everything again: an open log then asks for its steps again too.
  const stepsSource = useMemo(() => ({load: actions.loadSteps, listen: actions.onStep}), [actions, reloads]);

  const notice = status === 'reconnecting' ? 'Reconnecting…' : null;
  const close = () => setDialog(null);
  const browseFolders = () => setDialog({kind: 'browse', start: snapshot?.home, choose: path => actions.addFolder(path)});
  const openSettings = (section: SettingsSection, provider: ProviderId | null = null) => {
    setMenu(null); setDialog(null); setFileRef(null); setProviderAt(provider); setSettingsAt(section);
  };
  const openThreads = useCallback((runId: string) => { setPanelView({kind: 'threads', runId}); setPanelOpen(true); }, []);
  const openAgent = useCallback((handle: string, runId?: string) => {
    setPanelView({kind: 'agent', handle, runId});
    setPanelOpen(true);
  }, []);
  const openFile = useCallback((path: string) => setFileRef(path), []);

  const inMain = !!snapshot && !connect && !!folder;
  const folderWorkstreams = snapshot && folder ? snapshot.workstreams.filter(item => item.folderId === folder.id) : [];

  // What the shortcuts do. Read through a ref, so the host's listener is set once and always sees the latest state.
  const run = (event: ShortcutEvent) => {
    if (recording) { record(event.chord); return; }
    if (event.chord === 'Escape') { pressEscape(); return; }
    const action = shortcutAction(event, overrides);
    if (!action) return;
    if (action.id === 'settings.open') { openSettings(settingsAt ?? 'general', settingsAt ? providerAt : null); return; }
    if (action.id === 'shortcuts.open') { openSettings('keyboard'); return; }
    if (!inMain || settingsAt) return;
    switch (action.id) {
      case 'workstream.new': setMenu(null); setDialog({kind: 'newWorkstream'}); break;
      case 'workstream.switch':
        if (menu?.kind === 'workstream') setMenu(null);
        else measure(workstreamButton).then(anchor => setMenu({kind: 'workstream', anchor}));
        break;
      case 'workstream.jump': {
        const target = folderWorkstreams[action.index ?? 0];
        if (target) actions.open(target.id);
        break;
      }
      case 'workstream.remove': if (workstream) setDialog({kind: 'removeWorkstream', workstream}); break;
      case 'folder.add': browseFolders(); break;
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
  const held = !!dialog || !!menu || teamOpen || !!fileRef;
  const wanted = useMemo(() => {
    const base = held || settingsAt || !inMain
      ? activeChords(overrides, menu?.kind === 'workstream' ? [...ALWAYS, 'workstream.switch'] : ALWAYS)
      : activeChords(overrides);
    return escapeActive ? [...base, 'Escape'] : base;
  }, [held, settingsAt, inMain, overrides, menu?.kind, escapeActive]);
  useEffect(() => {
    // Every chord here holds ⌘/Ctrl or ⌥/Alt; those with ⌘/Ctrl also work from a text field, where ⌥ types a character.
    configureShortcuts(recording ? [] : wanted, !!recording, recording ? [] : wanted.filter(chord => chord.split('+').includes('Mod')));
  }, [wanted, recording]);

  const tip = (label: string, id: string) => withShortcut(label, id, overrides, mac);
  const providerActions = {onRefresh: actions.refreshProviders, onInstall: actions.install, onUpdate: actions.update, onSignIn: actions.signIn, onSignOut: actions.signOut, onSubmitCode: actions.submitCode, onCancel: actions.cancel};
  const extensions = useMemo(() => ({load: actions.extensions, listen: actions.onExtensions, search: actions.plugins, change: actions.extend}), [actions]);
  const onTeamEditor = useCallback((open: boolean) => setTeamOpen(open), []);

  let body: React.ReactNode;
  if (!snapshot) body = <Centered>{status === 'reconnecting' ? 'Reconnecting…' : 'Connecting…'}</Centered>;
  else if (settingsAt) {
    body = <SettingsPage section={settingsAt} onSection={setSettingsAt} provider={providerAt} onProvider={setProviderAt}
      extensions={extensions} onAskLimits={actions.askLimits} settings={settings} error={settingsError} snapshot={snapshot}
      working={snapshot.workstreams.some(item => item.working)} recording={recording} onRecord={id => setRecording(id ? {id, refusal: null} : null)}
      onSet={actions.setSettings} providers={providerActions} onEditProfile={() => setDialog({kind: 'profile'})}
      onClose={() => { setRecording(null); setSettingsAt(null); }} />;
  } else if (connect) {
    body = <Connect providers={snapshot.providers} {...providerActions} onContinue={() => setConnecting(false)} />;
  } else if (!snapshot.folders.length || !folder) body = <NoFolder onAdd={browseFolders} />;
  else {
    body = <View style={styles.workspace}>
      <View style={styles.chatPane}>
        {workstream
          ? <Chat workstream={workstream} messages={messages} activity={activity} userName={settings.userName}
            onSend={actions.send} onOpenThreads={openThreads} onOpenAgent={openAgent} onOpenFile={openFile} />
          : <Centered>Make a workstream to start.</Centered>}
        {/* Over the foot of the chat, above the composer: it comes and goes without moving either. */}
        {error && <View style={styles.errorRow}><View style={styles.errorPlace} pointerEvents="box-none">
          <Text accessibilityRole="alert" style={styles.error} onPress={actions.dismissError}>{error}</Text>
        </View></View>}
        {workstream && <Composer ref={composer} key={workstream.id} workstream={workstream} providers={snapshot.providers} sendWithEnter={settings.sendWithEnter}
          autoFocus={!held && !settingsAt}
          savedWidth={settings.composerWidth} onSaveWidth={composerWidth => actions.setSettings({composerWidth})}
          tips={{send: `Send (${settings.sendWithEnter ? (mac ? '↩' : 'Enter') : (mac ? '⌘↩' : 'Ctrl+Enter')})`, stop: tip('Stop the team', 'run.stop'), team: tip('Edit team', 'team.edit')}}
          onSend={actions.send} onStop={actions.stop} onSetTeam={team => actions.setTeam(workstream.id, team)} onTeamEditor={onTeamEditor}
          onAskLimits={actions.askLimits} onOpenProvider={id => openSettings('connections', id)}
          onPickFile={insert => setDialog({kind: 'browse', files: true, start: folder.path, choose: path => insert(relativePath(folder.path, path))})} />}
      </View>
      {workstream && <ThreadsPanel open={panelOpen} view={panelView} width={panelWidth} runs={runs} agents={workstream.team.agents} asNeeded={!!workstream.team.auto}
        providers={snapshot.providers} activity={activity} last={last}
        working={workstream.working} userName={settings.userName} steps={stepsSource}
        onView={setPanelView} onResize={setPanelWidth} onResizeEnd={nextWidth => actions.setSettings({panelWidth: nextWidth})}
        onEditProfile={() => setDialog({kind: 'profile'})} onOpenFile={openFile}
        onClose={() => setPanelOpen(false)} />}
    </View>;
  }

  return <View style={styles.root}>
    <TitleBar folderName={inMain ? folder!.name : null} workstreamName={workstream?.name ?? null} open={menu?.kind ?? null} notice={notice}
      switchTip={tip('Switch workstream', 'workstream.switch')}
      settingsTip={tip('Settings', 'settings.open')}
      panelTip={tip(panelOpen ? 'Hide team panel' : 'Show team panel', 'threads.toggle')}
      panelOpen={inMain && !settingsAt && panelOpen}
      settingsOpen={!!settingsAt}
      userName={settings.userName}
      workstreamRef={workstreamButton}
      update={update} onUpdate={() => openSettings('updates')}
      onFolder={anchor => setMenu({kind: 'folder', anchor})} onWorkstream={anchor => setMenu({kind: 'workstream', anchor})}
      onTogglePanel={inMain && !settingsAt && workstream && !panelOpen ? () => setPanelOpen(true) : undefined}
      onSettings={snapshot ? () => (settingsAt ? setSettingsAt(null) : openSettings('general')) : undefined}
      onProfile={snapshot ? () => setDialog({kind: 'profile'}) : undefined} />
    <View style={styles.body}>{body}</View>

    {menu?.kind === 'workstream' && snapshot && folder && <WorkstreamMenu anchor={menu.anchor} currentId={workstream?.id ?? null}
      workstreams={folderWorkstreams} onClose={() => setMenu(null)}
      onSelect={id => { setSettingsAt(null); actions.open(id); }} onCreate={() => setDialog({kind: 'newWorkstream'})}
      onRename={item => setDialog({kind: 'renameWorkstream', workstream: item})} onRemove={item => setDialog({kind: 'removeWorkstream', workstream: item})} />}
    {menu?.kind === 'folder' && snapshot && <FolderMenu anchor={menu.anchor} folders={snapshot.folders} currentId={folder?.id ?? null}
      chords={{add: binding('folder.add', overrides), settings: binding('settings.open', overrides)}}
      onClose={() => setMenu(null)} onSelect={id => { setSettingsAt(null); actions.openFolder(id); }} onAdd={browseFolders}
      onRename={item => setDialog({kind: 'renameFolder', folder: item})} onRemove={item => setDialog({kind: 'removeFolder', folder: item})}
      onConnections={() => openSettings('connections')} onSettings={() => openSettings('general')} />}

    {dialog?.kind === 'newWorkstream' && folder && <PromptDialog title="New workstream" placeholder="Name" confirm="Create" onClose={close}
      onSubmit={name => actions.createWorkstream(folder.id, name)} />}
    {dialog?.kind === 'renameWorkstream' && <PromptDialog title="Rename workstream" initial={dialog.workstream.name} confirm="Rename" onClose={close}
      onSubmit={name => actions.renameWorkstream(dialog.workstream.id, name)} />}
    {dialog?.kind === 'removeWorkstream' && <ConfirmDialog title={`Remove ${dialog.workstream.name}?`} confirm="Remove" onClose={close}
      body="Its chat goes with it." onConfirm={() => actions.removeWorkstream(dialog.workstream.id)} />}
    {dialog?.kind === 'renameFolder' && <PromptDialog title="Rename folder" initial={dialog.folder.name} confirm="Rename" onClose={close}
      onSubmit={name => actions.renameFolder(dialog.folder.id, name)} />}
    {dialog?.kind === 'removeFolder' && <ConfirmDialog title={`Remove ${dialog.folder.name}?`} confirm="Remove" onClose={close}
      body="It comes off the list with its workstreams. Nothing on disk is touched." onConfirm={() => actions.removeFolder(dialog.folder.id)} />}
    {dialog?.kind === 'profile' && <PromptDialog title="Your name" initial={settings.userName} placeholder="Your name" confirm="Save" allowEmpty onClose={close}
      onSubmit={userName => actions.setSettings({userName})} />}
    {dialog?.kind === 'browse' && <FolderBrowser start={dialog.start} files={dialog.files} browse={actions.browse} onChoose={dialog.choose} onClose={close} />}
    {fileRef && folder && <FileViewer folderId={folder.id} reference={fileRef} load={actions.readFile} onClose={() => setFileRef(null)} />}
  </View>;
}

const useStyles = themed(colors => StyleSheet.create({
  root: {flex: 1, backgroundColor: colors.bg},
  body: {flex: 1},
  workspace: {flex: 1, flexDirection: 'row', minWidth: 0},
  chatPane: {flex: 1, minWidth: 0, backgroundColor: colors.bg},
  centered: {flex: 1, alignItems: 'center', justifyContent: 'center', padding: 24},
  quiet: {fontSize: 15, color: colors.muted, textAlign: 'center'},
  errorRow: {height: 0, zIndex: 1},
  errorPlace: {position: 'absolute', left: 16, right: 16, bottom: 8, alignItems: 'center'},
  error: {fontSize: 12.5, color: colors.danger, backgroundColor: colors.dangerTint, borderRadius: 8, paddingHorizontal: 10, paddingVertical: 5, overflow: 'hidden'},
}));
