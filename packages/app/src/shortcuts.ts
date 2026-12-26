/**
 * Every keyboard shortcut, in one registry: the dispatcher, the Keyboard section of Settings and the tooltips all read
 * it. A chord is written "Mod+Shift+T": Mod is ⌘ on a Mac and Ctrl elsewhere, then Alt, then Shift, then the key.
 * Only the chords the person changed are stored (`Settings.shortcuts`), by id; null there turns a shortcut off.
 */
import defaults from './shortcut-defaults.json';

export type Shortcut = {id: string; label: string; section: string; key: string; fixed?: boolean};
export type Overrides = Record<string, string | null>;
export type ShortcutEvent = {chord: string; repeat: boolean; text?: string};
export type ShortcutAction = {id: string; index?: number};

export const shortcuts: readonly Shortcut[] = defaults;

/** The sections of the Keyboard list, in order. */
export const SECTIONS = [...new Set(shortcuts.map(item => item.section))];

/** Keys that do something but are not shortcuts to rebind: shown at the end of the list for reference. */
export function referenceRows(sendWithEnter: boolean): {label: string; chord: string}[] {
  return [
    {label: 'Send', chord: sendWithEnter ? 'Enter' : 'Mod+Enter'},
    // While the team works: queued where Queue messages is off, steering where it is on.
    {label: 'Send the other way: queue or steer', chord: sendWithEnter ? 'Mod+Enter' : 'Mod+Shift+Enter'},
    {label: 'Edit the suggested reply', chord: 'Tab'},
    {label: 'New line', chord: sendWithEnter ? 'Shift+Enter' : 'Enter'},
    {label: 'Mention a subagent, skill or connector', chord: '@'},
    {label: 'Close what is open', chord: 'Escape'},
  ];
}

const own = (overrides: Overrides, id: string) => Object.prototype.hasOwnProperty.call(overrides, id);

const BY_ID = new Map<string, Shortcut>(shortcuts.map(item => [item.id, item]));
const JUMP_CHORDS = Array.from({length: 9}, (_, index) => `Mod+${index + 1}`);
const ACTION_CACHE = new WeakMap<Overrides, Map<string, ShortcutAction>>();

function actionMap(overrides: Overrides): Map<string, ShortcutAction> {
  let map = ACTION_CACHE.get(overrides);
  if (map) return map;
  map = new Map();
  for (let i = 0; i < shortcuts.length; i++) {
    const item = shortcuts[i];
    if (item.id === 'channel.jump') {
      for (let index = 0; index < JUMP_CHORDS.length; index++) {
        if (!map.has(JUMP_CHORDS[index])) map.set(JUMP_CHORDS[index], {id: item.id, index});
      }
      continue;
    }
    const chord = item.fixed || !own(overrides, item.id) ? item.key : (overrides[item.id] ?? null);
    if (chord && !map.has(chord)) map.set(chord, {id: item.id});
  }
  ACTION_CACHE.set(overrides, map);
  return map;
}

/** The chord a shortcut answers to now, or null when it is off. */
export function binding(id: string, overrides: Overrides): string | null {
  const item = BY_ID.get(id);
  if (!item) return null;
  if (item.fixed || !own(overrides, id)) return item.key;
  return overrides[id] ?? null;
}

/** Every chord a shortcut answers to: one, or Mod+1 to Mod+9 for the jump to a project. */
export function chordsOf(id: string, overrides: Overrides): string[] {
  if (id === 'channel.jump') return JUMP_CHORDS.slice();
  const chord = binding(id, overrides);
  return chord ? [chord] : [];
}

/** Every chord that does something, for the host to take before the focused view sees it. */
export function activeChords(overrides: Overrides, ids?: readonly string[]): string[] {
  const chosen = ids ? shortcuts.filter(item => ids.includes(item.id)) : shortcuts;
  const seen = new Set<string>();
  for (let i = 0; i < chosen.length; i++) {
    const item = chosen[i];
    if (item.id === 'channel.jump') {
      for (let j = 0; j < JUMP_CHORDS.length; j++) seen.add(JUMP_CHORDS[j]);
    } else {
      const chord = binding(item.id, overrides);
      if (chord) seen.add(chord);
    }
  }
  return [...seen];
}

/**
 * True for a chord that also works while a text field has the focus: one with ⌘/Ctrl, or ⌥/Alt with an arrow key.
 * Neither types a character, and the composer has the focus most of the time.
 */
export function worksWhileTyping(chord: string): boolean {
  if (chord.includes('Mod+')) return true;
  if (!chord.includes('Alt+')) return false;
  const lastPlus = chord.lastIndexOf('+');
  return chord.startsWith('Arrow', lastPlus + 1);
}

/** Which shortcut a chord sets off, if any. A held key repeats only nothing: every action here is a step. */
export function shortcutAction(event: ShortcutEvent, overrides: Overrides): ShortcutAction | null {
  if (event.repeat) return null;
  return actionMap(overrides).get(event.chord) ?? null;
}

const MODIFIERS = new Set(['Mod', 'Alt', 'Shift']);
const KEY_NAMES_MAC: Record<string, string> = {
  Mod: '⌘', Alt: '⌥', Shift: '⇧',
  Enter: '↩', Backspace: '⌫', Delete: '⌦', Escape: 'Esc', Space: 'Space',
  ArrowLeft: '←', ArrowRight: '→', ArrowUp: '↑', ArrowDown: '↓', PageUp: 'Page Up', PageDown: 'Page Down',
};
const KEY_NAMES_OTHER: Record<string, string> = {
  Mod: 'Ctrl', Alt: 'Alt', Shift: 'Shift',
  Enter: 'Enter', Backspace: 'Backspace', Delete: 'Delete', Escape: 'Esc', Space: 'Space',
  ArrowLeft: '←', ArrowRight: '→', ArrowUp: '↑', ArrowDown: '↓', PageUp: 'Page Up', PageDown: 'Page Down',
};

/** The caps a chord is drawn with, one per key: ["⌘", "⇧", "T"] on a Mac, ["Ctrl", "Shift", "T"] elsewhere. */
export function chordKeys(chord: string, mac: boolean): string[] {
  const names = mac ? KEY_NAMES_MAC : KEY_NAMES_OTHER;
  // A chord's own key may be "+": the last part is always the key.
  const parts = chord.endsWith('++') ? [...chord.slice(0, -2).split('+').filter(Boolean), '+'] : chord.split('+');
  return parts.map(part => names[part] ?? part);
}

/** A chord in a line of text: "⌘⇧T" on a Mac, "Ctrl+Shift+T" elsewhere. */
export function shortcutLabel(chord: string | null, mac: boolean): string {
  if (!chord) return 'Off';
  return chordKeys(chord, mac).join(mac ? '' : '+');
}

/** A shortcut's chord for a tooltip: "Edit team (⌘⇧E)", or the label alone when it is off. */
export function withShortcut(label: string, id: string, overrides: Overrides, mac: boolean): string {
  const chord = binding(id, overrides);
  return chord ? `${label} (${shortcutLabel(chord, mac)})` : label;
}

/** The physical keys a browser names by `code`, so Alt and Shift do not change what a chord is called. */
const CODES: Record<string, string> = {
  Comma: ',', Period: '.', Slash: '/', Semicolon: ';', Quote: "'", BracketLeft: '[', BracketRight: ']', Backslash: '\\',
  Minus: '-', Equal: '=', Backquote: '`', Space: 'Space', Enter: 'Enter', NumpadEnter: 'Enter',
};
const NAMED = new Set(['Enter', 'Backspace', 'Delete', 'Escape', 'Home', 'End', 'PageUp', 'PageDown', 'ArrowLeft', 'ArrowRight', 'ArrowUp', 'ArrowDown']);
const MODIFIER_KEYS = new Set(['Meta', 'Control', 'Alt', 'Shift', 'CapsLock', 'Fn', 'OS', 'Hyper', 'Super']);

export type KeyPress = {key: string; code?: string; metaKey: boolean; ctrlKey: boolean; altKey: boolean; shiftKey: boolean};

/**
 * The chord of a key press, as the Mac host names it: null for a modifier alone, for Tab, and (on a Mac) for anything
 * with Control, which belongs to text editing there.
 */
export function chordOf(press: KeyPress, mac: boolean): string | null {
  if (mac ? press.ctrlKey : press.metaKey) return null;
  let key: string | null = null;
  const code = press.code ?? '';
  const codeLen = code.length;
  if (codeLen === 4 && code.startsWith('Key')) {
    const ch = code.charCodeAt(3);
    if (ch >= 65 && ch <= 90) key = code[3];
  } else if (codeLen === 6 && code.startsWith('Digit')) {
    const ch = code.charCodeAt(5);
    if (ch >= 48 && ch <= 57) key = code[5];
  } else if (CODES[code]) {
    key = CODES[code];
  } else if (NAMED.has(press.key)) {
    key = press.key;
  } else if (press.key === ' ') {
    key = 'Space';
  } else if (press.key.length === 1) {
    key = press.key.toUpperCase();
  }
  if (!key || key === 'Tab') return null;
  const mod = mac ? press.metaKey : press.ctrlKey;
  if (!mod && !press.altKey && !press.shiftKey) return key;
  let out = '';
  if (mod) out = 'Mod+';
  if (press.altKey) out += 'Alt+';
  if (press.shiftKey) out += 'Shift+';
  return out + key;
}

/** True for a key that only modifies others: pressed alone while recording, it is waited past. */
export function isModifierKey(key: string): boolean {
  return MODIFIER_KEYS.has(key);
}

const RESERVED = new Set(['Mod+Q', 'Mod+W', 'Mod+H', 'Mod+M', 'Mod+C', 'Mod+X', 'Mod+V', 'Mod+A', 'Mod+Z', 'Mod+Shift+Z', 'Mod+Enter', 'Mod+1', 'Mod+2',
  'Mod+3', 'Mod+4', 'Mod+5', 'Mod+6', 'Mod+7', 'Mod+8', 'Mod+9']);

/**
 * Why a chord cannot be given to a shortcut, or null when it can. A chord needs ⌘/Ctrl or ⌥/Alt, so typing never sets
 * one off; it cannot be one the system or text editing keeps; and it cannot already belong to another shortcut,
 * which keeps its chord: nothing is swapped.
 */
export function bindingError(id: string, chord: string, overrides: Overrides, mac: boolean): string | null {
  const parts = chord.split('+');
  if (!parts.includes('Mod') && !parts.includes('Alt')) return mac ? 'Hold ⌘ or ⌥ as part of the chord.' : 'Hold Ctrl or Alt as part of the chord.';
  if (parts.length < 2 || MODIFIERS.has(parts[parts.length - 1])) return 'Press a key with the modifiers.';
  const owner = shortcuts.find(item => item.id !== id && chordsOf(item.id, overrides).includes(chord));
  if (owner) return `That chord already belongs to “${owner.label}”.`;
  if (RESERVED.has(chord)) return 'That chord is kept for the system or for editing text.';
  return null;
}

/**
 * The stored differences after a shortcut gets `chord` (null: off). A chord equal to the shipped one is not kept, so
 * only differences are ever stored.
 */
export function rebind(id: string, chord: string | null, overrides: Overrides): Overrides {
  const next = {...overrides};
  const item = BY_ID.get(id);
  if (!item || item.fixed) return next;
  if (chord === item.key) delete next[id];
  else next[id] = chord;
  return next;
}

/** The differences without one shortcut's: it is back to its shipped chord. */
export function resetOne(id: string, overrides: Overrides): Overrides {
  const next = {...overrides};
  delete next[id];
  return next;
}

/** True when a shortcut answers to something other than its shipped chord. */
export function changed(id: string, overrides: Overrides): boolean {
  const item = BY_ID.get(id);
  return !!item && !item.fixed && own(overrides, id) && overrides[id] !== item.key;
}

/** True when any shortcut differs from what shipped. */
export function anyChanged(overrides: Overrides): boolean {
  return shortcuts.some(item => changed(item.id, overrides));
}
