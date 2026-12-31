import type {FileView, Artifact, Automation, Channel, Project, ProviderId, Settings} from './protocol';
import {BOARD, NOWHERE, type History, type Page} from './place';
import type {Rect} from './Portal';
import type {Recording, SettingsSection} from './SettingsPage';
import type {PanelView} from './ThreadsPanel';

export type Dialog =
  | {kind: 'newProject' | 'profile' | 'jump' | 'addEnvironment' | 'feedback'}
  | {kind: 'editProject' | 'removeProject'; project: Project}
  | {kind: 'renameChat' | 'deleteChat'; channel: Channel}
  | {kind: 'archiveAll'; ids: string[]}
  | {kind: 'deleteArtifact'; artifact: Artifact}
  | {kind: 'automation'; automation: Automation}
  | {kind: 'browse'; files: boolean; start?: string; choose: (path: string) => void}
  | {kind: 'renameEnvironment' | 'removeEnvironment'; environment: {id: string; name: string}};

/** What is looked at over the window; what belongs to a chat only while that chat is open. */
export type Viewer =
  | {kind: 'file'; chatId: string; path: string}
  /** A file as it was handed over, a skill's or an artifact's; `link`, where it is on claude.ai; `from`, its card. */
  | {kind: 'given'; file: FileView; link?: string; from?: Rect}
  | {kind: 'browser' | 'computer'; chatId: string; id: string};

export type MenuOwner = 'sidebar' | 'rail' | 'chats' | 'composer';

/** What one computer's screens hold that its engine does not. */
export type Ui = {
  /** What shows while no chat is open. */
  page: Page;
  history: History;
  lastProjectId: string | null;
  sidebarOpen: boolean;
  panelOpen: boolean;
  /** The panel beside a chat, once turned from its members or past chats. */
  panel: {chatId: string; view: PanelView} | null;
  settings: {section: SettingsSection; provider: ProviderId | null} | null;
  recording: Recording | null;
  dialog: Dialog | null;
  /** A skill open in its own dialog, which an automation's opens over itself. */
  skill: string | null;
  viewer: Viewer | null;
  menu: MenuOwner | null;
  /** The Connect screen stays until Continue. */
  connecting: boolean;
  /** The first start goes on to choosing projects. */
  freshSetup: boolean;
  /** On another computer, the look and layout changed while it is open. */
  viewed: Partial<Settings>;
};

export const NEW_UI: Ui = {
  page: BOARD, history: NOWHERE, lastProjectId: null, sidebarOpen: true, panelOpen: true, panel: null, settings: null, recording: null,
  dialog: null, skill: null, viewer: null, menu: null, connecting: false, freshSetup: false, viewed: {},
};
export type ChangeUi = (change: Partial<Ui> | ((ui: Ui) => Partial<Ui>)) => void;
