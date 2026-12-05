import React, {useEffect, useMemo, useState} from 'react';
import {StyleSheet, Text, View} from 'react-native';
import {Chat} from './Chat';
import {themed, useTheme} from './theme';
import {Composer} from './Composer';
import {Connect, NoFolder} from './Connect';
import {ConfirmDialog, PromptDialog} from './Dialog';
import {pressEscape} from './escape';
import {FolderBrowser, relativePath} from './FolderBrowser';
import {FolderMenu} from './FolderMenu';
import {keyProps} from './host';
import type {Rect} from './Menu';
import {PortalHost} from './Portal';
import type {Workstream} from './protocol';
import {groupRuns} from './runs';
import {ThreadsPanel} from './ThreadsPanel';
import {TitleBar} from './TitleBar';
import {useEngine, type EngineProps} from './useEngine';
import {WorkstreamMenu} from './WorkstreamMenu';

type Menu = {kind: 'folder' | 'workstream'; anchor: Rect};
type DialogState =
  | {kind: 'newWorkstream'}
  | {kind: 'renameWorkstream' | 'removeWorkstream'; workstream: Workstream}
  | {kind: 'renameFolder' | 'removeFolder'}
  | {kind: 'browse'; files?: boolean; start?: string; choose: (path: string) => void};

function Centered({children}: {children: string}) {
  const styles = useStyles();
  return <View style={styles.centered}><Text style={styles.quiet}>{children}</Text></View>;
}

/** The whole interface. The host hands it the engine's address and token; everything else comes from the engine. */
export default function App(props: {engine?: EngineProps}) {
  const styles = useStyles();
  return <View style={styles.root} {...keyProps(['Escape'], () => pressEscape())}>
    <PortalHost>
      {props.engine ? <Main engine={props.engine} /> : <>
        <TitleBar folderName={null} workstreamName={null} open={null} onFolder={() => undefined} onWorkstream={() => undefined} />
        <Centered>The Umbratic engine did not start.</Centered>
      </>}
    </PortalHost>
  </View>;
}

function Main({engine}: {engine: EngineProps}) {
  const styles = useStyles();
  const {status, snapshot, workstream, folder, messages, activity, error, actions} = useEngine(engine);
  const [connecting, setConnecting] = useState(false);
  const [menu, setMenu] = useState<Menu | null>(null);
  const [dialog, setDialog] = useState<DialogState | null>(null);
  const [threads, setThreads] = useState<string | null>(null);

  const signedIn = !!snapshot?.providers.some(provider => provider.signedIn);
  useEffect(() => { if (snapshot && !signedIn) setConnecting(true); }, [snapshot, signedIn]);
  useEffect(() => { setThreads(null); }, [workstream?.id]);
  const runs = useMemo(() => groupRuns(messages), [messages]);
  const threadsRun = runs.find(run => run.id === threads) ?? null;

  const notice = status === 'reconnecting' ? 'Reconnecting…' : null;
  const close = () => setDialog(null);
  const browseFolders = () => setDialog({kind: 'browse', start: snapshot?.home, choose: path => actions.addFolder(path)});

  let body: React.ReactNode;
  if (!snapshot) body = <Centered>{status === 'reconnecting' ? 'Reconnecting…' : 'Connecting…'}</Centered>;
  else if (connecting) {
    body = <Connect providers={snapshot.providers} onRefresh={actions.refreshProviders} onSignIn={actions.signIn} onCancel={actions.cancelSignIn}
      onContinue={() => setConnecting(false)} />;
  } else if (!snapshot.folders.length || !folder) body = <NoFolder onAdd={browseFolders} />;
  else {
    body = <>
      {workstream
        ? <Chat workstream={workstream} messages={messages} activity={activity} onOpenThreads={setThreads} />
        : <Centered>Make a workstream to start.</Centered>}
      {error && <View style={styles.errorRow}><Text style={styles.error} onPress={actions.dismissError}>{error}</Text></View>}
      {workstream && <Composer key={workstream.id} workstream={workstream} providers={snapshot.providers}
        onSend={actions.send} onStop={actions.stop} onSetTeam={team => actions.setTeam(workstream.id, team)}
        onPickFile={insert => setDialog({kind: 'browse', files: true, start: folder.path, choose: path => insert(relativePath(folder.path, path))})} />}
      {threadsRun && <ThreadsPanel run={threadsRun} agents={workstream?.team.agents ?? []} onClose={() => setThreads(null)} />}
    </>;
  }

  const inMain = !!snapshot && !connecting && !!folder;
  return <View style={styles.root}>
    <TitleBar folderName={inMain ? folder!.name : null} workstreamName={workstream?.name ?? null} open={menu?.kind ?? null} notice={notice}
      onFolder={anchor => setMenu({kind: 'folder', anchor})} onWorkstream={anchor => setMenu({kind: 'workstream', anchor})} />
    <View style={styles.body}>{body}</View>

    {menu?.kind === 'workstream' && snapshot && folder && <WorkstreamMenu anchor={menu.anchor} currentId={workstream?.id ?? null}
      workstreams={snapshot.workstreams.filter(item => item.folderId === folder.id)} onClose={() => setMenu(null)}
      onSelect={actions.open} onCreate={() => setDialog({kind: 'newWorkstream'})}
      onRename={item => setDialog({kind: 'renameWorkstream', workstream: item})} onRemove={item => setDialog({kind: 'removeWorkstream', workstream: item})} />}
    {menu?.kind === 'folder' && snapshot && <FolderMenu anchor={menu.anchor} folders={snapshot.folders} currentId={folder?.id ?? null}
      onClose={() => setMenu(null)} onSelect={actions.openFolder} onAdd={browseFolders}
      onRename={() => setDialog({kind: 'renameFolder'})} onRemove={() => setDialog({kind: 'removeFolder'})} onConnections={() => setConnecting(true)} />}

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
  errorRow: {alignItems: 'center', paddingHorizontal: 16, paddingBottom: 8},
  error: {fontSize: 12.5, color: colors.danger, backgroundColor: colors.dangerTint, borderRadius: 8, paddingHorizontal: 10, paddingVertical: 5, overflow: 'hidden'},
}));
