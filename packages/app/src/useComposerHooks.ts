import {useCallback, useEffect, useMemo, useRef, useState, useSyncExternalStore} from 'react';
import {PanResponder, type NativeSyntheticEvent, type TextInput, type TextInputKeyPressEventData, type View} from 'react-native';
import type {Speech} from './ComposerMenus';
import {dictating, finishDictating, onDictated, onDictating, startDictating, stopDictating} from './dictating';
import {pressEscape, useEscape} from './escape';
import {desktop, keyProps, lockDragCursor, onWindowBlur, pressedKey, useHoverCursor, web, type KeyInfo, type WantedKey} from './host';
import {indentMarkdownList, isMarkdownListLine} from './listEdit';
import {baseName, offersFor, rank, type MentionKind, type Offer} from './lookup';
import {measure, type Rect} from './Menu';
import type {Connector, Found, FoundKind, Skill} from './protocol';
import type {Mention} from './team';
import {COMPOSER_WIDTH, type useComposerDraft} from './useComposerDraft';
import {runSystemSpeech} from './useFieldDictation';

const MIN_COMPOSER_WIDTH = 440;
const MAX_COMPOSER_WIDTH = 1200;
/** How long typing rests before `@` asks for files. */
const FIND_PAUSE = 30;
/** How long a suggestion is on screen before Enter sends it, so an Enter meant for something else does not. */
const SUGGESTION_SETTLES = 500;
/** What an `@token` may hold: a model's name can have a dot in it, a skill a colon or a slash. */
const TOKEN_CHAR = /[\p{L}\p{N}_.:/-]/u;
const EMPTY_FOUND: {query: string; kind: 'all' | 'file' | 'folder'; files: Found[]} = {query: '', kind: 'all', files: []};

/** The unfinished `@token` the caret is in or at the end of (at the start of the draft or after a space), or null. */
export function tokenAt(text: string, caret: number): {start: number; end: number; query: string} | null {
  if (caret < 0 || caret > text.length) return null;
  let at = caret;
  while (at > 0 && TOKEN_CHAR.test(text.slice(at - 1, at))) at--;
  if (at === 0 || text.slice(at - 1, at) !== '@') return null;
  const start = at - 1;
  if (start > 0 && !/\s/.test(text.slice(start - 1, start))) return null;
  let end = caret;
  while (end < text.length && TOKEN_CHAR.test(text.slice(end, end + 1))) end++;
  return {start, end, query: text.slice(at, caret)};
}

/** Side-edge drag handles to resize the composer width symmetrically. */
export function useSideResize(savedWidth: number | null | undefined, onSaveWidth: ((w: number) => void) | undefined, viewportWidth: number) {
  const [userWidth, setUserWidth] = useState<number | null>(() => savedWidth ?? null);
  const [resizingX, setResizingX] = useState<'left' | 'right' | null>(null);
  const [sideHovered, setSideHovered] = useState<'left' | 'right' | null>(null);
  const [boxWidth, setBoxWidth] = useState(0);
  const [wideEnough, setWideEnough] = useState(true);
  const preferredWidth = Math.max(MIN_COMPOSER_WIDTH, Math.min(MAX_COMPOSER_WIDTH, userWidth ?? COMPOSER_WIDTH));
  const refs = useRef({
    preferredWidth, viewportWidth, onSaveWidth, boxWidth: COMPOSER_WIDTH, trayWidth: 0,
    start: COMPOSER_WIDTH, last: null as number | null, pending: null as number | null, raf: null as number | null,
  });
  Object.assign(refs.current, {preferredWidth, viewportWidth, onSaveWidth});

  useEffect(() => { if (!resizingX && savedWidth !== undefined) setUserWidth(savedWidth); }, [savedWidth, resizingX]);
  useHoverCursor('col-resize', sideHovered !== null);
  useEffect(() => () => {
    lockDragCursor(null);
    if (refs.current.raf !== null) cancelAnimationFrame(refs.current.raf);
  }, []);

  const makePan = useCallback((dragSide: 'left' | 'right') => {
    const flush = () => {
      refs.current.raf = null;
      if (refs.current.pending !== null) setUserWidth(prev => (prev === refs.current.pending ? prev : refs.current.pending));
    };
    /** The model writes its last words, then it ends. */
    const finish = () => {
      if (refs.current.raf !== null) {
        cancelAnimationFrame(refs.current.raf);
        flush();
      }
      refs.current.pending = null;
      setResizingX(null);
      lockDragCursor(null);
      if (refs.current.last !== null) refs.current.onSaveWidth?.(refs.current.last);
    };
    return PanResponder.create({
      onStartShouldSetPanResponder: () => true,
      onMoveShouldSetPanResponder: (_, g) => Math.abs(g.dx) > 2,
      onPanResponderTerminationRequest: () => false,
      onPanResponderGrant: () => {
        const start = refs.current.boxWidth > 0 ? refs.current.boxWidth : refs.current.preferredWidth;
        Object.assign(refs.current, {start, last: start, pending: start});
        setResizingX(dragSide);
        lockDragCursor('col-resize');
      },
      onPanResponderMove: (_, g) => {
        // The box stays centred, so it grows on both sides at once.
        const available = refs.current.trayWidth || refs.current.viewportWidth;
        const maxDrag = Math.min(MAX_COMPOSER_WIDTH, Math.max(MIN_COMPOSER_WIDTH, available - 36));
        const next = Math.round(Math.max(MIN_COMPOSER_WIDTH, Math.min(maxDrag, refs.current.start + (dragSide === 'right' ? g.dx * 2 : -g.dx * 2))));
        if (next === refs.current.pending) return;
        refs.current.pending = next;
        refs.current.last = next;
        refs.current.raf ??= requestAnimationFrame(flush);
      },
      onPanResponderRelease: finish,
      onPanResponderTerminate: finish,
    });
  }, []);

  const onTrayLayout = (width: number) => {
    const next = Math.round(width);
    if (next <= 0 || next === refs.current.trayWidth) return;
    refs.current.trayWidth = next;
    setWideEnough(Math.min(MAX_COMPOSER_WIDTH, Math.max(MIN_COMPOSER_WIDTH, next - 36)) > MIN_COMPOSER_WIDTH + 20);
  };
  const onBoxLayout = (width: number) => {
    const next = Math.round(width);
    if (next <= 0) return;
    refs.current.boxWidth = next;
    if (web) setBoxWidth(next);
  };

  return {
    preferredWidth, boxWidth, wideEnough, resizingX, sideHovered, setSideHovered,
    panLeft: useMemo(() => makePan('left'), [makePan]),
    panRight: useMemo(() => makePan('right'), [makePan]),
    onTrayLayout, onBoxLayout,
  };
}

function searchKindOf(activeKind: MentionKind | null, named: string | undefined): 'all' | 'file' | 'folder' | null {
  if (activeKind === 'file' || activeKind === 'folder') return activeKind;
  return activeKind === null && Boolean(named) ? 'all' : null;
}

/** Manages the `@` mention/file/skill menu, debounced engine file lookup, and selection state. */
export function useComposerMentions(opts: {
  channelId: string; draft: string; caret: number; collapsed: boolean;
  box: React.RefObject<View | null>; input: React.RefObject<TextInput | null>;
  mentions?: Mention[]; leadActions?: Skill[]; connectors?: Connector[]; goal?: string | null;
  onFindFiles?: (query: string, kind?: FoundKind) => Promise<Found[]>; onEnsureLeadActions?: () => void;
  onInsertOffer: (at: {start: number; end: number}, offer: Offer) => void;
}) {
  const {channelId, draft, caret, collapsed, box, input, mentions, leadActions, connectors, goal, onFindFiles, onEnsureLeadActions, onInsertOffer} = opts;
  const [anchor, setAnchor] = useState<Rect | null>(null);
  const [pickedIndex, setPickedIndex] = useState(0);
  const [closed, setClosed] = useState(false);
  const [pickedKind, setPickedKind] = useState<MentionKind | null>(null);
  // The files the engine found for what was typed. Until it answers what is typed now, those it found before that still
  // match stay, so the list does not jump; a late answer to something typed before is left out.
  const [found, setFound] = useState(EMPTY_FOUND);
  const findRef = useRef(0);
  // Warm the engine's folder listing as soon as `@` is typed.
  const warmedRef = useRef(false);
  const onEnsureRef = useRef(onEnsureLeadActions);
  onEnsureRef.current = onEnsureLeadActions;

  // An unfinished @token at the caret offers kinds (Files, Folders, Skills, plus Subagents/Connectors when present)
  // when `@` is alone, narrows to a chosen kind in menu state, or searches everything when typed straight after `@`.
  const token = collapsed ? tokenAt(draft, Math.min(draft.length, caret)) : null;
  const named = token?.query;
  // The lists load as soon as an `@` is typed, so they are there when the menu opens.
  const naming = named !== undefined;
  const activeKind = naming ? pickedKind : null;
  const searchKind = searchKindOf(activeKind, named);

  useEffect(() => {
    if (naming) onEnsureRef.current?.();
    else {
      setPickedKind(null);
      warmedRef.current = false;
    }
  }, [naming]);
  useEffect(() => {
    setPickedKind(null);
    setClosed(false);
    setAnchor(null);
    setPickedIndex(0);
    setFound(EMPTY_FOUND);
  }, [channelId]);
  useEffect(() => {
    if (!naming || !onFindFiles || warmedRef.current) return;
    warmedRef.current = true;
    if (!searchKind) void onFindFiles('').catch(() => null);
  }, [naming, onFindFiles, searchKind]);
  useEffect(() => {
    const asked = ++findRef.current;
    if (!onFindFiles || named === undefined || !searchKind) return;
    const rpcKind: FoundKind | undefined = searchKind === 'all' ? undefined : searchKind;
    const run = () => {
      void onFindFiles(named, rpcKind).then(
        files => { if (findRef.current === asked) setFound({query: named, kind: searchKind, files}); },
        () => { if (findRef.current === asked) setFound({query: named, kind: searchKind, files: []}); },
      );
    };
    if (!named && rpcKind) {
      run();
      return;
    }
    const wait = setTimeout(run, FIND_PAUSE);
    return () => clearTimeout(wait);
  }, [named, searchKind, onFindFiles]);

  const loadingFiles = Boolean(onFindFiles && searchKind) && (found.kind !== searchKind || found.query !== (named ?? ''));
  const files = useMemo(() => {
    if (!onFindFiles || named === undefined || !searchKind) return [];
    if (found.kind === searchKind && found.query === named) return found.files;
    if (!named) return [];
    const pool = searchKind === 'all' ? found.files : found.files.filter(item => item.folder === (searchKind === 'folder'));
    return rank(named, pool, item => ({name: baseName(item), more: [item.path]}));
  }, [named, searchKind, onFindFiles, found]);

  const offered = useMemo<Offer[]>(
    () => (named !== undefined ? offersFor(named, {mentions, skills: leadActions, connectors, files, goal, kind: activeKind, hasFiles: Boolean(onFindFiles)}) : []),
    [named, mentions, leadActions, connectors, files, goal, activeKind, onFindFiles],
  );
  const offering = naming && !closed && (offered.length > 0 || activeKind !== null);
  const picked = offered.length ? Math.max(0, Math.min(pickedIndex, offered.length - 1)) : 0;

  // A menu closed with Esc or a click outside comes back as soon as the name is typed on; arrows start from the first offer.
  useEffect(() => { setPickedIndex(0); }, [named, activeKind]);
  useEffect(() => {
    if (!offering) {
      setAnchor(null);
      setPickedIndex(0);
      return;
    }
    let live = true;
    void measure(box).then(rect => { if (live) setAnchor(rect); });
    return () => { live = false; };
  }, [offering, box]);

  const backToKinds = useCallback(() => {
    setPickedKind(null);
    setPickedIndex(0);
    requestAnimationFrame(() => input.current?.focus());
  }, [input]);

  /** The pick takes the place of the `@token` at the caret; the rest of the draft stays, and the caret goes after it. */
  const take = useCallback((offer: Offer, draftText: string, atCaret: number) => {
    if (offer.kind === 'category') {
      setPickedKind(offer.target);
      setPickedIndex(0);
      requestAnimationFrame(() => input.current?.focus());
      return;
    }
    const at = tokenAt(draftText, Math.min(draftText.length, atCaret));
    if (!at) return;
    setPickedKind(null);
    onInsertOffer(at, offer);
  }, [input, onInsertOffer]);

  return {
    anchor, offered, offering, picked, setPicked: setPickedIndex, activeKind, named, loadingFiles,
    close: () => setClosed(true), reopen: () => { if (closed) setClosed(false); }, backToKinds, take,
  };
}

export function useComposerDictation(opts: {
  channelId: string; speech?: Speech; input: React.RefObject<TextInput | null>; onSpoken: (text: string) => void; getDraft: () => string;
}) {
  const {channelId, speech, input, onSpoken, getDraft} = opts;
  /** The system's dictation, or a browser's, types into this box. */
  const [systemOn, setSystemOn] = useState(false);
  /** The model's dictation, which goes on in the chat it began in while others are open (`dictating.ts`). */
  const live = useSyncExternalStore(onDictating, dictating);
  const modelOn = Boolean(live) && !live?.starting;
  const dictationOn = systemOn || modelOn;
  /** The model on this computer is writing what is said into this chat: its words are in the field, faint until it is
   * stopped. */
  const writing = modelOn && live?.channelId === channelId;
  const refs = useRef({channelId, onSpoken, session: 0, base: '', sys: null as ReturnType<typeof runSystemSpeech>});
  Object.assign(refs.current, {channelId, onSpoken});

  /** Ends the system's dictation at once, with the words that are in the field. `ask` false: the system has already
   * stopped (the field or the window lost the focus), so only the button goes off. */
  const stopSystem = useCallback((ask = true) => {
    refs.current.session++;
    refs.current.sys?.cancel(ask);
    refs.current.sys = null;
    setSystemOn(false);
  }, []);
  /** Ends dictation as the person does, from any chat: the model writes its last words first. */
  const endDictation = useCallback(() => { if (dictating()) finishDictating(); else stopSystem(); }, [stopSystem]);

  useEffect(() => onDictated((id, text) => { if (id === refs.current.channelId) refs.current.onSpoken(text); }), []);
  // The system's dictation ends with the box; the model's goes on in its chat.
  useEffect(() => () => { refs.current.session++; refs.current.sys?.cancel(); refs.current.sys = null; }, []);
  // Escape ends dictation first, wherever the focus is.
  useEscape(endDictation, dictationOn);
  // System dictation stops when the window loses focus; local model dictation stays on until explicitly stopped.
  useEffect(() => (desktop && systemOn ? onWindowBlur(() => stopSystem(false)) : undefined), [systemOn, stopSystem]);

  const toggleDictation = () => {
    if (dictationOn) { endDictation(); return; }
    // The microphone is being opened for the model: it is on in a moment.
    if (live) return;
    input.current?.focus();
    if (speech) { startDictating(speech, channelId); return; }
    const session = ++refs.current.session;
    refs.current.base = getDraft();
    const sys = runSystemSpeech({
      alive: () => refs.current.session === session,
      getBase: () => refs.current.base,
      onText: next => refs.current.onSpoken(next),
      onDone: () => { refs.current.sys = null; setSystemOn(false); },
    });
    if (sys) { refs.current.sys = sys; setSystemOn(true); }
  };

  const onEdit = (text: string): boolean => {
    if (writing) {
      // The field saying again what was put in it is no edit. One by the person keeps the words as they are now and
      // ends the dictation: the model writes all of it anew each time, and would write over the edit.
      if (text === getDraft()) return true;
      stopSystem();
      if (dictating()?.channelId === refs.current.channelId) stopDictating();
    } else if (systemOn) {
      refs.current.base = text;
      refs.current.sys?.reset();
    }
    return false;
  };
  return {systemOn, dictationOn, dictationLoading: Boolean(live?.loading), writing, stopSystem, toggleDictation, onEdit};
}

// Send with Enter: Enter sends, ⌘↩ sends the other way. Off: ⌘↩ sends, ⇧⌘↩ sends the other way. A new line is the field's own.
function enterIntent({shift, mod}: KeyInfo, sendWithEnter: boolean): 'plain' | 'alt' | null {
  if (sendWithEnter) {
    if (!shift && !mod) return 'plain';
    return mod && !shift ? 'alt' : null;
  }
  if (mod && !shift) return 'plain';
  return mod && shift ? 'alt' : null;
}

function buildDesktopKeys(opts: {sendWithEnter: boolean; offering: boolean; onListLine: boolean; hasSuggestion: boolean; canBackToKinds: boolean}): WantedKey[] {
  const wanted: WantedKey[] = opts.sendWithEnter
    ? ['Escape', 'Enter', {key: 'Enter', mod: true}]
    : ['Escape', {key: 'Enter', mod: true}, {key: 'Enter', mod: true, shift: true}];
  if (opts.offering) {
    return [...wanted, 'ArrowUp', 'ArrowDown', 'Tab',
      ...(opts.sendWithEnter ? [] : ['Enter' as const]),
      ...(opts.canBackToKinds ? ['Backspace' as const] : [])];
  }
  if (opts.onListLine) return [...wanted, 'Tab', {key: 'Tab', shift: true}];
  return opts.hasSuggestion ? [...wanted, 'Tab'] : wanted;
}

function handleMentionKey(mentionMenu: ReturnType<typeof useComposerMentions>, info: KeyInfo, draft: ReturnType<typeof useComposerDraft>): boolean {
  if (!mentionMenu.offering) return false;
  if (mentionMenu.activeKind !== null && (info.key === 'Escape' || (info.key === 'Backspace' && mentionMenu.named === ''))) {
    mentionMenu.backToKinds();
    return true;
  }
  if (!mentionMenu.offered.length) return false;
  if (info.key === 'ArrowDown' || info.key === 'ArrowUp') {
    const step = info.key === 'ArrowDown' ? 1 : mentionMenu.offered.length - 1;
    mentionMenu.setPicked((mentionMenu.picked + step) % mentionMenu.offered.length);
    return true;
  }
  const chosen = mentionMenu.offered.at(mentionMenu.picked);
  if (chosen && (info.key === 'Tab' || (info.key === 'Enter' && !info.shift && !info.mod))) {
    mentionMenu.take(chosen, draft.refs.current.draft, draft.refs.current.caret);
    return true;
  }
  return false;
}

export function useComposerKeys(opts: {
  mentionMenu: ReturnType<typeof useComposerMentions>; draft: ReturnType<typeof useComposerDraft>;
  suggested: string | null; suggestedAt: React.RefObject<number>; sendWithEnter: boolean; onSend: (opposite?: boolean) => void;
}) {
  const {mentionMenu, draft, suggested, suggestedAt, sendWithEnter, onSend} = opts;
  /** Returns true for a key it used. */
  const onKey = (info: KeyInfo): boolean => {
    if (handleMentionKey(mentionMenu, info, draft)) return true;
    const offer = !draft.refs.current.draft ? suggested : null;
    if (info.key === 'Tab' && !info.mod) {
      if (offer && !info.shift) {
        draft.startWith(offer, '');
        return true;
      }
      const edited = indentMarkdownList(draft.refs.current.draft, draft.refs.current.caret, info.shift);
      if (edited) {
        draft.setTextAt(edited.text, edited.cursor);
        return true;
      }
      return isMarkdownListLine(draft.refs.current.draft, draft.refs.current.caret);
    }
    if (info.key === 'Enter') {
      const intent = enterIntent(info, sendWithEnter);
      if (intent) {
        if (!offer || Date.now() - suggestedAt.current >= SUGGESTION_SETTLES) onSend(intent === 'alt');
        return true;
      }
    }
    return info.key === 'Escape' ? pressEscape() : false;
  };
  const onKeyRef = useRef(onKey);
  onKeyRef.current = onKey;
  const onKeyPress = useCallback((event: NativeSyntheticEvent<TextInputKeyPressEventData>) => {
    if (!desktop && onKeyRef.current(pressedKey(event))) event.preventDefault();
  }, []);
  const hasSuggestion = Boolean(suggested);
  const canBackToKinds = mentionMenu.offering && mentionMenu.activeKind !== null && mentionMenu.named === '';
  // The keys that choose what is offered are the field's own again once nothing is.
  const desktopKeys = useMemo(
    () => (desktop ? keyProps(buildDesktopKeys({sendWithEnter, offering: mentionMenu.offering, onListLine: draft.onListLine, hasSuggestion, canBackToKinds}), info => onKeyRef.current(info)) : {}),
    [sendWithEnter, mentionMenu.offering, draft.onListLine, hasSuggestion, canBackToKinds],
  );
  return {onKeyPress, desktopKeys};
}
