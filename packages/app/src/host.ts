import {useEffect, useLayoutEffect, useMemo, useState} from 'react';
import {AppState, Clipboard, Linking, NativeEventEmitter, NativeModules, Platform, type ViewStyle} from 'react-native';
import {joined, UNPLAYABLE} from './documents';
import {holdHover, releaseHover, settleHover} from './hover';
import {installRandom, type RandomModule} from './remote/systemRandom';

export type ContextMenuItem =
  | {separator: true}
  | {id: string; label: string; destructive?: boolean; disabled?: boolean};

/** What the desktop host (macOS or Windows) adds to React Native. In a browser it is absent and each call does nothing. */
type UmbraticWindow = {
  setDragRegion(x: number, y: number, width: number, height: number): void;
  windowCommand?(name: 'minimize' | 'maximize' | 'close'): void;
  setCursor?(kind: string): void;
  windowReady?(): void;
  startDictation?(): void;
  stopDictation?(): void;
  requestMicrophone?(): Promise<boolean>;
  scrollCaretIntoView?(): void;
  copyImage?(uriOrPath: string): Promise<boolean>;
  saveImage?(uriOrPath: string, suggestedName: string): Promise<boolean>;
  openFolder?(path: string): void;
  showContextMenu?(items: ContextMenuItem[]): Promise<string | null>;
  ackTerminate?(): void;
  setKeepAwake?(awake: boolean): void;
  setKeepAwakeLidClosed?(enabled: boolean): Promise<boolean>;
  getKeepAwakeLidClosed?(): Promise<boolean>;
  notify?(notice: SystemNotice): void;
  restartEngine?(): Promise<{url: string; key: string; theme?: string} | null>;
  getLaunchAtLogin?(): Promise<boolean | null>;
  setLaunchAtLogin?(on: boolean): Promise<boolean>;
  addListener?(name: string): void;
  removeListeners?(count: number): void;
};
const window_ = NativeModules.UmbraticWindow as UmbraticWindow | undefined;
let sharedWindowEmitter: NativeEventEmitter | null = null;
function windowEmitter(): NativeEventEmitter {
  return sharedWindowEmitter ?? (sharedWindowEmitter = new NativeEventEmitter(NativeModules.UmbraticWindow));
}

export const ios = Platform.OS === 'ios';
export const macos = Platform.OS === 'macos';
export const windows = Platform.OS === 'windows';
export const desktop = macos || windows;
export const web = Platform.OS === 'web';

/** The Linux app (`apps/linux`) shows the browser build in a window of its own and takes a few requests through the
 * `window.ipc` its web view adds. */
const linuxHost = web ? (globalThis as {ipc?: {postMessage?(message: string): void}}).ipc : undefined;
export const linux = typeof linuxHost?.postMessage === 'function';
/** This launch's key, which the page has in its address: the Linux app takes a request only with it, so a page shown in a
 * frame, an artifact for one, asks nothing of the app. */
const linuxKey = linux ? decodeURIComponent((globalThis as {location?: {hash?: string}}).location?.hash?.slice(1) ?? '') : '';
function askLinux(request: object) {
  linuxHost?.postMessage?.(JSON.stringify({...request, key: linuxKey}));
}
type LinuxAnswer = {id: number; result?: unknown; error?: string};
let linuxAsked = 0;
const linuxWaiting = new Map<number, (answer: LinuxAnswer) => void>();
if (linux) {
  (globalThis as {umbraticAnswer?: (answer: LinuxAnswer) => void}).umbraticAnswer = answer => {
    const waiting = linuxWaiting.get(answer.id);
    linuxWaiting.delete(answer.id);
    waiting?.(answer);
  };
}
/** A request the Linux app answers. */
function askLinuxFor(request: object): Promise<unknown> {
  return new Promise((resolve, reject) => {
    const id = ++linuxAsked;
    linuxWaiting.set(id, answer => (answer.error !== undefined ? reject(new Error(answer.error)) : resolve(answer.result)));
    askLinux({id, ...request});
  });
}
/** Runs the install command again on Linux: `current` when this is the latest version, else Umbratic starts again as
 * the new one and there is no answer. */
export function updateLinux(): Promise<unknown> {
  return askLinuxFor({update: true});
}
/** Whether a folder of this computer can be shown in the system's file manager. */
export const canOpenFolder = desktop || linux;
/** Whether a document of this computer can be opened in the person's own app for it. */
export const canOpenDocument = macos || linux;

/**
 * Hands remote control the host's secure random numbers (`UmbraticRandom`), or the browser's in the preview. Null when
 * there is a source; otherwise why this build cannot pair.
 */
export function installDesktopRandom(): string | null {
  return installRandom(NativeModules.UmbraticRandom as RandomModule | undefined);
}

/** Disables native focus rings on text inputs, selectable text, and custom buttons. */
export const noFocusRing: object = desktop ? {enableFocusRing: false} : {};

/** Room the title bar leaves at its left: the traffic lights macOS draws there, or a margin on Windows and in a browser. */
export const TITLE_INSET = macos ? 86 : 14;

let savedDragRegion: [number, number, number, number] = [0, 0, 0, 0];
let dragSuspended = 0;

/** Tells the host which rectangle of the window drags it: the empty stretch of the title bar. */
export function setDragRegion(x: number, y: number, width: number, height: number) {
  savedDragRegion = [x, y, width, height];
  if (dragSuspended === 0) window_?.setDragRegion(x, y, width, height);
}

/**
 * Temporarily hides the native title-bar drag region while an overlay (such as the file viewer, a dialog or a menu)
 * sits over the window, so controls near the top edge receive clicks instead of being swallowed by the drag band.
 */
export function useSuspendDragRegion(active: boolean) {
  useLayoutEffect(() => {
    if (!active || !desktop) return;
    if (dragSuspended++ === 0) window_?.setDragRegion(0, 0, 0, 0);
    return () => {
      dragSuspended = Math.max(0, dragSuspended - 1);
      if (dragSuspended === 0) window_?.setDragRegion(...savedDragRegion);
    };
  }, [active]);
}

/** Tells the Windows host that the initial React tree has painted so it can uncloak without a white/black flash. */
export function windowReady() {
  window_?.windowReady?.();
}

/** Sends a window chrome command on Windows (minimize, maximize/restore, close). */
export function windowCommand(name: 'minimize' | 'maximize' | 'close') {
  window_?.windowCommand?.(name);
}

export type CursorKind = 'default' | 'pointer' | 'col-resize';
/** What the pointer is over that says which cursor it is: a control, a resize handle, a panel that floats over the
 * window, or a text field in such a panel. */
type Hovered = 'pointer' | 'col-resize' | 'panel' | 'field';

let dragCursor: CursorKind | null = null;
const hovering: Record<Hovered, number> = {pointer: 0, 'col-resize': 0, panel: 0, field: 0};

let lastSentCursor: string | null = null;

function syncCursor() {
  // Over a floating panel the host holds the arrow: a text under the panel, the chat's or the composer's, sets the
  // text cursor wherever the pointer is inside it, covered or not. A field in the panel keeps its own.
  const held = hovering['col-resize'] > 0 ? 'col-resize' : hovering.pointer > 0 ? 'pointer' : hovering.panel > 0 && hovering.field === 0 ? 'arrow' : 'default';
  const next = dragCursor ?? held;
  if (next === lastSentCursor) return;
  lastSentCursor = next;
  window_?.setCursor?.(next);
}

/** Locks the cursor during an active resize drag on desktop hosts (and suppresses web text selection), releasing on null. */
export function lockDragCursor(kind: CursorKind | null) {
  dragCursor = kind;
  if (desktop) syncCursor();
  if (web && typeof document !== 'undefined' && document.body?.style) {
    document.body.style.userSelect = kind ? 'none' : '';
    document.body.style.cursor = kind ?? '';
  }
}

const CURSOR_STYLES: Record<CursorKind, ViewStyle> = {
  default: (macos || web ? {cursor: 'default'} : {}) as ViewStyle,
  pointer: (macos || web ? {cursor: 'pointer'} : {}) as ViewStyle,
  'col-resize': (macos || web ? {cursor: 'col-resize'} : {}) as ViewStyle,
};

/** Style prop for hover cursors on macOS and web. The desktop hosts also hold the cursor themselves, by useHoverCursor. */
export function cursorStyle(kind: CursorKind): ViewStyle {
  return CURSOR_STYLES[kind];
}

/**
 * Has the desktop host hold the cursor while the pointer is over something: the style alone loses to a text under
 * a menu on a Mac. Counted, so that a hovered control that goes away never leaves its cursor behind. A panel and
 * its fields are told to the Mac alone.
 */
export function useHoverCursor(kind: Hovered, active: boolean) {
  useEffect(() => {
    if (!active || !(kind === 'panel' || kind === 'field' ? macos : desktop)) return;
    hovering[kind]++;
    syncCursor();
    return () => {
      hovering[kind] = Math.max(0, hovering[kind] - 1);
      syncCursor();
    };
  }, [kind, active]);
}

/** For a panel that floats over the window, or a text field in one: tells the host while the pointer is over it. */
export function useCursorOver(kind: 'panel' | 'field'): object {
  const [over, setOver] = useState(false);
  useHoverCursor(kind, over);
  return useMemo(() => hoverProps(setOver), []);
}

/** Tracks whether the native Windows window is maximized so the title bar draws the right restore/maximize glyph. */
export function useWindowMaximized(): boolean {
  const [maximized, setMaximized] = useState(false);
  useEffect(() => {
    if (!windows || !window_) return;
    const subscription = windowEmitter().addListener(
      'UmbraticWindowState',
      (event: {maximized?: boolean}) => {
        if (typeof event?.maximized === 'boolean') setMaximized(event.maximized);
      },
    );
    return () => subscription.remove();
  }, []);
  return maximized;
}

export function copyText(text: string) {
  Clipboard.setString(text);
}

/** Scrolls the active multiline text view on macOS so a programmatically inserted newline stays visible. */
export function scrollCaretIntoView() {
  if (macos) window_?.scrollCaretIntoView?.();
}

/** Encodes a local filesystem path into a valid `file://` URI, escaping `#`, `?`, `%`, and spaces cleanly. */
export function fileUri(pathOrUri: string): string {
  if (!pathOrUri) return '';
  if (pathOrUri.startsWith('data:') || pathOrUri.startsWith('http://') || pathOrUri.startsWith('https://')) return pathOrUri;
  if (pathOrUri.startsWith('file://')) return pathOrUri;
  const normalized = pathOrUri.replace(/\\/g, '/');
  const encoded = normalized
    .split('/')
    .map((segment, index) => (index === 0 && /^[A-Za-z]:$/.test(segment) ? segment : encodeURIComponent(segment)))
    .join('/');
  return encoded.startsWith('/') ? `file://${encoded}` : `file:///${encoded}`;
}

/** True when the desktop host can display an OS-native popup context menu (`NSMenu` on macOS, Win32 popup on Windows). */
export function canShowNativeContextMenu(): boolean {
  return desktop && typeof window_?.showContextMenu === 'function';
}

/** Shows a native OS context menu at the current pointer position, resolving to the chosen item id or null if dismissed. */
export async function showNativeContextMenu(items: ContextMenuItem[]): Promise<string | null> {
  if (!desktop || typeof window_?.showContextMenu !== 'function') return null;
  return window_.showContextMenu(items).then(result => (typeof result === 'string' && result ? result : null), () => null);
}

/** Whether the host can copy an image to the system clipboard. */
export function canCopyImage(): boolean {
  return (desktop && typeof window_?.copyImage === 'function') || web;
}

/** Whether the host can save an image to disk or download it. */
export function canSaveImage(): boolean {
  return (desktop && typeof window_?.saveImage === 'function') || (web && typeof document !== 'undefined');
}

const B64 = 'ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/';

function bytesToBase64(bytes: Uint8Array): string {
  const chunks: string[] = [];
  let part = '';
  let i = 0;
  for (; i + 2 < bytes.length; i += 3) {
    const n = (bytes[i] << 16) | (bytes[i + 1] << 8) | bytes[i + 2];
    part += B64[n >> 18] + B64[(n >> 12) & 63] + B64[(n >> 6) & 63] + B64[n & 63];
    if (part.length >= 16384) { chunks.push(part); part = ''; }
  }
  if (i + 1 === bytes.length) {
    const n = bytes[i] << 16;
    part += B64[n >> 18] + B64[(n >> 12) & 63] + '==';
  } else if (i + 2 === bytes.length) {
    const n = (bytes[i] << 16) | (bytes[i + 1] << 8);
    part += B64[n >> 18] + B64[(n >> 12) & 63] + B64[(n >> 6) & 63] + '=';
  }
  if (part) chunks.push(part);
  return chunks.length === 1 ? chunks[0] : chunks.join('');
}

async function resolveDesktopImageUri(uriOrPath: string): Promise<string> {
  if (!uriOrPath.startsWith('http://') && !uriOrPath.startsWith('https://')) return uriOrPath;
  const response = await globalThis.fetch(uriOrPath);
  if (!response.ok) throw new Error('Could not read the image.');
  const media = response.headers.get('content-type')?.split(';')[0]?.trim() || 'image/png';
  const bytes = new Uint8Array(await response.arrayBuffer());
  return `data:${media};base64,${bytesToBase64(bytes)}`;
}

/** Copies an image (file path, file:// URI, http:// loopback media URL, or data: URL) to the system clipboard as image data. */
export async function copyImage(uriOrPath: string): Promise<boolean> {
  if (!uriOrPath) return false;
  if (desktop && typeof window_?.copyImage === 'function') {
    return resolveDesktopImageUri(uriOrPath).then(resolved => window_.copyImage!(resolved)).then(Boolean, () => false);
  }
  if (web && typeof globalThis.fetch === 'function') {
    try {
      const response = await globalThis.fetch(uriOrPath);
      const blob = await response.blob();
      let pngBlob = blob;
      if (blob.type !== 'image/png' && typeof document !== 'undefined' && typeof createImageBitmap === 'function') {
        const bitmap = await createImageBitmap(blob);
        const canvas = document.createElement('canvas');
        canvas.width = bitmap.width;
        canvas.height = bitmap.height;
        const ctx = canvas.getContext('2d');
        if (ctx) {
          ctx.drawImage(bitmap, 0, 0);
          const converted = await new Promise<Blob | null>(resolve => canvas.toBlob(resolve, 'image/png'));
          if (converted) pngBlob = converted;
        }
        bitmap.close?.();
      }
      const nav = globalThis.navigator as {clipboard?: {write?: (items: unknown[]) => Promise<void>}} | undefined;
      const ClipboardItemCtor = (globalThis as {ClipboardItem?: new (items: Record<string, Blob>) => unknown}).ClipboardItem;
      if (nav?.clipboard?.write && ClipboardItemCtor) {
        await nav.clipboard.write([new ClipboardItemCtor({'image/png': pngBlob})]);
        return true;
      }
    } catch {
      return false;
    }
  }
  return false;
}

/** Prompts to save an image to disk (native Save dialog on desktop, or browser download on web). */
export async function saveImage(uriOrPath: string, suggestedName = ''): Promise<boolean> {
  if (!uriOrPath) return false;
  if (desktop && typeof window_?.saveImage === 'function') {
    return resolveDesktopImageUri(uriOrPath).then(resolved => window_.saveImage!(resolved, suggestedName)).then(Boolean, () => false);
  }
  if (web && typeof document !== 'undefined') {
    try {
      const link = document.createElement('a');
      link.href = uriOrPath;
      link.download = suggestedName || 'image.png';
      link.rel = 'noopener';
      document.body.appendChild(link);
      link.click();
      document.body.removeChild(link);
      return true;
    } catch {
      return false;
    }
  }
  return false;
}

/**
 * Calls `pasted` with the images Ctrl+V finds on the clipboard while a text field has the focus. Windows alone: its
 * text field pastes only text, so the host reads the clipboard itself. Returns what stops it.
 */
export function onPastedImages(pasted: (images: {uri: string; mediaType?: string}[]) => void): () => void {
  if (!windows || !window_) return () => undefined;
  const listening = windowEmitter().addListener(
    'UmbraticPaste',
    (event: {images?: {uri: string; mediaType?: string}[]}) => { if (event?.images?.length) pasted(event.images); },
  );
  return () => listening.remove();
}

export function openLink(url: string) {
  Linking.openURL(url).catch(() => undefined);
}

/** Creates a short-lived Blob URL for sandboxed HTML previews on web; returns null on native or unsupported runtimes. */
export function createHtmlBlobUrl(html: string): string | null {
  if (!web || typeof Blob === 'undefined' || typeof URL === 'undefined' || typeof URL.createObjectURL !== 'function') {
    return null;
  }
  return URL.createObjectURL(new Blob([html], {type: 'text/html;charset=utf-8'}));
}

/** A video's bytes, in pieces of base64, as an address a browser plays. */
export function createVideoBlobUrl(parts: string[], type: string): string {
  return URL.createObjectURL(new Blob([joined(parts)], {type}));
}

/** Why a browser cannot play a type of video; null when it can. Asked before there is a player: WebKit on Linux without
 * GStreamer's plugins ends the whole page when it starts one. */
export function whyNoVideo(type: string): string | null {
  if (document.createElement('video').canPlayType(type)) return null;
  return linux ? 'To play videos here, install GStreamer’s “good” and “libav” plugins.' : UNPLAYABLE;
}

/** Releases a Blob URL previously created here. */
export function revokeBlobUrl(url: string): void {
  if (url.startsWith('blob:') && typeof URL !== 'undefined' && typeof URL.revokeObjectURL === 'function') {
    URL.revokeObjectURL(url);
  }
}

/** Shows a folder of this computer in File Explorer, the Finder, or the file manager on Linux. */
export function openFolder(path: string) {
  if (windows) window_?.openFolder?.(path);
  else if (macos) openLink(fileUri(path));
  else if (linux) askLinux({open: path});
}

/** Opens a document of this computer in the person's own app for it. */
export function openDocument(path: string) {
  if (macos) openLink(fileUri(path));
  else if (linux) askLinux({openDocument: path});
}

/** Calls `back` each time the person comes back to Umbratic from another app, a terminal for one. Returns what stops it. */
export function onReturn(back: () => void): () => void {
  const listening = AppState.addEventListener('change', state => { if (state === 'active') back(); });
  const win = desktop && window_
    ? windowEmitter().addListener(
      'UmbraticWindowState',
      (event: {active?: boolean}) => { if (event?.active) back(); },
    )
    : null;
  const onDomFocus = () => back();
  if (web && typeof window !== 'undefined') {
    window.addEventListener('focus', onDomFocus);
  }
  return () => {
    listening.remove();
    win?.remove();
    if (web && typeof window !== 'undefined') {
      window.removeEventListener('focus', onDomFocus);
    }
  };
}

/** Calls `back` when the network is there again, on the hosts that say so (the browser and the Linux app). */
export function onOnline(back: () => void): () => void {
  if (!web) return () => undefined;
  const page = globalThis as unknown as Pick<EventTarget, 'addEventListener' | 'removeEventListener'>;
  page.addEventListener('online', back);
  return () => page.removeEventListener('online', back);
}

/** Calls `blur` whenever the Umbratic window loses focus or the app moves to the background. */
export function onWindowBlur(blur: () => void): () => void {
  const listening = AppState.addEventListener('change', state => { if (state !== 'active') blur(); });
  const win = desktop && window_
    ? windowEmitter().addListener(
      'UmbraticWindowState',
      (event: {active?: boolean}) => { if (event?.active === false) blur(); },
    )
    : null;
  const onDomBlur = () => blur();
  const onVisibility = () => { if (typeof document !== 'undefined' && document.visibilityState === 'hidden') blur(); };
  if (web && typeof window !== 'undefined') {
    window.addEventListener('blur', onDomBlur);
    window.addEventListener('pagehide', onDomBlur);
  }
  if (web && typeof document !== 'undefined') {
    document.addEventListener('visibilitychange', onVisibility);
  }
  return () => {
    listening.remove();
    win?.remove();
    if (web && typeof window !== 'undefined') {
      window.removeEventListener('blur', onDomBlur);
      window.removeEventListener('pagehide', onDomBlur);
    }
    if (web && typeof document !== 'undefined') {
      document.removeEventListener('visibilitychange', onVisibility);
    }
  };
}

/** Runs `flush` before the native host terminates the app, acknowledging once flushed so quit waits only as needed. */
export function onWillTerminate(flush: () => Promise<void> | void): () => void {
  if (!desktop || !window_) return () => undefined;
  const sub = windowEmitter().addListener('UmbraticWillTerminate', () => {
    Promise.resolve()
      .then(() => flush())
      .catch(() => undefined)
      .finally(() => { window_?.ackTerminate?.(); });
  });
  return () => sub.remove();
}

/** A key pressed in a view: Shift, and Mod (⌘ on a Mac, Ctrl elsewhere) as the platform reports them. */
export type KeyInfo = {key: string; shift: boolean; mod: boolean};
/** A key a view wants: by name, or by name with Mod or Shift held ("Mod+Enter" sends when Enter makes a new line). */
export type WantedKey = string | {key: string; mod?: true; shift?: true};

type NativeKey = {nativeEvent: {key?: string; code?: string; shiftKey?: boolean; metaKey?: boolean; ctrlKey?: boolean}};

const EMPTY_KEY_PROPS: object = {keyDownEvents: []};

export type KeyPropsOptions = {
  /** On Windows, handle keys during capture (`PreviewKeyDown`) so focused text inputs do not swallow them.
   * Set `false` on ancestor fallback containers so child inputs receive the key first. Defaults to `true`. */
  capture?: boolean;
};

function windowsKeyCode(key: string): string {
  return key.length === 1 && ((key >= 'a' && key <= 'z') || (key >= 'A' && key <= 'Z')) ? `Key${key.toUpperCase()}` : key;
}

/**
 * Props that hand a view the keys pressed while the focus is inside it. A browser passes every key down; macOS and
 * Windows take only those named in `keyDownEvents`, and only with exactly the modifiers named, so Shift-Enter still
 * reaches a text field. The handler returns true for a key it used, so a browser does nothing more with it.
 */
export function keyProps(keys: WantedKey[], handler: (key: KeyInfo) => boolean, options?: KeyPropsOptions): object {
  if (macos) {
    if (!keys.length) return EMPTY_KEY_PROPS;
    return {
      keyDownEvents: keys.map(key => (typeof key === 'string'
        ? {key}
        : {key: key.key, ...(key.mod ? {metaKey: true} : {}), ...(key.shift ? {shiftKey: true} : {})})),
      // A field of many lines tells every key, not only those asked for: the others are its own.
      onKeyDown: (event: NativeKey) => {
        const info = pressedKey(event);
        if (isWanted(keys, info)) handler(info);
      },
    };
  }
  if (windows) {
    if (!keys.length) return EMPTY_KEY_PROPS;
    const capture = options?.capture !== false;
    const phase = capture ? 1 : 3;
    const onKey = (event: NativeKey) => {
      const info = pressedKey(event);
      if (isWanted(keys, info)) handler(info);
    };
    return {
      keyDownEvents: keys.map(key => (typeof key === 'string'
        ? {code: windowsKeyCode(key), handledEventPhase: phase}
        : {code: windowsKeyCode(key.key), ...(key.mod ? {ctrlKey: true} : {}), ...(key.shift ? {shiftKey: true} : {}), handledEventPhase: phase})),
      ...(capture ? {onKeyDownCapture: onKey} : {onKeyDown: onKey}),
    };
  }
  if (web) {
    if (!keys.length) return {};
    return {
      onKeyDown: (event: {key: string; shiftKey: boolean; metaKey: boolean; ctrlKey: boolean; preventDefault(): void; stopPropagation(): void}) => {
        const mod = event.metaKey || event.ctrlKey;
        const wanted = keys.some(key => (typeof key === 'string'
          ? key === event.key
          : key.key === event.key && (!key.mod || mod) && (!key.shift || event.shiftKey)));
        if (wanted && handler({key: event.key, shift: event.shiftKey, mod})) { event.preventDefault(); event.stopPropagation(); }
      },
    };
  }
  return {};
}

/** Whether a key pressed is one of `keys`, with exactly its modifiers. */
export function isWanted(keys: readonly WantedKey[], info: KeyInfo): boolean {
  // A letter is the same key whatever its case: Shift is told apart by `shift`.
  const same = (wanted: string) => wanted === info.key || (wanted.length === 1 && wanted.toLowerCase() === info.key.toLowerCase());
  return keys.some(key => (typeof key === 'string'
    ? same(key) && !info.mod && !info.shift
    : same(key.key) && !!key.mod === info.mod && !!key.shift === info.shift));
}

/** The key a `TextInput`'s `onKeyPress` or desktop `onKeyDown` reports, with Shift and Mod where the platform says. */
export function pressedKey(event: NativeKey): KeyInfo {
  const {key, code, shiftKey, metaKey, ctrlKey} = event.nativeEvent;
  return {key: key || code || '', shift: !!shiftKey, mod: !!metaKey || (!macos && !!ctrlKey)};
}

/** Where a press or a secondary click was in the window, from its top-left corner, or null when its event does not
 * say: a browser gives it in the page it shows, a desktop host in the window's root view. */
export function pressedAt(event: unknown): {x: number; y: number} | null {
  if (!event || typeof event !== 'object') return null;
  const outer = event as Record<string, unknown>;
  const inner = (outer.nativeEvent && typeof outer.nativeEvent === 'object' ? outer.nativeEvent : {}) as Record<string, unknown>;
  const pair = (from: Record<string, unknown>, x: string, y: string) => (
    typeof from[x] === 'number' && typeof from[y] === 'number' && Number.isFinite(from[x]) && Number.isFinite(from[y])
      ? {x: from[x] as number, y: from[y] as number} : null);
  if (web) return pair(outer, 'clientX', 'clientY') ?? pair(inner, 'clientX', 'clientY');
  return pair(inner, 'pageX', 'pageY');
}

/** Props that call `handler` on a secondary click, with where it was (`pressedAt`): the right button, or Control-click
 * on a Mac. A browser reports it as a context menu; macOS and Windows give it no press, only the button of the touch
 * that ends it. */
export function secondaryProps(handler: ((at: {x: number; y: number} | null) => void) | undefined): object {
  if (!handler) return {};
  if (web) return {onContextMenu: (event: {preventDefault(): void}) => { event.preventDefault(); handler(pressedAt(event)); }};
  if (desktop) {
    return {
      onTouchEnd: (event: {nativeEvent: {button?: number}; stopPropagation?: () => void}) => {
        if (event.nativeEvent.button === 2) {
          event.stopPropagation?.();
          handler(pressedAt(event));
        }
      },
    };
  }
  return {};
}

let scrollingUntil = 0;

/** Marks the window as actively scrolling for `ms` milliseconds so hover states do not churn under a stationary cursor. */
export function noteScrolling(ms = 140): void {
  const until = Date.now() + ms;
  if (until > scrollingUntil) scrollingUntil = until;
}

/** True while a scroll container is actively moving. */
export function isScrolling(): boolean {
  return Date.now() < scrollingUntil;
}

if (web && typeof document !== 'undefined' && typeof window !== 'undefined') {
  document.addEventListener('pointerover', event => settleHover(event.target), {capture: true, passive: true});
  window.addEventListener('blur', () => settleHover(null));
}

/** Hover handlers for a Pressable. Use these rather than `onHoverIn` and `onHoverOut` alone, which can miss the
 * pointer leaving in a browser and stay lit. */
export function pressableHover(set: (hovered: boolean, event?: unknown) => void) {
  return {
    onHoverIn: (event: unknown) => { if (web) holdHover(event, () => set(false)); set(true, event); },
    onHoverOut: (event: unknown) => { if (web) releaseHover(event); set(false, event); },
  };
}

/** Props that tell whether the pointer is over a view, its children included. Pressable's own hover leaves the view
 * when the pointer moves onto a button inside it in a browser; these do not. The event goes along, for `pointerAt`. */
export function hoverProps(set: (hovered: boolean, event?: unknown) => void): object {
  if (web) {
    return {
      onPointerEnter: (e: {pointerType?: string}) => { if (e?.pointerType !== 'touch') { holdHover(e, () => set(false)); set(true, e); } },
      onPointerLeave: (e: {pointerType?: string}) => { if (e?.pointerType !== 'touch') { releaseHover(e); set(false, e); } },
    };
  }
  if (desktop) return {onMouseEnter: (e: unknown) => set(true, e), onMouseLeave: (e: unknown) => set(false, e)};
  return {};
}

/**
 * Where the pointer was at a hover event of `hoverProps`, in the top layer's points, or null when the host does not
 * say. A Mac gives it in the window from the bottom-left corner, so `viewportHeight` turns it right way up.
 */
export function pointerAt(event: unknown, viewportHeight: number): {x: number; y: number} | null {
  if (!event || typeof event !== 'object') return null;
  const outer = event as Record<string, unknown>;
  const inner = (outer.nativeEvent && typeof outer.nativeEvent === 'object' ? outer.nativeEvent : {}) as Record<string, unknown>;
  const pair = (from: Record<string, unknown>, x: string, y: string) => (
    typeof from[x] === 'number' && typeof from[y] === 'number' && Number.isFinite(from[x]) && Number.isFinite(from[y])
      ? {x: from[x] as number, y: from[y] as number} : null);
  if (web) return pair(inner, 'clientX', 'clientY') ?? pair(outer, 'clientX', 'clientY');
  if (macos) {
    const at = pair(inner, 'screenX', 'screenY');
    return at && {x: at.x, y: viewportHeight - at.y};
  }
  if (windows) return pair(inner, 'pageX', 'pageY');
  return null;
}

type SpeechRecognitionAlternativeLike = {transcript?: string};
type SpeechRecognitionResultLike = {isFinal?: boolean; length: number; [index: number]: SpeechRecognitionAlternativeLike | undefined};
type SpeechRecognitionEventLike = {resultIndex?: number; results: {length: number; [index: number]: SpeechRecognitionResultLike | undefined}};
type SpeechRecognitionErrorEventLike = {error?: string; message?: string};
type SpeechRecognitionLike = {
  continuous: boolean;
  interimResults: boolean;
  onresult: ((event: SpeechRecognitionEventLike) => void) | null;
  onend: (() => void) | null;
  onerror: ((event: SpeechRecognitionErrorEventLike) => void) | null;
  start(): void;
  stop(): void;
  abort?(): void;
};
type SpeechRecognitionConstructor = new () => SpeechRecognitionLike;

function webSpeechConstructor(): SpeechRecognitionConstructor | null {
  if (!web) return null;
  const scope = globalThis as {SpeechRecognition?: SpeechRecognitionConstructor; webkitSpeechRecognition?: SpeechRecognitionConstructor};
  return scope.SpeechRecognition ?? scope.webkitSpeechRecognition ?? null;
}

/** Whether voice dictation is available on this host (native desktop dictation, or browser SpeechRecognition). */
export function canDictate(): boolean {
  return macos || windows || !!webSpeechConstructor();
}

/** What dictation tells the message box: the words a browser heard (the system's own dictation types into the field
 * itself), and that it ended by itself. */
export type DictationHandlers = {
  onTranscript?: (text: string) => void;
  onInterim?: (text: string) => void;
  onEnd: () => void;
  onError?: (error: string) => void;
};

/**
 * Starts voice dictation: the system's own into the focused field on macOS and Windows, speech recognition in a
 * browser. `onEnd` is called once if it ends by itself (macOS and a browser say so; Windows cannot). Returns what
 * ends it, or null when it could not start. Ending it with `ask` false only forgets it, for when the system has
 * already stopped (the field or the window lost the focus).
 */
export function startDictation(handlers: DictationHandlers): ((ask?: boolean) => void) | null {
  if (!desktop) return startWebDictation(handlers);
  if (!window_ || typeof window_.startDictation !== 'function') return null;
  let done = false;
  let started = false;
  // macOS says when dictation starts and ends. An end counts only after this one's start, so one left over from
  // before cannot end it.
  const listening = macos
    ? windowEmitter().addListener('UmbraticDictation', (event: {active?: boolean}) => {
      if (event?.active) { started = true; return; }
      if (event?.active !== false || !started || done) return;
      done = true;
      listening?.remove();
      handlers.onEnd();
    })
    : null;
  window_.startDictation();
  return (ask = true) => {
    if (done) return;
    done = true;
    listening?.remove();
    if (ask) window_?.stopDictation?.();
  };
}

/** Whether Umbratic may hear the microphone, for dictation with a model: a Mac asks the person the first time, and
 * says no from then on if they refused. Elsewhere the system decides as the microphone is opened. */
export function requestMicrophone(): Promise<boolean> {
  if (!macos || typeof window_?.requestMicrophone !== 'function') return Promise.resolve(true);
  return window_.requestMicrophone().then(Boolean, () => true);
}

/** Keeps the computer and its screen on while Umbratic is open, or lets them sleep again (macOS IOPMAssertion + NSProcessInfo, Windows SetThreadExecutionState). */
export function setKeepAwake(awake: boolean) {
  if (linux) askLinux({keepAwake: awake});
  else if (desktop) window_?.setKeepAwake?.(awake);
}

/** Checks whether the macOS closed-lid sleep watchdog is currently active in this session. */
export function getKeepAwakeLidClosed(): Promise<boolean> {
  if (!macos || typeof window_?.getKeepAwakeLidClosed !== 'function') return Promise.resolve(false);
  return window_.getKeepAwakeLidClosed().then(Boolean, () => false);
}

/** Enables or disables the crash-safe macOS closed-lid sleep watchdog (asks for administrator permission when enabling). */
export function setKeepAwakeLidClosed(enabled: boolean): Promise<boolean> {
  if (!macos || typeof window_?.setKeepAwakeLidClosed !== 'function') return Promise.resolve(false);
  return window_.setKeepAwakeLidClosed(enabled).then(Boolean);
}

/** A system notification, the channel, task or environment a click on it opens, and whether it plays the system's sound. */
export type SystemNotice = {title: string; body: string; channelId?: string; taskId?: string; computer?: string; sound?: boolean};

/** Where a clicked or tapped system notification leads. */
export type NotificationTarget = {channelId?: string; taskId?: string; computer?: string};

/** The iPhone app's notifications (`native/ios/UMNotifications.mm`). */
const phoneNotices = Platform.OS === 'ios'
  ? NativeModules.UmbraticNotifications as {notify(notice: SystemNotice): void; addListener(name: string): void; removeListeners(count: number): void} | undefined
  : undefined;

/** Shows a system notification (Notification Center on a Mac or an iPhone, a toast on Windows, the notification daemon
 * on Linux). Nothing in a browser. */
export function notify(notice: SystemNotice) {
  if (desktop) window_?.notify?.(notice);
  else if (phoneNotices) phoneNotices.notify(notice);
  else if (linux) askLinux({notify: {title: notice.title, body: notice.body, sound: notice.sound !== false}});
}

/** Calls `open` with the channel, task or environment of each notification the person clicks. Returns what stops it. */
export function onNotificationClick(open: (target: NotificationTarget) => void): () => void {
  if (phoneNotices) {
    const listening = new NativeEventEmitter(NativeModules.UmbraticNotifications).addListener(
      'UmbraticNotificationClick', (event: NotificationTarget) => { if (event) open(event); });
    return () => listening.remove();
  }
  if (!desktop || !window_) return () => undefined;
  const listening = windowEmitter().addListener(
    'UmbraticNotificationClick',
    (event: NotificationTarget) => { if (event) open(event); },
  );
  return () => listening.remove();
}

/**
 * Calls `stopped` when the host gives up on the engine: it stopped again each time it was started again. Until then the
 * host restarts it by itself on the same address and key, and the socket's own reconnect finds it.
 */
export function onEngineStopped(stopped: () => void): () => void {
  if (!desktop || !window_) return () => undefined;
  const listening = windowEmitter().addListener('UmbraticEngineStopped', () => stopped());
  return () => listening.remove();
}

/** Whether the host can start the engine again when asked. */
export const canRestartEngine = desktop && typeof window_?.restartEngine === 'function';

/** Asks the host to start the engine again: its address once it answers, or null. */
export function restartEngine(): Promise<{url: string; key: string; theme?: string} | null> {
  if (!canRestartEngine || !window_?.restartEngine) return Promise.resolve(null);
  return window_.restartEngine().then(engine => (engine && typeof engine.url === 'string' && typeof engine.key === 'string' ? engine : null), () => null);
}

/** Whether Umbratic opens when the person logs in; null where the host cannot say or change it. */
export function getLaunchAtLogin(): Promise<boolean | null> {
  if (linux) return askLinuxFor({openAtLogin: null}).then(on => (typeof on === 'boolean' ? on : null), () => null);
  if (!desktop || typeof window_?.getLaunchAtLogin !== 'function') return Promise.resolve(null);
  return window_.getLaunchAtLogin().then(on => (typeof on === 'boolean' ? on : null), () => null);
}

/** Has Umbratic open, or not, when the person logs in; resolves to whether it now does. */
export function setLaunchAtLogin(on: boolean): Promise<boolean> {
  if (linux) return askLinuxFor({openAtLogin: on}).then(Boolean);
  if (!desktop || typeof window_?.setLaunchAtLogin !== 'function') return Promise.resolve(false);
  return window_.setLaunchAtLogin(on).then(Boolean);
}

/** Starts continuous browser speech recognition; returns a stop callback or null if unsupported. */
function startWebDictation(handlers: DictationHandlers): (() => void) | null {
  const SpeechRecognition = webSpeechConstructor();
  if (!SpeechRecognition) return null;
  const recognition = new SpeechRecognition();
  recognition.continuous = true;
  recognition.interimResults = true;
  let stopped = false;
  let ended = false;
  const finish = () => {
    if (ended) return;
    ended = true;
    handlers.onEnd?.();
  };
  recognition.onresult = event => {
    let finalText = '';
    let interimText = '';
    const start = event.resultIndex ?? 0;
    for (let index = start; index < event.results.length; index++) {
      const result = event.results[index];
      const transcript = result?.[0]?.transcript ?? '';
      if (!transcript) continue;
      if (result?.isFinal) finalText += transcript;
      else interimText += transcript;
    }
    if (finalText) handlers.onTranscript?.(finalText);
    handlers.onInterim?.(interimText);
  };
  recognition.onerror = event => {
    if (stopped && event.error === 'aborted') return;
    handlers.onError?.(event.error || event.message || 'Speech recognition failed.');
    finish();
  };
  recognition.onend = finish;
  try {
    recognition.start();
  } catch (cause) {
    handlers.onError?.(cause instanceof Error ? cause.message : String(cause));
    return null;
  }
  return () => {
    if (stopped) return;
    stopped = true;
    try { recognition.stop(); } catch { recognition.abort?.(); }
  };
}
