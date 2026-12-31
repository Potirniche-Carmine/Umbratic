/**
 * Where shortcut chords come from. The Mac host watches the keyboard itself (`UmbraticWindow.configureShortcuts`, the
 * `UmbraticShortcut` event); a browser page hands its key presses to `deliverChord`. Either way the interface says
 * which chords it wants now, whether it is recording one for Settings, and which may also come from a text field.
 */
import {NativeEventEmitter, NativeModules, Platform} from 'react-native';
import type {ShortcutEvent} from './shortcuts';

const mod = NativeModules.UmbraticWindow;
let wanted = {chords: new Set<string>(), recording: false, typing: new Set<string>()};
let configured = false;
const listeners = new Set<(event: ShortcutEvent) => void>();

function sameSet(a: Set<string>, b: string[]): boolean {
  return a.size === b.length && b.every(item => a.has(item));
}

/** Says which chords the interface takes now. */
export function configureShortcuts(chords: string[], recording: boolean, typing: string[]) {
  if (configured && wanted.recording === recording && sameSet(wanted.chords, chords) && sameSet(wanted.typing, typing)) return;
  configured = true;
  wanted = {chords: new Set(chords), recording, typing: new Set(typing)};
  mod?.configureShortcuts?.(chords, recording, typing);
}

/** Calls `listener` with each chord the host takes. */
export function listenShortcuts(listener: (event: ShortcutEvent) => void): () => void {
  listeners.add(listener);
  const native = mod?.configureShortcuts
    ? new NativeEventEmitter(mod).addListener('UmbraticShortcut', (e: ShortcutEvent) => listener(e))
    : null;
  return () => {
    listeners.delete(listener);
    native?.remove();
  };
}

/** True when the Mac host watches the keyboard, so a browser's own handler stays out of it. */
export const nativeShortcuts = Boolean(mod?.configureShortcuts);
/** True while Settings is recording a new shortcut chord. */
export const isRecordingShortcuts = (): boolean => wanted.recording;

export function deliverChord(chord: string, repeat: boolean, editing: boolean): boolean {
  if (!wanted.recording) {
    if (!wanted.chords.has(chord) && !wanted.typing.has(chord)) return false;
    if (editing && !wanted.typing.has(chord)) return false;
  }
  for (const listener of listeners) listener({chord, repeat});
  return true;
}

let apple = Platform.OS === 'macos' || Platform.OS === 'ios';
/** Whether chords are drawn with the Mac's symbols (⌘ ⌥ ⇧) or as Ctrl, Alt and Shift. A browser host says which. */
export const appleKeys = (): boolean => apple;
/** For a browser host: the keyboard in front of the person is a Mac's. */
export const setAppleKeys = (value: boolean) => { apple = value; };
