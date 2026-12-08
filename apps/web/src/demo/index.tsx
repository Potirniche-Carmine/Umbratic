/// <reference lib="dom" />
// The demo on the website: the interface itself, on a page of the site, with the engine of `engine.ts` in place of
// the real one. The page holds `<div data-umbratic-frame><picture>…</picture><div data-umbratic-app></div></div>`;
// on a screen wide enough for the window, the interface starts in the inner element and the frame is marked
// `running`, which hides the picture. Narrower, the picture stays.
import {AppRegistry} from 'react-native-web';
import App from '../../../../packages/app/src/App';
import {keepDraft} from '../../../../packages/app/src/drafts';
import {pressEscape} from '../../../../packages/app/src/escape';
import {deliverChord, setAppleKeys} from '../../../../packages/app/src/keys';
import {chordOf, isModifierKey} from '../../../../packages/app/src/shortcuts';
import {configure} from './engine';
import {DRAFT} from './world';

const mount = document.querySelector<HTMLElement>('[data-umbratic-app]');
const frame = mount?.closest<HTMLElement>('[data-umbratic-frame]') ?? null;
const wide = window.matchMedia('(min-width: 900px)');
const mac = /Mac|iPhone|iPad/.test(navigator.platform || navigator.userAgent);

/** The visitor clicked or tabbed into the demo, and has not clicked elsewhere on the page since. */
let inside = false;
/** The visitor has used the demo once: from then on it may move the focus inside itself. */
let engaged = false;

/**
 * The interface puts the focus in the message box as it opens, which on a page would pull the visitor down to it
 * and take their keys. Until they use the demo, a focus that the interface asks for inside it is not given, and
 * after that it never scrolls the page.
 */
function holdFocus(root: HTMLElement) {
  const focus = HTMLElement.prototype.focus;
  HTMLElement.prototype.focus = function (this: HTMLElement, options?: FocusOptions) {
    if (!root.contains(this)) return focus.call(this, options);
    if (!engaged) return;
    return focus.call(this, {...options, preventScroll: true});
  };
  const enter = () => { engaged = true; inside = true; };
  root.addEventListener('pointerdown', enter, true);
  root.addEventListener('focusin', enter, true);
  document.addEventListener('pointerdown', event => { if (!root.contains(event.target as Node)) inside = false; }, true);
}

/** The keyboard shortcuts, for the demo alone: a key goes to the interface only while the visitor is in it. */
function listenKeys(root: HTMLElement) {
  setAppleKeys(mac);
  const editing = (target: EventTarget | null) => {
    const element = target as HTMLElement | null;
    return !!element?.tagName && (element.tagName === 'INPUT' || element.tagName === 'TEXTAREA' || element.isContentEditable);
  };
  document.addEventListener('keydown', event => {
    const active = document.activeElement;
    const loose = active === document.body || active === null;
    if (!(root.contains(event.target as Node) || (loose && inside))) return;
    if (event.key === 'Escape' && loose && pressEscape()) { event.preventDefault(); return; }
    if (event.isComposing || isModifierKey(event.key)) return;
    const chord = chordOf(event, mac);
    if (chord && deliverChord(chord, event.repeat, editing(event.target))) {
      event.preventDefault();
      event.stopPropagation();
    }
  }, {capture: true});
}

function start() {
  if (!mount || !wide.matches || frame?.getAttribute('data-umbratic-frame') === 'running') return;
  // A narrower window gets a narrower list of workstreams and team panel, so the chat keeps room.
  if (mount.getBoundingClientRect().width < 1180) configure({sidebarWidth: 200, panelWidth: 270});
  keepDraft(DRAFT.workstream, DRAFT.body);
  holdFocus(mount);
  listenKeys(mount);
  AppRegistry.registerComponent('Umbratic', () => () => <App engine={{url: 'demo', key: 'demo'}} settings={false} />);
  AppRegistry.runApplication('Umbratic', {rootTag: mount});
  frame?.setAttribute('data-umbratic-frame', 'running');
}

start();
wide.addEventListener('change', start);
