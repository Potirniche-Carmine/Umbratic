import React, {useRef} from 'react';
import {AddEnvironmentDialog} from './AddEnvironment';
import {ArtifactViewer} from './ArtifactsPage';
import {AutomationDialog} from './AutomationDialog';
import {BrowserViewer} from './BrowserViewer';
import type {Switcher} from './Computers';
import {ComputerViewer} from './ComputerViewer';
import {ConfirmDialog, PromptDialog} from './Dialog';
import {FeedbackDialog} from './FeedbackDialog';
import {FileViewer} from './FileViewer';
import {FolderBrowser} from './FolderBrowser';
import {Jump} from './Jump';
import {ProjectDialog} from './ProjectDialog';
import {SkillDialog} from './SkillsPage';
import type {EngineApi} from './useEngine';
import type {Moves, Now} from './windowMoves';
import type {ChangeUi, Dialog, Viewer} from './windowUi';

type Shared = {api: EngineApi; now: Now; moves: Moves; change: ChangeUi; environments?: Switcher};

/** What goes with a chat that is deleted. */
function goesWith(automations: number): string {
  const them = automations === 1 ? 'its automation' : `its ${automations} automations`;
  return `Its messages ${automations ? `and ${them} go` : 'go'} with it. Nothing in its folder is touched.`;
}

export function WindowDialog({dialog, api, now, moves, change, environments}: Shared & {dialog: Dialog}) {
  const {actions} = api;
  const {may, snapshot, channels, settings} = now;
  const onClose = () => change(ui => (ui.dialog === dialog ? {dialog: null} : {}));
  const project = {
    home: snapshot?.home, onClose, browse: may('browse', actions.browse),
    readPicture: may('projects.readPicture', actions.readProjectPicture),
  };
  switch (dialog.kind) {
    case 'newProject': return <ProjectDialog {...project} onSubmit={draft => { void actions.createProject(draft); }} />;
    case 'editProject': return <ProjectDialog {...project} project={dialog.project} onSubmit={draft => actions.updateProject(dialog.project.id, draft)} />;
    case 'removeProject': return <ConfirmDialog title={`Remove ${dialog.project.name}?`} confirm="Remove" onClose={onClose}
      body="Its chats go with it. Nothing in its folders is touched." onConfirm={() => actions.removeProject(dialog.project.id)} />;
    case 'renameChat': return <PromptDialog title="Rename chat" initial={dialog.channel.name} confirm="Rename" onClose={onClose}
      onSubmit={name => actions.renameChannel(dialog.channel.id, name)} />;
    case 'deleteChat': return <ConfirmDialog title={`Delete ${dialog.channel.name}?`} confirm="Delete" onClose={onClose}
      body={goesWith(api.automations.filter(item => item.channelId === dialog.channel.id).length)} onConfirm={() => moves.deleteChat(dialog.channel)} />;
    case 'archiveAll': return <ConfirmDialog title={dialog.ids.length === 1 ? 'Archive 1 chat?' : `Archive all ${dialog.ids.length} chats?`} confirm="Archive"
      body="Chats that are working, waiting for you or have an automation stay." onClose={onClose} onConfirm={() => moves.archiveAll(dialog.ids)} />;
    case 'deleteArtifact': return <ConfirmDialog title={`Delete ${dialog.artifact.title}?`} confirm="Delete" onClose={onClose} body="This cannot be undone."
      onConfirm={() => { actions.removeArtifact(dialog.artifact.projectId, dialog.artifact.id).catch(() => undefined); }} />;
    case 'automation': return <AutomationDialog automation={dialog.automation} providers={snapshot?.providers ?? []} skills={api.skills}
      onOpenSkill={may('skills.get', moves.openSkill)} onClose={onClose}
      onSave={automation => actions.setAutomation(dialog.automation.id, automation)} />;
    case 'profile': return <PromptDialog title="Your name" initial={settings.userName} placeholder="Your name" confirm="Save" allowEmpty onClose={onClose}
      onSubmit={userName => actions.setSettings({userName})} />;
    case 'feedback': return <FeedbackDialog onSend={actions.sendFeedback} onClose={onClose} />;
    case 'jump': return snapshot && <Jump channels={channels} projects={snapshot.projects} providers={snapshot.providers} onOpen={moves.openChat} onClose={onClose} />;
    case 'browse': return <FolderBrowser start={dialog.start} files={dialog.files} browse={actions.browse} onChoose={dialog.choose} onClose={onClose} />;
    case 'addEnvironment': return environments ? <AddEnvironmentDialog onAdd={environments.add} onAddServer={environments.addServer}
      resolveHost={environments.resolveHost} browse={environments.browse} onClose={onClose} /> : null;
    case 'renameEnvironment': return <PromptDialog title="Rename environment" initial={dialog.environment.name} confirm="Rename" onClose={onClose}
      onSubmit={name => environments?.rename(dialog.environment.id, name)} />;
    case 'removeEnvironment': return <ConfirmDialog title={`Remove ${dialog.environment.name}?`} confirm="Remove" onClose={onClose}
      body={environments?.list.find(item => item.id === dialog.environment.id)?.ssh
        ? 'This computer forgets it. Umbratic, its teams and messages stay on the server.'
        : 'This computer forgets the pairing. To use it again, pair it again.'} onConfirm={() => environments?.remove(dialog.environment.id)} />;
  }
}

export function WindowSkill({name, api, now: {may}, change}: Shared & {name: string}) {
  const {actions} = api;
  return <SkillDialog name={name} load={actions.getSkill} onSave={may('skills.save', actions.saveSkill)}
    onRemove={may('skills.remove', actions.removeSkill)} onClose={() => change({skill: null})} />;
}

/** A session while it runs, and as it last was once it has ended. */
function useSession<T extends {id: string; channelId: string}>(sessions: T[], id: string): {session: T; live: boolean} | null {
  const running = sessions.find(item => item.id === id);
  const last = useRef(running);
  if (running) last.current = running;
  return last.current ? {session: last.current, live: !!running} : null;
}

type SessionProps = Pick<Shared, 'api'> & {id: string; paused: boolean; onClose: () => void};

function BrowserSession({api: {browsers, actions}, id, ...rest}: SessionProps) {
  const seen = useSession(browsers, id);
  return seen && <BrowserViewer {...seen} {...rest} watch={actions.watchBrowser} listen={actions.onBrowserFrame} onShown={actions.shownBrowserFrame} />;
}

function ComputerSession({api: {computers, actions}, id, ...rest}: SessionProps) {
  const seen = useSession(computers, id);
  return seen && <ComputerViewer {...seen} {...rest} watch={actions.watchComputer} listen={actions.onComputerFrame} onShown={actions.shownComputerFrame} />;
}

export function WindowViewer({viewer, api, now, moves, change}: Shared & {viewer: Viewer}) {
  const {actions} = api;
  const onClose = () => change({viewer: null});
  const session = {api, paused: !!now.ui.settings, onClose};
  const files = {
    load: actions.readFile, loadPage: actions.readPage, loadPart: actions.readPart, here: !now.away,
    onOpenFile: now.may('files.read', moves.openFile), onClose,
  };
  switch (viewer.kind) {
    case 'file': return <FileViewer {...files} channelId={viewer.chatId} reference={viewer.path} />;
    case 'given': return <FileViewer {...files} channelId={now.channel?.id ?? ''} reference={viewer.file.path} directFile={viewer.file} />;
    case 'artifact': return <ArtifactViewer {...files} artifact={viewer.artifact} actions={actions} from={viewer.from} />;
    case 'browser': return <BrowserSession key={viewer.id} {...session} id={viewer.id} />;
    case 'computer': return <ComputerSession key={viewer.id} {...session} id={viewer.id} />;
  }
}
