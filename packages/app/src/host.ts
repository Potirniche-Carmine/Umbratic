import {useEffect, useLayoutEffect, useMemo, useState} from 'react';
import {AppState, Clipboard, Linking, NativeEventEmitter, NativeModules, Platform, type ViewStyle} from 'react-native';
import {holdHover, releaseHover, settleHover} from './hover';
import type {NativeContextMenuItem, NativeEngineCoords, NativeSystemNotice, WebSpeechRecognition} from './native';
import type {Theme} from './protocol';
import {toBase64url} from './remote/bytes';
import {installRandom} from './remote/systemRandom';

export type ContextMenuItem = NativeContextMenuItem;
export type CursorKind = 'default' | 'pointer' | 'col-resize';
/** What the pointer is over that says which cursor it is: a control, a resize handle, a panel that floats over the
 * window, or a text field in such a panel. */
type Hovered = 'pointer' | 'col-resize' | 'panel' | 'field';
/** A key pressed in a view: Shift, and Mod (⌘ on a Mac, Ctrl elsewhere) as the platform reports them. */
export type KeyInfo = {key: string; shift: boolean; mod: boolean};
/** A key a view wants: by name, or by name with Mod or Shift held ("Mod+Enter" sends when Enter makes a new line). */
export type WantedKey = string | {key: string; mod?: true; shift?: true};
export type KeyPropsOptions = {
  /** On Windows, handle keys during capture (`PreviewKeyDown`) so focused text inputs do not swallow them.
   * Set `false` on ancestor fallback containers so child inputs receive the key first. Defaults to `true`. */
  capture?: boolean;
};
/** What dictation tells the message box: the words a browser heard (the system's own dictation types into the field
 * itself), and that it ended by itself. */
export type DictationHandlers = {
  onTranscript?: (text: string) => void;
  onInterim?: (text: string) => void;
  onEnd: () => void;
  onError?: (error: string) => void;
};
/** A system notification, the channel, task or environment a click on it opens, and whether it plays the system's sound. */
export type SystemNotice = NativeSystemNotice;
/** Where a clicked or tapped system notification leads. */
export type NotificationTarget = {channelId?: string; taskId?: string; computer?: string};

type NativeKey = {nativeEvent: {key?: string; code?: string; shiftKey?: boolean; metaKey?: boolean; ctrlKey?: boolean}};
type Point = {x: number; y: number};
type SpeechCtor = new () => WebSpeechRecognition;

export const ios = Platform.OS === 'ios';
export const macos = Platform.OS === 'macos';
export const windows = Platform.OS === 'windows';
export const desktop = macos || windows;
export const web = Platform.OS === 'web';

const noop = () => { /* empty */ };
const EMPTY_KEY_PROPS: object = {keyDownEvents: []};
/** What the desktop host (macOS or Windows) adds to React Native. In a browser it is absent and each call does nothing. */
const nativeWindow = desktop ? NativeModules.UmbraticWindow : undefined;
/** The iPhone app's notifications (`native/ios/UMNotifications.mm`). */
const phoneNotices = ios ? NativeModules.UmbraticNotifications : undefined;

/** The Linux app (`apps/linux`) shows the browser build in a window of its own and takes a few requests through the
 * `window.ipc` its web view adds. */
const linuxPost = web && typeof globalThis.ipc?.postMessage === 'function'
  ? globalThis.ipc.postMessage.bind(globalThis.ipc)
  : null;
export const linux = linuxPost !== null;
/** This launch's key, which the page has in its address: the Linux app takes a request only with it, so a page shown in a
 * frame, an artifact for one, asks nothing of the app. */
const linuxKey = linux ? decodeURIComponent(window.location.hash.slice(1)) : '';
let linuxAsked = 0;
const linuxWaiting = new Map<number, (answer: {id: number; result?: unknown; error?: string}) => void>();
if (linux) {
  globalThis.umbraticAnswer = answer => {
    const waiting = linuxWaiting.get(answer.id);
    linuxWaiting.delete(answer.id);
    waiting?.(answer);
  };
}
const askLinux = (request: object) => { linuxPost?.(JSON.stringify({...request, key: linuxKey})); };
/** A request the Linux app answers. */
const askLinuxFor = (request: object): Promise<unknown> => new Promise((resolve, reject) => {
  const id = ++linuxAsked;
  linuxWaiting.set(id, answer => (answer.error !== undefined ? reject(new Error(answer.error)) : resolve(answer.result)));
  askLinux({id, ...request});
});

let sharedWindowEmitter: NativeEventEmitter | null = null;
function listenWindow(event: string, listener: (payload: unknown) => void): () => void {
  if (!nativeWindow) return noop;
  const emitter = sharedWindowEmitter ?? (sharedWindowEmitter = new NativeEventEmitter(nativeWindow));
  const sub = emitter.addListener(event, listener);
  return () => sub.remove();
}

const isRec = (v: unknown): v is Record<string, unknown> => Boolean(v) && typeof v === 'object';
const readNum = (obj: Record<string, unknown>, key: string): number | null =>
  typeof obj[key] === 'number' && Number.isFinite(obj[key]) ? obj[key] : null;
const readStr = (obj: Record<string, unknown>, key: string): string | undefined =>
  typeof obj[key] === 'string' ? obj[key] : undefined;
const readBool = (raw: unknown, key: string): boolean | null =>
  isRec(raw) && typeof raw[key] === 'boolean' ? raw[key] : null;

function readPair(event: unknown, x: string, y: string, preferOuter = false): Point | null {
  if (!isRec(event)) return null;
  const inner = isRec(event.nativeEvent) ? event.nativeEvent : null;
  const pick = (from: Record<string, unknown> | null): Point | null => {
    if (!from) return null;
    const vx = readNum(from, x), vy = readNum(from, y);
    return vx !== null && vy !== null ? {x: vx, y: vy} : null;
  };
  return preferOuter ? (pick(event) ?? pick(inner)) : (pick(inner) ?? pick(event));
}

function makeCursorStyles(enabled: boolean): Record<CursorKind, ViewStyle> {
  const empty: ViewStyle = {};
  if (!enabled) return {default: empty, pointer: empty, 'col-resize': empty};
  const style = (c: string): ViewStyle => ({...empty, ...Object.fromEntries([['cursor', c]])});
  return {default: style('default'), pointer: {cursor: 'pointer'}, 'col-resize': style('col-resize')};
}

function baseHost() {
  return {
    /** Whether a folder of this computer can be shown in the system's file manager. */
    canOpenFolder: false,
    /** Whether a document of this computer can be opened in the person's own app for it. */
    canOpenDocument: false,
    /** Whether the host can start the engine again when asked. */
    canRestartEngine: false,
    canShowNativeContextMenu: false, canCopyImage: false, canSaveImage: false, canDictate: false,
    /** Disables native focus rings on text inputs, selectable text, and custom buttons. */
    noFocusRing: {} as object,
    /** Room the title bar leaves at its left: the traffic lights macOS draws there, or a margin on Windows and in a browser. */
    titleInset: 14,
    cursorStyles: makeCursorStyles(false),
    tracksHoverCursor: (_kind: Hovered): boolean => false,
    setDragRegion: (_x: number, _y: number, _w: number, _h: number) => { /* empty */ },
    suspendDragRegion: false,
    /** Tells the Windows host that the initial React tree has painted so it can uncloak without a white/black flash. */
    windowReady: noop,
    /** Sends a window chrome command on Windows (minimize, maximize/restore, close). */
    windowCommand: (_name: 'minimize' | 'maximize' | 'close') => { /* empty */ },
    setCursor: (_kind: string) => { /* empty */ },
    lockDragCursor: (_kind: CursorKind | null) => { /* empty */ },
    onWindowMaximized: (_listener: (maximized: boolean) => void): (() => void) => noop,
    /** Scrolls the active multiline text view on macOS so a programmatically inserted newline stays visible. */
    scrollCaretIntoView: noop,
    /** Shows a native OS context menu at the current pointer position, resolving to the chosen item id or null if dismissed. */
    showNativeContextMenu: (_items: ContextMenuItem[]): Promise<string | null> => Promise.resolve(null),
    /** Copies an image (file path, file:// URI, http:// loopback media URL, or data: URL) to the system clipboard as image data. */
    copyImage: (_uriOrPath: string): Promise<boolean> => Promise.resolve(false),
    /** Prompts to save an image to disk (native Save dialog on desktop, or browser download on web). */
    saveImage: (_uriOrPath: string, _suggestedName: string): Promise<boolean> => Promise.resolve(false),
    /**
     * Calls `pasted` with the images Ctrl+V finds on the clipboard while a text field has the focus. Windows alone: its
     * text field pastes only text, so the host reads the clipboard itself. Returns what stops it.
     */
    onPastedImages: (_pasted: (images: {uri: string; mediaType?: string}[]) => void): (() => void) => noop,
    /** Shows a folder of this computer in File Explorer, the Finder, or the file manager on Linux. */
    openFolder: (_path: string) => { /* empty */ },
    /** Opens a document of this computer in the person's own app for it. */
    openDocument: (_path: string) => { /* empty */ },
    /** Calls `back` each time the person comes back to Umbratic from another app, a terminal for one. Returns what stops it. */
    onReturn: (back: () => void): (() => void) => {
      const s = AppState.addEventListener('change', st => { if (st === 'active') back(); });
      return () => s.remove();
    },
    /** Calls `back` when the network is there again, on the hosts that say so (the browser and the Linux app). */
    onOnline: (_back: () => void): (() => void) => noop,
    /** Calls `blur` whenever the Umbratic window loses focus or the app moves to the background. */
    onWindowBlur: (blur: () => void): (() => void) => {
      const s = AppState.addEventListener('change', st => { if (st !== 'active') blur(); });
      return () => s.remove();
    },
    /** Runs `flush` before the native host terminates the app, acknowledging once flushed so quit waits only as needed. */
    onWillTerminate: (_flush: () => Promise<void> | void): (() => void) => noop,
    /**
     * Props that hand a view the keys pressed while the focus is inside it. A browser passes every key down; macOS and
     * Windows take only those named in `keyDownEvents`, and only with exactly the modifiers named, so Shift-Enter still
     * reaches a text field. The handler returns true for a key it used, so a browser does nothing more with it.
     */
    keyProps: (_keys: WantedKey[], _handler: (key: KeyInfo) => boolean, _options?: KeyPropsOptions): object => ({}),
    /** Where a press or a secondary click was in the window, from its top-left corner, or null when its event does not
     * say: a browser gives it in the page it shows, a desktop host in the window's root view. */
    pressedAt: (event: unknown): Point | null => readPair(event, 'pageX', 'pageY'),
    /** Props that call `handler` on a secondary click, with where it was (`pressedAt`): the right button, or Control-click
     * on a Mac. A browser reports it as a context menu; macOS and Windows give it no press, only the button of the touch
     * that ends it. */
    secondaryProps: (_handler: ((at: Point | null) => void) | undefined): object => ({}),
    /** Hover handlers for a Pressable. Use these rather than `onHoverIn` and `onHoverOut` alone, which can miss the
     * pointer leaving in a browser and stay lit. */
    pressableHover: (set: (hovered: boolean, event?: unknown) => void) => ({
      onHoverIn: (e: unknown) => set(true, e),
      onHoverOut: (e: unknown) => set(false, e),
    }),
    /** Props that tell whether the pointer is over a view, its children included. Pressable's own hover leaves the view
     * when the pointer moves onto a button inside it in a browser; these do not. The event goes along, for `pointerAt`. */
    hoverProps: (_set: (hovered: boolean, event?: unknown) => void): object => ({}),
    /**
     * Where the pointer was at a hover event of `hoverProps`, in the top layer's points, or null when the host does not
     * say. A Mac gives it in the window from the bottom-left corner, so `viewportHeight` turns it right way up.
     */
    pointerAt: (_event: unknown, _viewportHeight: number): Point | null => null,
    /**
     * Starts voice dictation: the system's own into the focused field on macOS and Windows, speech recognition in a
     * browser. `onEnd` is called once if it ends by itself (macOS and a browser say so; Windows cannot). Returns what
     * ends it, or null when it could not start. Ending it with `ask` false only forgets it, for when the system has
     * already stopped (the field or the window lost the focus).
     */
    startDictation: (_handlers: DictationHandlers): (((ask?: boolean) => void) | null) => null,
    /** Whether Umbratic may hear the microphone, for dictation with a model: a Mac asks the person the first time, and
     * says no from then on if they refused. Elsewhere the system decides as the microphone is opened. */
    requestMicrophone: (): Promise<boolean> => Promise.resolve(true),
    /** Keeps the computer and its screen on while Umbratic is open, or lets them sleep again (macOS IOPMAssertion + NSProcessInfo, Windows SetThreadExecutionState). */
    setKeepAwake: (_awake: boolean) => { /* empty */ },
    /** Checks whether the macOS closed-lid sleep watchdog is currently active in this session. */
    getKeepAwakeLidClosed: (): Promise<boolean> => Promise.resolve(false),
    /** Enables or disables the crash-safe macOS closed-lid sleep watchdog (asks for administrator permission when enabling). */
    setKeepAwakeLidClosed: (_enabled: boolean): Promise<boolean> => Promise.resolve(false),
    notify: (_notice: SystemNotice) => { /* empty */ },
    /** Calls `open` with the channel, task or environment of each notification the person clicks. Returns what stops it. */
    onNotificationClick: (_open: (target: NotificationTarget) => void): (() => void) => noop,
    /**
     * Calls `stopped` when the host gives up on the engine: it stopped again each time it was started again. Until then the
     * host restarts it by itself on the same address and key, and the socket's own reconnect finds it.
     */
    onEngineStopped: (_stopped: () => void): (() => void) => noop,
    /** Asks the host to start the engine again: its address once it answers, or null. */
    restartEngine: (): Promise<NativeEngineCoords | null> => Promise.resolve(null),
    /** Whether Umbratic opens when the person logs in; null where the host cannot say or change it. */
    getLaunchAtLogin: (): Promise<boolean | null> => Promise.resolve(null),
    /** Has Umbratic open, or not, when the person logs in; resolves to whether it now does. */
    setLaunchAtLogin: (_on: boolean): Promise<boolean> => Promise.resolve(false),
  };
}

type Host = ReturnType<typeof baseHost>;

async function resolveDesktopImageUri(uriOrPath: string): Promise<string> {
  if (!uriOrPath.startsWith('http://') && !uriOrPath.startsWith('https://')) return uriOrPath;
  const response = await globalThis.fetch(uriOrPath);
  if (!response.ok) throw new Error('Could not read the image.');
  const media = response.headers.get('content-type')?.split(';')[0]?.trim() ?? 'image/png';
  const b64 = toBase64url(new Uint8Array(await response.arrayBuffer())).replace(/-/g, '+').replace(/_/g, '/');
  return `data:${media || 'image/png'};base64,${b64}${'='.repeat((4 - (b64.length % 4)) % 4)}`;
}

function createNativeHost(): Host {
  const base = baseHost();
  const win = nativeWindow;
  const copyImg = win?.copyImage?.bind(win);
  const saveImg = win?.saveImage?.bind(win);
  const showMenu = win?.showContextMenu?.bind(win);
  const opt = <T>(p: Promise<T> | undefined, fb: T) => (p ? p.catch(() => fb) : Promise.resolve(fb));
  const winCode = (key: string) => (key.length === 1 && ((key >= 'a' && key <= 'z') || (key >= 'A' && key <= 'Z')) ? `Key${key.toUpperCase()}` : key);
  return {
    ...base,
    canOpenFolder: true, canOpenDocument: macos, canDictate: true,
    canRestartEngine: Boolean(win?.restartEngine), canShowNativeContextMenu: Boolean(showMenu),
    canCopyImage: Boolean(copyImg), canSaveImage: Boolean(saveImg),
    noFocusRing: {enableFocusRing: false}, titleInset: macos ? 86 : 14,
    cursorStyles: makeCursorStyles(macos),
    tracksHoverCursor: kind => (kind === 'panel' || kind === 'field' ? macos : true),
    setDragRegion: (x, y, w, h) => win?.setDragRegion(x, y, w, h),
    suspendDragRegion: true,
    windowReady: () => win?.windowReady?.(),
    windowCommand: name => win?.windowCommand?.(name),
    setCursor: kind => win?.setCursor?.(kind),
    lockDragCursor: () => syncCursor(),
    onWindowMaximized: listener => (windows
      ? listenWindow('UmbraticWindowState', raw => { const m = readBool(raw, 'maximized'); if (m !== null) listener(m); })
      : noop),
    scrollCaretIntoView: () => { if (macos) win?.scrollCaretIntoView?.(); },
    showNativeContextMenu: items => opt(showMenu?.(items).then(r => (r && r.length > 0 ? r : null)), null),
    copyImage: uri => (copyImg && uri ? opt(resolveDesktopImageUri(uri).then(copyImg).then(Boolean), false) : Promise.resolve(false)),
    saveImage: (uri, name) => (saveImg && uri ? opt(resolveDesktopImageUri(uri).then(r => saveImg(r, name)).then(Boolean), false) : Promise.resolve(false)),
    onPastedImages: pasted => (windows ? listenWindow('UmbraticPaste', raw => {
      if (!isRec(raw) || !Array.isArray(raw.images)) return;
      const out: {uri: string; mediaType?: string}[] = [];
      for (const entry of raw.images as unknown[]) {
        if (!isRec(entry)) continue;
        const uri = readStr(entry, 'uri');
        if (uri) out.push({uri, mediaType: readStr(entry, 'mediaType')});
      }
      if (out.length) pasted(out);
    }) : noop),
    openFolder: path => { if (windows) win?.openFolder?.(path); else openLink(fileUri(path)); },
    openDocument: path => { if (macos) openLink(fileUri(path)); },
    onReturn: back => {
      const a = base.onReturn(back);
      const b = listenWindow('UmbraticWindowState', raw => { if (readBool(raw, 'active') === true) back(); });
      return () => { a(); b(); };
    },
    onWindowBlur: blur => {
      const a = base.onWindowBlur(blur);
      const b = listenWindow('UmbraticWindowState', raw => { if (readBool(raw, 'active') === false) blur(); });
      return () => { a(); b(); };
    },
    onWillTerminate: flush => listenWindow('UmbraticWillTerminate', () => {
      void Promise.resolve().then(() => flush()).catch(noop).finally(() => win?.ackTerminate?.());
    }),
    keyProps: (keys, handler, options) => {
      if (!keys.length) return EMPTY_KEY_PROPS;
      // A field of many lines tells every key, not only those asked for: the others are its own.
      const onKey = (event: NativeKey) => { const info = pressedKey(event); if (isWanted(keys, info)) handler(info); };
      if (macos) {
        return {
          keyDownEvents: keys.map(k => (typeof k === 'string'
            ? {key: k}
            : {key: k.key, ...(k.mod ? {metaKey: true} : {}), ...(k.shift ? {shiftKey: true} : {})})),
          onKeyDown: onKey,
        };
      }
      const capture = options?.capture !== false;
      const phase = capture ? 1 : 3;
      return {
        keyDownEvents: keys.map(k => (typeof k === 'string'
          ? {code: winCode(k), handledEventPhase: phase}
          : {code: winCode(k.key), ...(k.mod ? {ctrlKey: true} : {}), ...(k.shift ? {shiftKey: true} : {}), handledEventPhase: phase})),
        ...(capture ? {onKeyDownCapture: onKey} : {onKeyDown: onKey}),
      };
    },
    secondaryProps: handler => (handler ? {
      onTouchEnd: (event: {nativeEvent: {button?: number}; stopPropagation?: () => void}) => {
        if (event.nativeEvent.button === 2) { event.stopPropagation?.(); handler(readPair(event, 'pageX', 'pageY')); }
      },
    } : {}),
    hoverProps: set => ({onMouseEnter: (e: unknown) => set(true, e), onMouseLeave: (e: unknown) => set(false, e)}),
    pointerAt: (event, viewportHeight) => {
      if (!macos) return readPair(event, 'pageX', 'pageY');
      const at = readPair(event, 'screenX', 'screenY');
      return at && {x: at.x, y: viewportHeight - at.y};
    },
    startDictation: handlers => {
      if (!win?.startDictation) return null;
      let done = false, started = false;
      // macOS says when dictation starts and ends. An end counts only after this one's start, so one left over from
      // before cannot end it.
      const unsub = macos ? listenWindow('UmbraticDictation', raw => {
        const active = readBool(raw, 'active');
        if (active === true) { started = true; return; }
        if (active !== false || !started || done) return;
        done = true; unsub(); handlers.onEnd();
      }) : noop;
      win.startDictation();
      return (ask = true) => { if (done) return; done = true; unsub(); if (ask) win.stopDictation?.(); };
    },
    requestMicrophone: () => (macos ? opt(win?.requestMicrophone?.().then(Boolean), true) : Promise.resolve(true)),
    setKeepAwake: awake => win?.setKeepAwake?.(awake),
    getKeepAwakeLidClosed: () => (macos ? opt(win?.getKeepAwakeLidClosed?.().then(Boolean), false) : Promise.resolve(false)),
    setKeepAwakeLidClosed: enabled => (macos && win?.setKeepAwakeLidClosed ? win.setKeepAwakeLidClosed(enabled).then(Boolean) : Promise.resolve(false)),
    notify: notice => win?.notify?.(notice),
    onNotificationClick: open => listenWindow('UmbraticNotificationClick', raw => {
      if (isRec(raw)) open({channelId: readStr(raw, 'channelId'), taskId: readStr(raw, 'taskId'), computer: readStr(raw, 'computer')});
    }),
    onEngineStopped: stopped => listenWindow('UmbraticEngineStopped', () => stopped()),
    restartEngine: () => opt(
      win?.restartEngine?.().then(e => {
        if (!e?.url || !e.key) return null;
        const theme: Theme | undefined = e.theme === 'system' || e.theme === 'light' || e.theme === 'dark' ? e.theme : undefined;
        return {url: e.url, key: e.key, theme};
      }),
      null,
    ),
    getLaunchAtLogin: () => opt(win?.getLaunchAtLogin?.().then(on => (typeof on === 'boolean' ? on : null)), null),
    setLaunchAtLogin: on => (win?.setLaunchAtLogin ? win.setLaunchAtLogin(on).then(Boolean) : Promise.resolve(false)),
  };
}

/** Starts continuous browser speech recognition; returns a stop callback or null if unsupported. */
function startWebDictation(SpeechRecognition: SpeechCtor, handlers: DictationHandlers): (() => void) | null {
  const recognition = new SpeechRecognition();
  recognition.continuous = true;
  recognition.interimResults = true;
  let stopped = false, ended = false;
  const finish = () => { if (!ended) { ended = true; handlers.onEnd(); } };
  recognition.onresult = event => {
    let finalText = '', interimText = '';
    for (let i = event.resultIndex ?? 0; i < event.results.length; i++) {
      const result = event.results[i];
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
    handlers.onError?.(event.error ?? event.message ?? 'Speech recognition failed.');
    finish();
  };
  recognition.onend = finish;
  try { recognition.start(); } catch (cause) {
    handlers.onError?.(cause instanceof Error ? cause.message : String(cause));
    return null;
  }
  return () => { if (!stopped) { stopped = true; try { recognition.stop(); } catch { recognition.abort?.(); } } };
}

async function copyImageWeb(uriOrPath: string): Promise<boolean> {
  if (!uriOrPath) return false;
  try {
    let blob = await (await globalThis.fetch(uriOrPath)).blob();
    if (blob.type !== 'image/png' && typeof document !== 'undefined' && typeof createImageBitmap === 'function') {
      const bitmap = await createImageBitmap(blob);
      const canvas = document.createElement('canvas');
      canvas.width = bitmap.width;
      canvas.height = bitmap.height;
      const ctx = canvas.getContext('2d');
      if (ctx) {
        ctx.drawImage(bitmap, 0, 0);
        blob = await new Promise<Blob | null>(resolve => canvas.toBlob(resolve, 'image/png')) ?? blob;
      }
      bitmap.close();
    }
    if (typeof ClipboardItem === 'undefined') return false;
    await navigator.clipboard.write([new ClipboardItem({'image/png': blob})]);
    return true;
  } catch { return false; }
}

function createWebHost(): Host {
  const base = baseHost();
  const hasDoc = typeof document !== 'undefined';
  const hasWin = typeof window !== 'undefined';
  const SpeechCtor = globalThis.SpeechRecognition ?? globalThis.webkitSpeechRecognition ?? null;
  if (hasDoc && hasWin) {
    document.addEventListener('pointerover', event => settleHover(event.target), {capture: true, passive: true});
    window.addEventListener('blur', () => settleHover(null));
  }
  return {
    ...base,
    canOpenFolder: linux, canOpenDocument: linux, canCopyImage: true, canSaveImage: hasDoc,
    canDictate: SpeechCtor !== null, cursorStyles: makeCursorStyles(true),
    lockDragCursor: kind => {
      if (!hasDoc) return;
      document.body.style.userSelect = kind ? 'none' : '';
      document.body.style.cursor = kind ?? '';
    },
    copyImage: copyImageWeb,
    saveImage: (uri, suggestedName) => {
      if (!uri || !hasDoc) return Promise.resolve(false);
      const link = document.createElement('a');
      link.href = uri;
      link.download = suggestedName || 'image.png';
      link.rel = 'noopener';
      document.body.appendChild(link);
      link.click();
      document.body.removeChild(link);
      return Promise.resolve(true);
    },
    openFolder: path => { if (linux) askLinux({open: path}); },
    openDocument: path => { if (linux) askLinux({openDocument: path}); },
    onReturn: back => {
      const a = base.onReturn(back);
      if (!hasWin) return a;
      window.addEventListener('focus', back);
      return () => { a(); window.removeEventListener('focus', back); };
    },
    onOnline: back => {
      if (!hasWin) return noop;
      window.addEventListener('online', back);
      return () => window.removeEventListener('online', back);
    },
    onWindowBlur: blur => {
      const a = base.onWindowBlur(blur);
      const onVis = () => { if (hasDoc && document.visibilityState === 'hidden') blur(); };
      if (hasWin) { window.addEventListener('blur', blur); window.addEventListener('pagehide', blur); }
      if (hasDoc) document.addEventListener('visibilitychange', onVis);
      return () => {
        a();
        if (hasWin) { window.removeEventListener('blur', blur); window.removeEventListener('pagehide', blur); }
        if (hasDoc) document.removeEventListener('visibilitychange', onVis);
      };
    },
    keyProps: (keys, handler) => (!keys.length ? {} : {
      onKeyDown: (event: {key: string; shiftKey: boolean; metaKey: boolean; ctrlKey: boolean; preventDefault(): void; stopPropagation(): void}) => {
        const mod = event.metaKey || event.ctrlKey;
        const wanted = keys.some(k => (typeof k === 'string' ? k === event.key : k.key === event.key && (!k.mod || mod) && (!k.shift || event.shiftKey)));
        if (wanted && handler({key: event.key, shift: event.shiftKey, mod})) { event.preventDefault(); event.stopPropagation(); }
      },
    }),
    pressedAt: event => readPair(event, 'clientX', 'clientY', true),
    secondaryProps: handler => (handler ? {
      onContextMenu: (event: {preventDefault(): void}) => { event.preventDefault(); handler(readPair(event, 'clientX', 'clientY', true)); },
    } : {}),
    pressableHover: set => ({
      onHoverIn: e => { holdHover(e, () => set(false)); set(true, e); },
      onHoverOut: e => { releaseHover(e); set(false, e); },
    }),
    hoverProps: set => ({
      onPointerEnter: (e: {pointerType?: string}) => { if (e.pointerType !== 'touch') { holdHover(e, () => set(false)); set(true, e); } },
      onPointerLeave: (e: {pointerType?: string}) => { if (e.pointerType !== 'touch') { releaseHover(e); set(false, e); } },
    }),
    pointerAt: event => readPair(event, 'clientX', 'clientY'),
    startDictation: handlers => (SpeechCtor ? startWebDictation(SpeechCtor, handlers) : null),
    setKeepAwake: awake => { if (linux) askLinux({keepAwake: awake}); },
    notify: notice => { if (linux) askLinux({notify: {title: notice.title, body: notice.body, sound: notice.sound !== false}}); },
    getLaunchAtLogin: () => (linux ? askLinuxFor({openAtLogin: null}).then(on => (typeof on === 'boolean' ? on : null), () => null) : Promise.resolve(null)),
    setLaunchAtLogin: on => (linux ? askLinuxFor({openAtLogin: on}).then(Boolean) : Promise.resolve(false)),
  };
}

function createPhoneHost(): Host {
  return {
    ...baseHost(),
    notify: notice => phoneNotices?.notify(notice),
    onNotificationClick: open => {
      if (!phoneNotices) return noop;
      const sub = new NativeEventEmitter(phoneNotices).addListener('UmbraticNotificationClick', (e: NotificationTarget | undefined) => {
        if (e) open(e);
      });
      return () => sub.remove();
    },
  };
}

const host: Host = desktop ? createNativeHost() : web ? createWebHost() : createPhoneHost();

export const {
  canOpenFolder, canOpenDocument, canRestartEngine, noFocusRing, titleInset: TITLE_INSET,
  windowReady, windowCommand, scrollCaretIntoView, showNativeContextMenu, copyImage, saveImage,
  onPastedImages, openFolder, openDocument, onReturn, onOnline, onWindowBlur, onWillTerminate,
  keyProps, pressedAt, secondaryProps, pressableHover, hoverProps, pointerAt, startDictation,
  requestMicrophone, setKeepAwake, getKeepAwakeLidClosed, setKeepAwakeLidClosed, notify,
  onNotificationClick, onEngineStopped, restartEngine, getLaunchAtLogin, setLaunchAtLogin,
} = host;
/** Runs the install command again on Linux: `current` when this is the latest version, else Umbratic starts again as
 * the new one and there is no answer. */
export const updateLinux = (): Promise<unknown> => askLinuxFor({update: true});
/**
 * Hands remote control the host's secure random numbers (`UmbraticRandom`), or the browser's in the preview. Null when
 * there is a source; otherwise why this build cannot pair.
 */
export const installDesktopRandom = (): string | null => installRandom(NativeModules.UmbraticRandom);
/** Style prop for hover cursors on macOS and web. The desktop hosts also hold the cursor themselves, by useHoverCursor. */
export const cursorStyle = (kind: CursorKind): ViewStyle => host.cursorStyles[kind];
export const copyText = (text: string) => Clipboard.setString(text);
export const openLink = (url: string) => { void Linking.openURL(url).catch(noop); };
/** True when the desktop host can display an OS-native popup context menu (`NSMenu` on macOS, Win32 popup on Windows). */
export const canShowNativeContextMenu = (): boolean => host.canShowNativeContextMenu;
/** Whether the host can copy an image to the system clipboard. */
export const canCopyImage = (): boolean => host.canCopyImage;
/** Whether the host can save an image to disk or download it. */
export const canSaveImage = (): boolean => host.canSaveImage;
/** Whether voice dictation is available on this host (native desktop dictation, or browser SpeechRecognition). */
export const canDictate = (): boolean => host.canDictate;

let savedDragRegion: [number, number, number, number] = [0, 0, 0, 0];
let dragSuspended = 0;
/** Tells the host which rectangle of the window drags it: the empty stretch of the title bar. */
export function setDragRegion(x: number, y: number, width: number, height: number) {
  savedDragRegion = [x, y, width, height];
  if (dragSuspended === 0) host.setDragRegion(x, y, width, height);
}

/**
 * Temporarily hides the native title-bar drag region while an overlay (such as the file viewer, a dialog or a menu)
 * sits over the window, so controls near the top edge receive clicks instead of being swallowed by the drag band.
 */
export function useSuspendDragRegion(active: boolean) {
  useLayoutEffect(() => {
    if (!active || !host.suspendDragRegion) return;
    if (dragSuspended++ === 0) host.setDragRegion(0, 0, 0, 0);
    return () => {
      dragSuspended = Math.max(0, dragSuspended - 1);
      if (dragSuspended === 0) host.setDragRegion(...savedDragRegion);
    };
  }, [active]);
}

let dragCursor: CursorKind | null = null;
const hovering: Record<Hovered, number> = {pointer: 0, 'col-resize': 0, panel: 0, field: 0};
let lastSentCursor: string | null = null;
function syncCursor() {
  const held = dragCursor ?? (hovering['col-resize'] > 0 ? 'col-resize' : hovering.pointer > 0 ? 'pointer' : hovering.field > 0 ? 'i-beam' : hovering.panel > 0 ? 'arrow' : 'default');
  if (held === lastSentCursor) return;
  lastSentCursor = held;
  host.setCursor(held);
}

/** Locks the cursor during an active resize drag on desktop hosts (and suppresses web text selection), releasing on null. */
export function lockDragCursor(kind: CursorKind | null) {
  dragCursor = kind;
  host.lockDragCursor(kind);
}

/**
 * Has the desktop host hold the cursor while the pointer is over something: the style alone loses to a text under
 * a menu on a Mac. Counted, so that a hovered control that goes away never leaves its cursor behind. A panel and
 * its fields are told to the Mac alone.
 */
export function useHoverCursor(kind: Hovered, active: boolean) {
  useEffect(() => {
    if (!active || !host.tracksHoverCursor(kind)) return;
    hovering[kind]++;
    syncCursor();
    return () => { hovering[kind] = Math.max(0, hovering[kind] - 1); syncCursor(); };
  }, [kind, active]);
}

/** Tracks whether the native Windows window is maximized so the title bar draws the right restore/maximize glyph. */
export function useWindowMaximized(): boolean {
  const [maximized, setMaximized] = useState(false);
  useEffect(() => host.onWindowMaximized(setMaximized), []);
  return maximized;
}

/** Encodes a local filesystem path into a valid `file://` URI, escaping `#`, `?`, `%`, and spaces cleanly. */
export function fileUri(path: string): string {
  if (/^[a-z][a-z0-9+.-]*:/i.test(path) && !/^[a-z]:[\\/]/i.test(path)) return path;
  const normalized = path.replace(/\\/g, '/');
  return encodeURI(normalized.startsWith('/') ? `file://${normalized}` : `file:///${normalized}`).replace(/#/g, '%23').replace(/\?/g, '%3F');
}

/** The key a `TextInput`'s `onKeyPress` or desktop `onKeyDown` reports, with Shift and Mod where the platform says. */
export function pressedKey(event: NativeKey): KeyInfo {
  const {key = '', code = '', shiftKey = false, metaKey = false, ctrlKey = false} = event.nativeEvent;
  const normalized = key || (/^Key[A-Z]$/.test(code) ? code.slice(3).toLowerCase() : code);
  return {key: normalized, shift: shiftKey, mod: macos ? metaKey : ctrlKey};
}

/** Whether a key pressed is one of `keys`, with exactly its modifiers. */
function isWanted(keys: WantedKey[], info: KeyInfo): boolean {
  return keys.some(k => (typeof k === 'string'
    ? info.key === k && !info.mod && !info.shift
    : info.key.toLowerCase() === k.key.toLowerCase() && info.mod === Boolean(k.mod) && info.shift === Boolean(k.shift)));
}

/**
 * Memoizes `keyProps` when the key list is constant and the handler closes over fresh state through a ref or callback.
 */
export function useKeyProps(keys: WantedKey[], handler: (key: KeyInfo) => boolean, options?: KeyPropsOptions): object {
  const capture = options?.capture;
  return useMemo(() => host.keyProps(keys, handler, capture === undefined ? undefined : {capture}), [keys, handler, capture]);
}

/** For a panel that floats over the window, or a text field in one: tells the host while the pointer is over it. */
export function useCursorOver(kind: Hovered): object {
  const [over, setOver] = useState(false);
  useHoverCursor(kind, over);
  return useMemo(() => host.hoverProps(setOver), []);
}

let scrollingUntil = 0;
/** Marks the window as actively scrolling for 180ms so hover states do not churn under a stationary cursor. */
export function noteScroll() { scrollingUntil = Date.now() + 180; }
export const noteScrolling = noteScroll;
/** True while a scroll container is actively moving. */
export function isScrolling(): boolean { return Date.now() < scrollingUntil; }

/** Why a browser cannot play a type of video; null when it can. Asked before there is a player: WebKit on Linux without
 * GStreamer's plugins ends the whole page when it starts one. */
export function whyNoVideo(type: string, fallback: string): string | null {
  if (typeof document === 'undefined' || document.createElement('video').canPlayType(type)) return null;
  return linux ? 'To play videos here, install GStreamer’s “good” and “libav” plugins.' : fallback;
}
