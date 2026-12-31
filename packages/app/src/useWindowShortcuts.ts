import {useEffect, useMemo, useRef, type RefObject} from 'react';
import {nextWaiting, sidebarOrder} from './attention';
import type {ComposerHandle} from './Composer';
import {pressConfirm, pressEscape, useConfirmActive, useEscapeActive} from './escape';
import {appleKeys, configureShortcuts, listenShortcuts} from './keys';
import {subAgents, type Run} from './runs';
import {activeChords, bindingError, rebind, shortcutAction, worksWhileTyping, type ShortcutAction, type ShortcutEvent} from './shortcuts';
import type {Actions} from './useEngine';
import type {Moves, Now} from './windowMoves';
import type {ChangeUi} from './windowUi';

/** What every screen keeps whatever the engine says: open Settings from anywhere, or at its Keyboard section. */
const ALWAYS = ['settings.open', 'shortcuts.open'];
/** Going somewhere else: from a chat, from the Board and from Settings alike. */
const MOVE = [...ALWAYS, 'home.open', 'channel.switch', 'waiting.next', 'waiting.previous'];
/** What works on the Board too, where no chat is open. */
const OUTSIDE = [...MOVE, 'channel.new', 'channel.jump'];

type Shortcuts = {
  now: () => Now; actions: Actions; moves: Moves; change: ChangeUi; runs: Run[];
  composer: RefObject<ComposerHandle | null>;
  hasSettings: boolean;
  /** The window shows a chat, or a page beside the chats. */
  placed: boolean;
  /** Something open over the window takes the keys. */
  held: boolean;
};

/** The shortcuts that work now; undefined is all of them. */
function idsIn({held, settings, chat}: {held: boolean; settings: boolean; chat: boolean}): string[] | undefined {
  if (held) return ALWAYS;
  if (settings) return MOVE;
  return chat ? undefined : OUTSIDE;
}

export function useWindowShortcuts({now, actions, moves, change, runs, composer, hasSettings, placed, held}: Shortcuts) {
  const {ui: {settings, recording, panel, panelOpen}, channel, settings: {shortcuts: overrides}} = now();

  const toggleThreads = () => {
    const turned = !!channel && panel?.chatId === channel.id && panel.view.kind !== 'roster';
    if (panelOpen && turned) { change({panel: null}); return; }
    const latest = [...runs].reverse().find(run => subAgents(run).length > 0);
    if (latest) moves.openThreads(latest.id); else moves.togglePanel();
  };
  const nextWaitingChat = (by: 1 | -1) => {
    const {channels, snapshot} = now();
    const target = snapshot && nextWaiting(sidebarOrder(channels, snapshot.projects), channel?.id ?? null, by);
    if (target) moves.openChat(target.id);
  };
  const jump = (index = 0) => {
    const project = now().snapshot?.projects.at(index);
    if (project) moves.openProject(project);
  };
  /** What the shortcuts do, by id. */
  const does: Partial<Record<string, (index?: number) => void>> = {
    'settings.open': () => moves.openSettings(settings?.section ?? 'general', settings?.provider),
    'shortcuts.open': () => moves.openSettings('keyboard'),
    'home.open': moves.home,
    'channel.switch': () => change({dialog: {kind: 'jump'}}),
    'waiting.next': () => nextWaitingChat(1),
    'waiting.previous': () => nextWaitingChat(-1),
    'channel.new': moves.newProjectChat,
    'channel.jump': jump,
    ...(channel && {
      'channel.remove': () => { if (now().can('channels.remove')) change({dialog: {kind: 'deleteChat', channel}}); },
      'threads.toggle': toggleThreads,
      'composer.focus': () => composer.current?.focus(),
      'run.stop': () => { if (channel.working) moves.stop(); },
    }),
  };
  const run = ({id, index}: ShortcutAction) => {
    const may = ALWAYS.includes(id) ? hasSettings : placed;
    // What Settings covers is left alone.
    if (may && (!settings || MOVE.includes(id))) does[id]?.(index);
  };
  /** A chord pressed while a shortcut is being recorded: Escape stops; anything else is checked, then kept or refused. */
  const record = (id: string, chord: string) => {
    const refusal = chord === 'Escape' ? null : bindingError(id, chord, overrides, appleKeys());
    if (refusal) { change({recording: {id, refusal}}); return; }
    if (chord !== 'Escape') actions.setSettings({shortcuts: rebind(id, chord, overrides)});
    change({recording: null});
  };
  const hear = (event: ShortcutEvent) => {
    if (recording) { record(recording.id, event.chord); return; }
    if (event.chord === 'Escape') { pressEscape(); return; }
    if (event.chord === 'Enter' && pressConfirm()) return;
    const action = shortcutAction(event, overrides);
    if (action) run(action);
  };
  const latest = useRef(hear);
  latest.current = hear;
  useEffect(() => listenShortcuts(event => latest.current(event)), []);

  // Which chords the host takes now; while recording, every key. Escape and Enter too while something can be closed or
  // confirmed with them, so they work on macOS even when no view holds the focus.
  const escapeActive = useEscapeActive();
  const confirmActive = useConfirmActive();
  const ids = idsIn({held: held || !placed, settings: !!settings, chat: !!channel});
  const wanted = useMemo(() => [...activeChords(overrides, ids), ...(escapeActive ? ['Escape'] : []), ...(confirmActive ? ['Enter'] : [])],
    [overrides, ids, escapeActive, confirmActive]);
  const isRecording = !!recording;
  useEffect(() => {
    // Every chord here holds ⌘/Ctrl or ⌥/Alt; those that type no character also work from a text field, as does Enter
    // for a confirm dialog, whose backdrop may leave the focus in one.
    const typing = wanted.filter(chord => worksWhileTyping(chord) || chord === 'Enter');
    configureShortcuts(isRecording ? [] : wanted, isRecording, isRecording ? [] : typing);
  }, [wanted, isRecording]);
}
