/// <reference lib="dom" />
// The browser's half of the keyboard shortcuts: every key press, before the page's own views see it, is named as a
// chord the way the Mac host names one and offered to the interface. A chord it takes goes no further (browsers
// still reserve a few chords like Ctrl+N, Ctrl+T, and Ctrl+W in Chrome).
import {deliverChord, isRecordingShortcuts, setAppleKeys} from '../../../packages/app/src/keys';
import {chordOf, isModifierKey} from '../../../packages/app/src/shortcuts';

const mac = /Mac|iPhone|iPad/.test(navigator.platform || navigator.userAgent);

function editing(target: EventTarget | null): boolean {
  const element = target as HTMLElement | null;
  if (!element || !element.tagName) return false;
  return element.tagName === 'INPUT' || element.tagName === 'TEXTAREA' || element.isContentEditable;
}

export function startBrowserShortcuts() {
  setAppleKeys(mac);
  document.addEventListener('keydown', event => {
    if (event.isComposing) return;
    // Fast path: regular typing without modifiers (and not Escape) never matches a shortcut unless recording.
    if (!event.metaKey && !event.ctrlKey && !event.altKey && event.key !== 'Escape' && !isRecordingShortcuts()) return;
    if (isModifierKey(event.key)) return;
    const chord = chordOf(event, mac);
    if (!chord) return;
    if (deliverChord(chord, event.repeat, editing(event.target))) {
      event.preventDefault();
      event.stopPropagation();
    }
  }, {capture: true});
}
