import type {ImageAttachment, Theme} from './protocol';
import type {RandomModule} from './remote/systemRandom';
import type {AppBuild} from './updates';
import type {NativeUpdateState} from './updateFlow';

export type NativeContextMenuItem =
  | {separator: true}
  | {id: string; label: string; destructive?: boolean; disabled?: boolean};

export type NativeSystemNotice = {
  title: string;
  body: string;
  channelId?: string;
  taskId?: string;
  computer?: string;
  sound?: boolean;
};

export type NativeEngineCoords = {url: string; key: string; theme?: Theme};
export type NativeNoticeStatus = 'allowed' | 'denied' | 'undetermined';

export type UmbraticWindowModule = {
  setDragRegion(x: number, y: number, width: number, height: number): void;
  windowCommand?(name: 'minimize' | 'maximize' | 'close'): void;
  setCursor?(kind: string): void;
  setAppearance?(theme: Theme): void;
  configureShortcuts?(chords: string[], recording: boolean, typingShortcuts: string[]): void;
  windowReady?(): void;
  startDictation?(): void;
  stopDictation?(): void;
  requestMicrophone?(): Promise<boolean>;
  scrollCaretIntoView?(): void;
  copyImage?(uriOrPath: string): Promise<boolean>;
  saveImage?(uriOrPath: string, suggestedName: string): Promise<boolean>;
  openFolder?(path: string): void;
  showContextMenu?(items: NativeContextMenuItem[]): Promise<string | null>;
  ackTerminate?(): void;
  setKeepAwake?(awake: boolean): void;
  setKeepAwakeLidClosed?(enabled: boolean): Promise<boolean>;
  getKeepAwakeLidClosed?(): Promise<boolean>;
  notify?(notice: NativeSystemNotice): void;
  restartEngine?(): Promise<NativeEngineCoords | null>;
  getLaunchAtLogin?(): Promise<boolean | null>;
  setLaunchAtLogin?(on: boolean): Promise<boolean>;
  addListener(name: string): void;
  removeListeners(count: number): void;
};

export type UmbraticUpdateModule = {
  appBuild(): Promise<AppBuild>;
  prepareUpdate(tag: string): Promise<void>;
  updateState(): Promise<NativeUpdateState>;
  installUpdate(): Promise<void>;
  openUpdateRelease(tag: string, download: boolean): Promise<void>;
};

export type UmbraticKeychainModule = {
  get(key: string, reason: string): Promise<string | null>;
  set(key: string, value: string): Promise<boolean>;
  remove(key: string): Promise<boolean>;
  simulator?: boolean;
  deviceName?: string;
};

export type UmbraticNotificationsModule = {
  notify(notice: NativeSystemNotice): void;
  status(): Promise<NativeNoticeStatus>;
  ask(): Promise<NativeNoticeStatus>;
  keepAwhile(): Promise<void>;
  endAwhile(): void;
  addListener(name: string): void;
  removeListeners(count: number): void;
};

export type UmbraticAudioModule = {
  start(): Promise<boolean>;
  take(): Promise<string>;
  stop(): Promise<string>;
  cancel(): Promise<void>;
};

declare module 'react-native' {
  interface PressableProps {
    delayPressIn?: number;
    delayPressOut?: number;
  }
  interface ViewStyle {
    overflowX?: 'auto' | 'hidden' | 'scroll' | 'visible';
    overflowY?: 'auto' | 'hidden' | 'scroll' | 'visible';
    contentVisibility?: 'hidden' | 'visible' | 'auto';
  }
  interface TextStyle {
    whiteSpace?: 'pre' | 'pre-wrap' | 'nowrap' | 'normal';
  }
  interface NativeModulesStatic {
    UmbraticWindow?: UmbraticWindowModule;
    UmbraticRandom?: RandomModule;
    UmbraticUpdate?: UmbraticUpdateModule;
    UmbraticKeychain?: UmbraticKeychainModule;
    UmbraticPhotos?: {pick(limit: number): Promise<(ImageAttachment & {width: number; height: number})[]>};
    UmbraticScanner?: {available?: boolean};
    UmbraticAudio?: UmbraticAudioModule;
    UmbraticPreferences?: {kept?: string; keep(value: string): void};
    UmbraticNotifications?: UmbraticNotificationsModule;
  }
}

export type WebSpeechRecognition = {
  continuous: boolean;
  interimResults: boolean;
  onresult: ((event: {resultIndex?: number;
    results: {length: number;
    [index: number]: {isFinal?: boolean;
    [index: number]: {transcript?: string} | undefined} | undefined}}) => void) | null;
  onend: (() => void) | null;
  onerror: ((event: {error?: string; message?: string}) => void) | null;
  start(): void;
  stop(): void;
  abort?(): void;
};

declare global {
  var ipc: {postMessage?: (message: string) => void} | undefined;
  var umbraticAnswer: ((answer: {id: number; result?: unknown; error?: string}) => void) | undefined;
  var SpeechRecognition: (new () => WebSpeechRecognition) | undefined;
  var webkitSpeechRecognition: (new () => WebSpeechRecognition) | undefined;
}
