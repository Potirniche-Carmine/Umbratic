import {useEffect, useState} from 'react';
import {AppState, Clipboard, Linking, NativeEventEmitter, NativeModules, Platform, type ViewStyle} from 'react-native';

/** What the desktop host (macOS or Windows) adds to React Native. In a browser it is absent and each call does nothing. */
type UmbraticWindow = {
  setDragRegion(x: number, y: number, width: number, height: number): void;
  windowCommand?(name: 'minimize' | 'maximize' | 'close'): void;
  setCursor?(kind: string): void;
  addListener?(name: string): void;
  removeListeners?(count: number): void;
};
const window_ = NativeModules.UmbraticWindow as UmbraticWindow | undefined;

export const macos = Platform.OS === 'macos';
export const windows = Platform.OS === 'windows';
export const desktop = macos || windows;
export const web = Platform.OS === 'web';

/** Disables native focus rings on text inputs, selectable text, and custom buttons. */
export const noFocusRing: object = desktop ? {enableFocusRing: false} : {};

/** Room the title bar leaves at its left: the traffic lights macOS draws there, or a margin on Windows and in a browser. */
export const TITLE_INSET = macos ? 78 : 14;

/** Tells the host which rectangle of the window drags it: the empty stretch of the title bar. */
export function setDragRegion(x: number, y: number, width: number, height: number) {
  window_?.setDragRegion(x, y, width, height);
}

/** Sends a window chrome command on Windows (minimize, maximize/restore, close). */
export function windowCommand(name: 'minimize' | 'maximize' | 'close') {
  window_?.windowCommand?.(name);
}

export type CursorKind = 'default' | 'pointer' | 'col-resize';

let dragCursor: CursorKind | null = null;
let hoverPointers = 0;
let hoverResizes = 0;

function syncCursor() {
  const next: CursorKind = dragCursor ?? (hoverResizes > 0 ? 'col-resize' : hoverPointers > 0 ? 'pointer' : 'default');
  window_?.setCursor?.(next);
}

/** Locks the cursor during an active resize drag on desktop hosts, and releases it when called with null. */
export function lockDragCursor(kind: CursorKind | null) {
  dragCursor = kind;
  if (desktop) syncCursor();
}

/** Style prop for hover cursors on macOS and web (Windows updates the cursor natively via useHoverCursor). */
export function cursorStyle(kind: CursorKind): ViewStyle {
  return macos || web ? ({cursor: kind} as ViewStyle) : {};
}

/** Tracks hover cursors on Windows with reference counting so unmounting a hovered control never leaves a stale cursor. */
export function useHoverCursor(kind: 'pointer' | 'col-resize', active: boolean) {
  useEffect(() => {
    if (!windows || !active) return;
    if (kind === 'col-resize') hoverResizes++; else hoverPointers++;
    syncCursor();
    return () => {
      if (kind === 'col-resize') hoverResizes = Math.max(0, hoverResizes - 1);
      else hoverPointers = Math.max(0, hoverPointers - 1);
      syncCursor();
    };
  }, [kind, active]);
}

/** Tracks whether the native Windows window is maximized so the title bar draws the right restore/maximize glyph. */
export function useWindowMaximized(): boolean {
  const [maximized, setMaximized] = useState(false);
  useEffect(() => {
    if (!windows || !window_) return;
    const subscription = new NativeEventEmitter(NativeModules.UmbraticWindow).addListener(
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

export function openLink(url: string) {
  Linking.openURL(url).catch(() => undefined);
}

/** Calls `back` each time the person comes back to Umbratic from another app, a terminal for one. Returns what stops it. */
export function onReturn(back: () => void): () => void {
  const listening = AppState.addEventListener('change', state => { if (state === 'active') back(); });
  const win = windows && window_
    ? new NativeEventEmitter(NativeModules.UmbraticWindow).addListener(
      'UmbraticWindowState',
      (event: {active?: boolean}) => { if (event?.active) back(); },
    )
    : null;
  return () => { listening.remove(); win?.remove(); };
}

/** A key pressed in a view: Shift, and Mod (⌘ on a Mac, Ctrl elsewhere) as the platform reports them. */
export type KeyInfo = {key: string; shift: boolean; mod: boolean};
/** A key a view wants: by name, or by name with Mod held ("Mod+Enter" sends when Enter makes a new line). */
export type WantedKey = string | {key: string; mod: true};

type NativeKey = {nativeEvent: {key?: string; code?: string; shiftKey?: boolean; metaKey?: boolean; ctrlKey?: boolean}};

/**
 * Props that hand a view the keys pressed while the focus is inside it. A browser passes every key down; macOS and
 * Windows take only those named in `keyDownEvents`, and only with exactly the modifiers named, so Shift-Enter still
 * reaches a text field. The handler returns true for a key it used, so a browser does nothing more with it.
 */
export function keyProps(keys: WantedKey[], handler: (key: KeyInfo) => boolean): object {
  if (macos) {
    return {
      keyDownEvents: keys.map(key => (typeof key === 'string' ? {key} : {key: key.key, metaKey: true})),
      onKeyDown: (event: NativeKey) => { handler(pressedKey(event)); },
    };
  }
  if (windows) {
    return {
      keyDownEvents: keys.map(key => (typeof key === 'string'
        ? {code: key, handledEventPhase: 1}
        : {code: key.key, ctrlKey: true, handledEventPhase: 1})),
      onKeyDownCapture: (event: NativeKey) => {
        const info = pressedKey(event);
        const wanted = keys.some(key => (typeof key === 'string' ? key === info.key && !info.mod && !info.shift : key.key === info.key && info.mod && !info.shift));
        if (wanted) handler(info);
      },
    };
  }
  if (web) {
    return {
      onKeyDown: (event: {key: string; shiftKey: boolean; metaKey: boolean; ctrlKey: boolean; preventDefault(): void; stopPropagation(): void}) => {
        const mod = event.metaKey || event.ctrlKey;
        const wanted = keys.some(key => (typeof key === 'string' ? key === event.key : key.key === event.key && mod));
        if (wanted && handler({key: event.key, shift: event.shiftKey, mod})) { event.preventDefault(); event.stopPropagation(); }
      },
    };
  }
  return {};
}

/** The key a `TextInput`'s `onKeyPress` or desktop `onKeyDown` reports, with Shift and Mod where the platform says. */
export function pressedKey(event: NativeKey): KeyInfo {
  const {key, code, shiftKey, metaKey, ctrlKey} = event.nativeEvent;
  return {key: key || code || '', shift: !!shiftKey, mod: !!metaKey || (!macos && !!ctrlKey)};
}

/** Props that call `handler` on a secondary click: the right button, or Control-click on a Mac. A browser reports it
 * as a context menu; macOS gives it no press, only the button of the touch that ends it. */
export function secondaryProps(handler: (() => void) | undefined): object {
  if (!handler) return {};
  if (web) return {onContextMenu: (event: {preventDefault(): void}) => { event.preventDefault(); handler(); }};
  if (macos) return {onTouchEnd: (event: {nativeEvent: {button?: number}}) => { if (event.nativeEvent.button === 2) handler(); }};
  return {};
}

/** Props that tell whether the pointer is over a view, its children included. Pressable's own hover leaves the view
 * when the pointer moves onto a button inside it in a browser; these do not. */
export function hoverProps(set: (hovered: boolean) => void): object {
  if (web) return {onPointerEnter: () => set(true), onPointerLeave: () => set(false)};
  if (desktop) return {onMouseEnter: () => set(true), onMouseLeave: () => set(false)};
  return {};
}
