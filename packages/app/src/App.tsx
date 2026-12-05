import React, {useCallback, useEffect, useMemo, useRef, useState} from 'react';
import {Animated, StyleSheet, Text, View, useWindowDimensions} from 'react-native';
import {Chat} from './Chat';
import {Composer, type ComposerHandle} from './Composer';
import {LimitRings} from './LimitRings';
import {Connect, NoFolder} from './Connect';
import {ConfirmDialog, PromptDialog} from './Dialog';
import {pressEscape} from './escape';
import {FolderBrowser, relativePath} from './FolderBrowser';
import {FolderMenu} from './FolderMenu';
import {keyProps} from './host';
import {appleKeys, configureShortcuts, listenShortcuts} from './keys';
import {measure, type Rect} from './Menu';
import {PortalHost} from './Portal';
import type {Workstream} from './protocol';
import {groupRuns, subAgents} from './runs';
import {SettingsPage, type Recording, type SettingsSection} from './SettingsPage';
import {activeChords, binding, bindingError, rebind, shortcutAction, withShortcut, type ShortcutEvent} from './shortcuts';
import {ThemeProvider, themed} from './theme';
import {ThreadsPanel, threadsRoom} from './ThreadsPanel';
import {TitleBar} from './TitleBar';
import {updates, useUpdateNotice} from './updateHost';
import {DEFAULT_SETTINGS, useEngine, type EngineProps} from './useEngine';
import {WorkstreamMenu} from './WorkstreamMenu';

type Menu = {kind: 'folder' | 'workstream'; anchor: Rect};
type DialogState =
  | {kind: 'newWorkstream'}
  | {kind: 'renameWorkstream' | 'removeWorkstream'; workstream: Workstream}
  | {kind: 'renameFolder' | 'removeFolder'}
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
  const {status, snapshot, workstream, folder, messages, activity, error, settings, settingsError, reloads, actions} = api;
  const [connecting, setConnecting] = useState(false);
  const [menu, setMenu] = useState<Menu | null>(null);
  const [dialog, setDialog] = useState<DialogState | null>(null);
  const [threads, setThreads] = useState<string | null>(null);
  const [settingsAt, setSettingsAt] = useState<SettingsSection | null>(null);
  const [recording, setRecording] = useState<Recording | null>(null);
  const [teamOpen, setTeamOpen] = useState(false);
  const composer = useRef<ComposerHandle>(null);
  const workstreamButton = useRef<View>(null);
  const update = useUpdateNotice();
  const mac = appleKeys();
  const overrides = settings.shortcuts;

  const signedIn = !!snapshot?.providers.some(provider => provider.signedIn);
  // With no CLI signed in the Connect screen shows at once; having shown, it stays until Continue.
  useEffect(() => { if (snapshot && !signedIn) setConnecting(true); }, [snapshot, signedIn]);
  const connect = connecting || (!!snapshot && !signedIn);
  useEffect(() => { setThreads(null); }, [workstream?.id]);
  useEffect(() => { updates.setAutomatic(settings.checkUpdates); }, [settings.checkUpdates]);
  useEffect(() => { if (settingsAt !== 'keyboard') setRecording(null); }, [settingsAt]);
  const runs = useMemo(() => groupRuns(messages), [messages]);
  const threadsRun = runs.find(run => run.id === threads) ?? null;
  // A new source each time the window has asked for everything again: an open log then asks for its steps again too.
  const stepsSource = useMemo(() => ({load: actions.loadSteps, listen: actions.onStep}), [actions, reloads]);
  // The chat moves aside as the threads card comes in, by as much as the card takes.
  const screen = useWindowDimensions();
  const threadsShown = useRef(new Animated.Value(0)).current;
  const room = threadsRoom(screen.width);

  const notice = status === 'reconnecting' ? 'Reconnecting…' : null;
  const close = () => setDialog(null);
  const browseFolders = () => setDialog({kind: 'browse', start: snapshot?.home, choose: path => actions.addFolder(path)});
  const openSettings = (section: SettingsSection) => { setMenu(null); setDialog(null); setThreads(null); setSettingsAt(section); };
  const inMain = !!snapshot && !connect && !!folder;
  const folderWorkstreams = snapshot && folder ? snapshot.workstreams.filter(item => item.folderId === folder.id) : [];

  // What the shortcuts do. Read through a ref, so the host's listener is set once and always sees the latest state.
  const run = (event: ShortcutEvent) => {
    if (recording) { record(event.chord); return; }
    const action = shortcutAction(event, overrides);
    if (!action) return;
    if (action.id === 'settings.open') { openSettings(settingsAt ?? 'general'); return; }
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
        if (threads) { setThreads(null); break; }
        const latest = [...runs].reverse().find(item => subAgents(item).length > 0);
        if (latest) setThreads(latest.id);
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
  const held = !!dialog || !!menu || teamOpen;
  const wanted = useMemo(() => {
    if (held || settingsAt || !inMain) return activeChords(overrides, menu?.kind === 'workstream' ? [...ALWAYS, 'workstream.switch'] : ALWAYS);
    return activeChords(overrides);
  }, [held, settingsAt, inMain, overrides, menu?.kind]);
  useEffect(() => {
    // Every chord here holds ⌘/Ctrl or ⌥/Alt; those with ⌘/Ctrl also work from a text field, where ⌥ types a character.
    configureShortcuts(recording ? [] : wanted, !!recording, recording ? [] : wanted.filter(chord => chord.split('+').includes('Mod')));
  }, [wanted, recording]);

  const tip = (label: string, id: string) => withShortcut(label, id, overrides, mac);
  const providerActions = {onRefresh: actions.refreshProviders, onInstall: actions.install, onUpdate: actions.update, onSignIn: actions.signIn, onCancel: actions.cancel};
  const onTeamEditor = useCallback((open: boolean) => setTeamOpen(open), []);

  let body: React.ReactNode;
  if (!snapshot) body = <Centered>{status === 'reconnecting' ? 'Reconnecting…' : 'Connecting…'}</Centered>;
  else if (settingsAt) {
    body = <SettingsPage section={settingsAt} onSection={setSettingsAt} settings={settings} error={settingsError} snapshot={snapshot}
      working={snapshot.workstreams.some(item => item.working)} recording={recording} onRecord={id => setRecording(id ? {id, refusal: null} : null)}
      onSet={actions.setSettings} providers={providerActions} onClose={() => { setRecording(null); setSettingsAt(null); }} />;
  } else if (connect) {
    body = <Connect providers={snapshot.providers} {...providerActions} onContinue={() => setConnecting(false)} />;
  } else if (!snapshot.folders.length || !folder) body = <NoFolder onAdd={browseFolders} />;
  else {
    body = <>
      <Animated.View style={[styles.body, {paddingRight: threadsShown.interpolate({inputRange: [0, 1], outputRange: [0, room]})}]}>
        {workstream
          ? <Chat workstream={workstream} messages={messages} activity={activity} onOpenThreads={setThreads} threadsTip={tip('Open the threads', 'threads.toggle')} />
          : <Centered>Make a workstream to start.</Centered>}
        {/* Over the foot of the chat, above the composer: it comes and goes without moving either. */}
        {error && <View style={styles.errorRow}><View style={styles.errorPlace} pointerEvents="box-none">
          <Text accessibilityRole="alert" style={styles.error} onPress={actions.dismissError}>{error}</Text>
        </View></View>}
        {workstream && <Composer ref={composer} key={workstream.id} workstream={workstream} providers={snapshot.providers} sendWithEnter={settings.sendWithEnter}
          maxWorkers={settings.maxWorkers}
          tips={{send: `Send (${settings.sendWithEnter ? (mac ? '↩' : 'Enter') : (mac ? '⌘↩' : 'Ctrl+Enter')})`, stop: tip('Stop the team', 'run.stop'), team: tip('Edit team', 'team.edit')}}
          onSend={actions.send} onStop={actions.stop} onSetTeam={team => actions.setTeam(workstream.id, team)} onTeamEditor={onTeamEditor}
          onPickFile={insert => setDialog({kind: 'browse', files: true, start: folder.path, choose: path => insert(relativePath(folder.path, path))})} />}
      </Animated.View>
      {workstream && <LimitRings team={workstream.team} providers={snapshot.providers} taken={threadsRun ? room : 0} onAsk={actions.askLimits} />}
      <ThreadsPanel run={threadsRun} agents={workstream?.team.agents ?? []} activity={activity} steps={stepsSource} shown={threadsShown}
        live={!!workstream?.working && !!threadsRun && threadsRun === runs[runs.length - 1]} onClose={() => setThreads(null)} />
    </>;
  }

  return <View style={styles.root}>
    <TitleBar folderName={inMain ? folder!.name : null} workstreamName={workstream?.name ?? null} open={menu?.kind ?? null} notice={notice}
      switchTip={tip('Switch workstream', 'workstream.switch')} workstreamRef={workstreamButton}
      update={update} onUpdate={() => openSettings('updates')}
      onFolder={anchor => setMenu({kind: 'folder', anchor})} onWorkstream={anchor => setMenu({kind: 'workstream', anchor})} />
    <View style={styles.body}>{body}</View>

    {menu?.kind === 'workstream' && snapshot && folder && <WorkstreamMenu anchor={menu.anchor} currentId={workstream?.id ?? null}
      workstreams={folderWorkstreams} onClose={() => setMenu(null)}
      onSelect={id => { setSettingsAt(null); actions.open(id); }} onCreate={() => setDialog({kind: 'newWorkstream'})}
      onRename={item => setDialog({kind: 'renameWorkstream', workstream: item})} onRemove={item => setDialog({kind: 'removeWorkstream', workstream: item})} />}
    {menu?.kind === 'folder' && snapshot && <FolderMenu anchor={menu.anchor} folders={snapshot.folders} currentId={folder?.id ?? null}
      chords={{add: binding('folder.add', overrides), settings: binding('settings.open', overrides)}}
      onClose={() => setMenu(null)} onSelect={id => { setSettingsAt(null); actions.openFolder(id); }} onAdd={browseFolders}
      onRename={() => setDialog({kind: 'renameFolder'})} onRemove={() => setDialog({kind: 'removeFolder'})}
      onConnections={() => { setSettingsAt(null); setConnecting(true); }} onSettings={() => openSettings('general')} />}

    {dialog?.kind === 'newWorkstream' && folder && <PromptDialog title="New workstream" placeholder="Name" confirm="Create" onClose={close}
      onSubmit={name => actions.createWorkstream(folder.id, name)} />}
    {dialog?.kind === 'renameWorkstream' && <PromptDialog title="Rename workstream" initial={dialog.workstream.name} confirm="Rename" onClose={close}
      onSubmit={name => actions.renameWorkstream(dialog.workstream.id, name)} />}
    {dialog?.kind === 'removeWorkstream' && <ConfirmDialog title={`Remove ${dialog.workstream.name}?`} confirm="Remove" onClose={close}
      body="Its chat goes with it." onConfirm={() => actions.removeWorkstream(dialog.workstream.id)} />}
    {dialog?.kind === 'renameFolder' && folder && <PromptDialog title="Rename folder" initial={folder.name} confirm="Rename" onClose={close}
      onSubmit={name => actions.renameFolder(folder.id, name)} />}
    {dialog?.kind === 'removeFolder' && folder && <ConfirmDialog title={`Remove ${folder.name}?`} confirm="Remove" onClose={close}
      body="It comes off the list with its workstreams. Nothing on disk is touched." onConfirm={() => actions.removeFolder(folder.id)} />}
    {dialog?.kind === 'browse' && <FolderBrowser start={dialog.start} files={dialog.files} browse={actions.browse} onChoose={dialog.choose} onClose={close} />}
  </View>;
}

const useStyles = themed(colors => StyleSheet.create({
  root: {flex: 1, backgroundColor: colors.bg},
  body: {flex: 1},
  centered: {flex: 1, alignItems: 'center', justifyContent: 'center', padding: 24},
  quiet: {fontSize: 15, color: colors.muted, textAlign: 'center'},
  errorRow: {height: 0, zIndex: 1},
  errorPlace: {position: 'absolute', left: 16, right: 16, bottom: 8, alignItems: 'center'},
  error: {fontSize: 12.5, color: colors.danger, backgroundColor: colors.dangerTint, borderRadius: 8, paddingHorizontal: 10, paddingVertical: 5, overflow: 'hidden'},
}));
