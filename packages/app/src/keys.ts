import {NativeEventEmitter, NativeModules, Platform} from 'react-native';
import type {ShortcutEvent} from './shortcuts';

/**
 * Where shortcut chords come from. The Mac host watches the keyboard itself (`UmbraticWindow.configureShortcuts`, the
 * `UmbraticShortcut` event); a browser page hands its key presses to `deliverChord`. Either way the interface says
 * which chords it wants now, whether it is recording one for Settings, and which may also come from a text field.
 */
type WindowModule = {
  configureShortcuts?: (chords: string[], recording: boolean, typingShortcuts: string[]) => void;
  addListener?: (name: string) => void;
  removeListeners?: (count: number) => void;
};
const module_ = NativeModules.UmbraticWindow as WindowModule | undefined;

let wanted = {chords: new Set<string>(), recording: false, typing: new Set<string>()};
let configured = false;
const listeners = new Set<(event: ShortcutEvent) => void>();

function sameSet(a: Set<string>, b: string[]): boolean {
  if (a.size !== b.length) return false;
  for (let i = 0; i < b.length; i++) if (!a.has(b[i])) return false;
  return true;
}

/** Says which chords the interface takes now. */
export function configureShortcuts(chords: string[], recording: boolean, typing: string[]) {
  if (configured && wanted.recording === recording && sameSet(wanted.chords, chords) && sameSet(wanted.typing, typing)) return;
  configured = true;
  wanted = {chords: new Set(chords), recording, typing: new Set(typing)};
  module_?.configureShortcuts?.(chords, recording, typing);
}

/** Calls `listener` with each chord the host takes. */
export function listenShortcuts(listener: (event: ShortcutEvent) => void): () => void {
  listeners.add(listener);
  let native: {remove(): void} | null = null;
  if (module_?.configureShortcuts) native = new NativeEventEmitter(NativeModules.UmbraticWindow).addListener('UmbraticShortcut', event => listener(event as ShortcutEvent));
  return () => { listeners.delete(listener); native?.remove(); };
}

/** True when the Mac host watches the keyboard, so a browser's own handler stays out of it. */
export const nativeShortcuts = !!module_?.configureShortcuts;

/** True while Settings is recording a new shortcut chord. */
export function isRecordingShortcuts(): boolean {
  return wanted.recording;
}

/**
 * A browser's key press, as a chord. Taken (true) when the interface wants it: while recording, any chord; otherwise
 * one it asked for, and from a text field only a typing chord, as the Mac host decides.
 */
export function deliverChord(chord: string, repeat: boolean, editing: boolean): boolean {
  if (!wanted.recording) {
    if (!wanted.chords.has(chord) && !wanted.typing.has(chord)) return false;
    if (editing && !wanted.typing.has(chord)) return false;
  }
  listeners.forEach(listener => listener({chord, repeat}));
  return true;
}

let apple = Platform.OS === 'macos' || Platform.OS === 'ios';

/** Whether chords are drawn with the Mac's symbols (⌘ ⌥ ⇧) or as Ctrl, Alt and Shift. A browser host says which. */
export function appleKeys(): boolean {
  return apple;
}

/** For a browser host: the keyboard in front of the person is a Mac's. */
export function setAppleKeys(value: boolean) {
  apple = value;
}
