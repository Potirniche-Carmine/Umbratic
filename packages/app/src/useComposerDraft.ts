import {useCallback, useEffect, useLayoutEffect, useRef, useState} from 'react';
import type {TextInput} from 'react-native';
import {draftHeightOf, draftImagesOf, draftOf, flushDrafts, keepDraft, keepDraftHeight, keepDraftImages, loadDraftImages, sendDraft, stillCurrent} from './drafts';
import {macos, onPastedImages, scrollCaretIntoView, web} from './host';
import {caretAfter, continueMarkdownList, isMarkdownListLine, normalizeMarkdownLists, startMarkdownList} from './listEdit';
import {offerText, type Offer} from './lookup';
import type {ImageAttachment} from './protocol';

export const COMPOSER_WIDTH = 860;
export const LINE = 22;
/** Two lines at rest, so a short prompt never resizes the box. */
export const MIN_HEIGHT = LINE * 2 + 4;
export const MAX_HEIGHT = LINE * 8 + 4;

const IMAGE_EXT_RE = /\.(png|jpe?g|gif|webp|bmp|tiff?)$/i;
const EMPTY_IMAGES: IdentifiedImage[] = [];

export type IdentifiedImage = ImageAttachment & {id: number};

export function isImagePasteFile(file: {type?: string; uri?: string}): boolean {
  if (file.type?.startsWith('image/')) return true;
  const uri = file.uri ?? '';
  return uri.startsWith('data:image/') || IMAGE_EXT_RE.test(uri);
}

function initialHeight(channelId: string, text: string): number {
  if (!text) return MIN_HEIGHT;
  const saved = draftHeightOf(channelId);
  return Math.min(MAX_HEIGHT, Math.max(MIN_HEIGHT, saved ?? text.split('\n').length * LINE + 4));
}

function applyWebCursor(node: HTMLTextAreaElement, draft: string, state: {cursor: number; measured: number; scrollCaret: boolean}) {
  node.setSelectionRange(state.cursor, state.cursor);
  if (!state.scrollCaret || state.measured <= MAX_HEIGHT) return;
  if (state.cursor >= draft.length) {
    node.scrollTop = node.scrollHeight;
    return;
  }
  const caretBottom = draft.slice(0, state.cursor).split('\n').length * LINE + 4;
  if (caretBottom > node.scrollTop + MAX_HEIGHT) node.scrollTop = caretBottom - MAX_HEIGHT;
  else if (caretBottom - LINE < node.scrollTop) node.scrollTop = Math.max(0, caretBottom - LINE);
}

function growWebTextArea(
  node: HTMLTextAreaElement, draft: string, layout: {widthKey: number; height: number; pendingCursor: number | null},
): {next: number; measured: number} {
  // A scrollbar that takes room (a mouse's, always shown) would re-wrap the text as the field reaches its last line.
  if (node.style.scrollbarWidth !== 'none') node.style.scrollbarWidth = 'none';
  // Fast path: empty or short single-line text already at MIN_HEIGHT cannot wrap, skipping a forced layout reflow.
  const safeChars = Math.max(20, Math.floor((layout.widthKey - 32) / 11));
  if (layout.pendingCursor === null && !draft.includes('\n') && (draft.length === 0 || (draft.length <= safeChars && layout.height === MIN_HEIGHT))) {
    node.style.height = `${MIN_HEIGHT}px`;
    node.style.overflowY = 'hidden';
    return {next: MIN_HEIGHT, measured: MIN_HEIGHT};
  }
  const prevScroll = node.scrollTop;
  node.style.height = '0px';
  const measured = node.scrollHeight;
  const next = Math.min(MAX_HEIGHT, Math.max(MIN_HEIGHT, measured));
  node.style.height = `${next}px`;
  node.style.overflowY = measured > MAX_HEIGHT ? 'auto' : 'hidden';
  if (measured > MAX_HEIGHT) node.scrollTop = prevScroll;
  return {next, measured};
}

function attachWebPaste(input: React.RefObject<TextInput | null>, appendImages: (pasted: ImageAttachment[]) => void) {
  const node = input.current;
  if (!web || !(node instanceof HTMLTextAreaElement)) return;
  const onPaste = (event: ClipboardEvent) => {
    const files = Array.from(event.clipboardData?.files ?? []).filter(f => f.type.startsWith('image/'));
    if (!files.length) return;
    event.preventDefault();
    for (const file of files) {
      const reader = new FileReader();
      reader.onload = () => { if (typeof reader.result === 'string') appendImages([{uri: reader.result, mediaType: file.type || undefined}]); };
      reader.readAsDataURL(file);
    }
  };
  node.addEventListener('paste', onPaste);
  return () => node.removeEventListener('paste', onPaste);
}

function replaceImages(prev: IdentifiedImage[], next: IdentifiedImage[]): IdentifiedImage[] {
  if (next.length) return next;
  return prev.length ? EMPTY_IMAGES : prev;
}

type DraftRefs = {
  channelId: string; draft: string; height: number; images: IdentifiedImage[]; autoFocus?: boolean; onChannelSwitch: () => void;
  caret: number; sel: {start: number; end: number}; webCursor: number | null; webScroll: boolean; caretScroll: boolean; sent: boolean;
};

function useDraftChannelSync(opts: {
  channelId: string; draft: string; images: IdentifiedImage[]; autoFocus?: boolean;
  input: React.RefObject<TextInput | null>; refs: React.RefObject<DraftRefs>;
  withIds: (list: ImageAttachment[]) => IdentifiedImage[];
  setDraft: (t: string) => void; setOnListLine: (v: boolean) => void;
  setImages: React.Dispatch<React.SetStateAction<IdentifiedImage[]>>;
  setSelection: (s: {start: number; end: number} | undefined) => void; setHeight: (h: number) => void;
}) {
  const {channelId, draft, images, autoFocus, input, refs, withIds, setDraft, setOnListLine, setImages, setSelection, setHeight} = opts;
  useEffect(() => { if (stillCurrent(refs.current.channelId, channelId, refs.current.draft, draft)) keepDraft(channelId, draft); }, [channelId, draft, refs]);
  // The pictures go with the text: kept for the channel at once, saved shortly after.
  useEffect(() => {
    if (stillCurrent(refs.current.channelId, channelId, refs.current.images, images)) {
      keepDraftImages(channelId, images.map(({uri, mediaType}) => (mediaType ? {uri, mediaType} : {uri})));
    }
  }, [channelId, images, refs]);
  // Keep the composer mounted across channel switches: save the active draft, flush the previous channel on switch,
  // and hydrate the newly opened channel's draft synchronously before paint without tearing down native TextInput or PanResponder instances.
  useLayoutEffect(() => {
    if (refs.current.channelId === channelId) return;
    const prevId = refs.current.channelId;
    refs.current.channelId = channelId;
    void flushDrafts(prevId);
    refs.current.onChannelSwitch();
    const nextDraft = draftOf(channelId);
    const nextHeight = initialHeight(channelId, nextDraft);
    const nextImages = withIds(draftImagesOf(channelId));
    Object.assign(refs.current, {
      draft: nextDraft, height: nextHeight, images: nextImages,
      caret: nextDraft.length, sel: {start: nextDraft.length, end: nextDraft.length}, webCursor: null, sent: false,
    });
    setDraft(nextDraft);
    setOnListLine(isMarkdownListLine(nextDraft, nextDraft.length));
    setImages(prev => replaceImages(prev, nextImages));
    setSelection(undefined);
    setHeight(nextHeight);
    if (!refs.current.autoFocus) return;
    const frame = requestAnimationFrame(() => input.current?.focus());
    return () => cancelAnimationFrame(frame);
  }, [channelId, input, refs, withIds, setDraft, setOnListLine, setImages, setSelection, setHeight]);
  // After a restart the pictures are in the engine only: fetched when the channel opens with none here.
  useEffect(() => {
    if (refs.current.images.length) return;
    let alive = true;
    void loadDraftImages(channelId).then(list => {
      if (!alive || !list.length || refs.current.channelId !== channelId || refs.current.images.length) return;
      const loaded = withIds(list);
      refs.current.images = loaded;
      setImages(loaded);
    });
    return () => { alive = false; };
  }, [channelId, refs, withIds, setImages]);
  useEffect(() => () => { void flushDrafts(refs.current.channelId); }, [refs]);
  useEffect(() => {
    if (!autoFocus) return;
    const frame = requestAnimationFrame(() => input.current?.focus());
    return () => cancelAnimationFrame(frame);
  }, [autoFocus, input]);
}

function useDraftAutoGrow(opts: {
  channelId: string; draft: string; preferredWidth: number; boxWidth: number;
  input: React.RefObject<TextInput | null>; refs: React.RefObject<DraftRefs>;
  setHeight: React.Dispatch<React.SetStateAction<number>>;
}) {
  const {channelId, draft, preferredWidth, boxWidth, input, refs, setHeight} = opts;
  // Web <textarea> cannot auto-grow from minHeight/maxHeight alone: measure its own scrollHeight synchronously before
  // paint so line wraps expand immediately with zero mirror mismatch or frame lag. Desktop hosts (Windows/macOS)
  // measure TextInput natively in Yoga via minHeight/maxHeight in the same layout pass.
  useLayoutEffect(() => {
    const node = input.current;
    if (!web || !(node instanceof HTMLTextAreaElement)) return;
    const isCurrent = refs.current.channelId === channelId && refs.current.draft === draft;
    const widthKey = Math.min(boxWidth || COMPOSER_WIDTH, preferredWidth);
    const {next, measured} = growWebTextArea(node, draft, {widthKey, height: refs.current.height, pendingCursor: refs.current.webCursor});
    if (isCurrent) keepDraftHeight(channelId, next > MIN_HEIGHT ? next : undefined);
    if (refs.current.webCursor !== null) {
      const cursor = refs.current.webCursor;
      const scrollCaret = refs.current.webScroll;
      refs.current.webCursor = null;
      refs.current.webScroll = false;
      applyWebCursor(node, draft, {cursor, measured, scrollCaret});
    }
    setHeight(prev => (prev === next ? prev : next));
  }, [channelId, draft, preferredWidth, boxWidth, input, refs, setHeight]);

  // After a list continued at a new line commits to macOS NSTextView, reveal the caret line.
  useEffect(() => {
    if (!refs.current.caretScroll) return;
    refs.current.caretScroll = false;
    if (!macos) return;
    const frame = requestAnimationFrame(() => scrollCaretIntoView());
    return () => cancelAnimationFrame(frame);
  }, [draft, refs]);
}

function prefixCommand(command: string, text: string): string {
  const rest = text.trim();
  return rest.startsWith(`${command} `) || rest === command ? `${rest} ` : `${command} ${rest}${rest ? ' ' : ''}`;
}

function appendToken(text: string, token: string): string {
  return `${text}${text && !/\s$/.test(text) ? ' ' : ''}${token} `;
}

function computeDraftEdit(prev: string, next: string, caret: number, sel: {start: number; end: number}) {
  const listEdit = continueMarkdownList(prev, next, caret) ?? startMarkdownList(prev, next, caret);
  if (listEdit) return {text: listEdit.text, cursor: listEdit.cursor, scroll: true};
  return {text: next, cursor: caretAfter(prev, next, sel), scroll: false};
}

function prepareSendPayload(draft: string, suggested: string | null, images: IdentifiedImage[]) {
  /** What this last put in the field, so the field saying it again is no edit. */
  const written = draft.length > 0 ? draft : (suggested ?? '');
  const body = normalizeMarkdownLists(written.replace(/\r\n?/g, '\n')).trim();
  const attached = images.map(({uri, mediaType}) => (mediaType ? {uri, mediaType} : {uri}));
  return body || attached.length ? {written, body, attached} : null;
}

function buildOfferEdit(text: string, at: {start: number; end: number}, offer: Exclude<Offer, {kind: 'goal'}>): {next: string; cursor: number} {
  let insert = offerText(offer);
  const rest = text.slice(at.end);
  if (/^\s/.test(rest)) insert = insert.trimEnd();
  return {next: text.slice(0, at.start) + insert + rest, cursor: at.start + insert.length + (insert.endsWith(' ') ? 0 : 1)};
}

/** Owns the draft field state: text, images, height, web auto-grow, clipboard paste, list editing, and channel sync. */
export function useComposerDraft(opts: {
  channelId: string; preferredWidth: number; boxWidth: number; autoFocus?: boolean; remote?: boolean; onChannelSwitch: () => void;
}) {
  const {channelId, preferredWidth, boxWidth, autoFocus, remote, onChannelSwitch} = opts;
  const [draft, setDraft] = useState(() => draftOf(channelId));
  const [height, setHeight] = useState(() => initialHeight(channelId, draftOf(channelId)));
  const [selection, setSelection] = useState<{start: number; end: number} | undefined>();
  const [onListLine, setOnListLine] = useState(() => isMarkdownListLine(draft, draft.length));
  /** Where the caret was last told to be: a caret moved without typing re-reads the `@token` it is in. */
  const [, setCaretSeen] = useState(-1);
  const nextImageId = useRef(0);
  const withIds = useCallback((list: ImageAttachment[]) => (list.length ? list.map(img => ({...img, id: ++nextImageId.current})) : EMPTY_IMAGES), []);
  const [images, setImages] = useState<IdentifiedImage[]>(() => withIds(draftImagesOf(channelId)));

  const input = useRef<TextInput>(null);
  const refs = useRef<DraftRefs>({
    channelId, draft, height, images, autoFocus, onChannelSwitch,
    caret: draft.length, sel: {start: draft.length, end: draft.length}, webCursor: null, webScroll: false, caretScroll: false, sent: false,
  });
  Object.assign(refs.current, {draft, height, images, autoFocus, onChannelSwitch});

  const applyCursor = useCallback((cursor: number) => {
    Object.assign(refs.current, {caret: cursor, sel: {start: cursor, end: cursor}});
    if (web) refs.current.webCursor = cursor;
    else if (macos) {
      // The Mac's field takes a new `selection` before a new `value` given with it, and then keeps the caret as far
      // from the end as it was: placed a frame later, once the text is in, it lands where it is meant to. Text changed
      // meanwhile keeps the caret the field gave it.
      const text = refs.current.draft;
      requestAnimationFrame(() => { if (refs.current.draft === text) setSelection({start: cursor, end: cursor}); });
    } else setSelection({start: cursor, end: cursor});
  }, []);

  const setTextAt = useCallback((next: string, cursor: number, scroll = false) => {
    Object.assign(refs.current, {draft: next, caret: cursor, sel: {start: cursor, end: cursor}});
    if (scroll) {
      refs.current.caretScroll = true;
      if (web) refs.current.webScroll = true;
    }
    setDraft(next);
    setOnListLine(isMarkdownListLine(next, cursor));
    if (cursor !== next.length || web) applyCursor(cursor);
  }, [applyCursor]);

  const appendImages = useCallback((pasted: ImageAttachment[]) => {
    const added = remote ? pasted.filter(img => img.uri.startsWith('data:')) : pasted;
    if (added.length) setImages(prev => [...prev, ...added.map(img => ({...img, id: ++nextImageId.current}))]);
  }, [remote]);

  useDraftAutoGrow({channelId, draft, preferredWidth, boxWidth, input, refs, setHeight});
  // On Windows the host hands over a pasted picture: it goes to the message box the caret is in.
  useEffect(() => onPastedImages(pasted => { if (input.current?.isFocused()) appendImages(pasted); }), [appendImages]);
  useEffect(() => attachWebPaste(input, appendImages), [appendImages]);
  useDraftChannelSync({channelId, draft, images, autoFocus, input, refs, withIds, setDraft, setOnListLine, setImages, setSelection, setHeight});

  const focusSoon = useCallback(() => { requestAnimationFrame(() => input.current?.focus()); }, []);

  // Puts dictated words in the field with the caret after them, and keeps the newest of them in sight.
  const applySpoken = useCallback((next: string) => {
    if (next === refs.current.draft) return;
    Object.assign(refs.current, {draft: next, caretScroll: true, ...(web ? {webScroll: true} : {})});
    setDraft(next);
    if (macos) {
      // The Mac's field keeps its caret as far from the end as it was when its text is replaced, so a caret at the end
      // stays there as the words grow. One placed from here would land a moment after the words, at where they ended
      // before, and pull the caret and the scroll back each time.
      Object.assign(refs.current, {caret: next.length, sel: {start: next.length, end: next.length}});
      setSelection(undefined);
    } else applyCursor(next.length);
  }, [applyCursor]);

  /** Puts `command` first in the draft, before what is written, with the caret at the end. */
  const startWith = useCallback((command: string, text = refs.current.draft) => {
    const next = prefixCommand(command, text);
    setTextAt(next, next.length);
    focusSoon();
  }, [setTextAt, focusSoon]);

  const insertToken = useCallback((token: string) => {
    const next = appendToken(refs.current.draft, token);
    setTextAt(next, next.length);
    focusSoon();
  }, [setTextAt, focusSoon]);

  const insertOffer = useCallback((at: {start: number; end: number}, offer: Offer) => {
    // Of the caller's style a list takes how its words look, not where the whole text sits: its margins are the first
    // section's, and would otherwise come round again on every item.
    const text = refs.current.draft;
    // A CLI takes its goal command only first in a message: the rest of the draft becomes the goal.
    if (offer.kind === 'goal') {
      startWith(offer.command, text.slice(0, at.start) + text.slice(at.end));
      return;
    }
    const {next, cursor} = buildOfferEdit(text, at, offer);
    setTextAt(next, cursor);
    focusSoon();
  }, [setTextAt, startWith, focusSoon]);

  const onSelectionChange = (nextSel: {start: number; end: number}) => {
    Object.assign(refs.current, {sel: nextSel, caret: nextSel.end});
    setOnListLine(isMarkdownListLine(refs.current.draft, nextSel.end));
    if (refs.current.draft.includes('@')) setCaretSeen(nextSel.start === nextSel.end ? nextSel.end : -1);
    setSelection(prev => (prev ? undefined : prev));
  };

  const changeText = (text: string, onEdit: (t: string) => boolean) => {
    // Set when Enter has sent, so the newline a native field may still insert after it is dropped.
    if (refs.current.sent) {
      refs.current.sent = false;
      if (!text.trim()) { refs.current.draft = ''; setDraft(''); return; }
    }
    if (onEdit(text)) return;
    const edited = computeDraftEdit(refs.current.draft, text, refs.current.caret, refs.current.sel);
    if (edited.scroll) { setTextAt(edited.text, edited.cursor, true); return; }
    Object.assign(refs.current, {draft: edited.text, caret: edited.cursor, sel: {start: edited.cursor, end: edited.cursor}});
    setDraft(edited.text);
    setOnListLine(isMarkdownListLine(edited.text, edited.cursor));
  };

  // Enter in the field: on to the next question still without an answer, or Send once there is none.
  const submit = (suggested: string | null, doSend: (body: string, attached: ImageAttachment[]) => Promise<boolean>, onBeforeSend: () => void) => {
    const payload = prepareSendPayload(refs.current.draft, suggested, refs.current.images);
    if (!payload) return;
    onBeforeSend();
    Object.assign(refs.current, {sent: true, draft: '', caret: 0, sel: {start: 0, end: 0}, webCursor: null, images: []});
    setSelection(undefined);
    setDraft('');
    setOnListLine(false);
    setImages(prev => (prev.length ? EMPTY_IMAGES : prev));
    setHeight(MIN_HEIGHT);
    void sendDraft(channelId, payload.written, payload.attached, () => doSend(payload.body, payload.attached)).then(taken => {
      // In another chat by now: it is in that chat's draft.
      if (taken || refs.current.channelId !== channelId) return;
      const kept = draftOf(channelId);
      const pics = withIds(draftImagesOf(channelId));
      Object.assign(refs.current, {draft: kept, images: pics});
      setDraft(kept);
      setImages(pics);
      applyCursor(kept.length);
    });
    setTimeout(() => { refs.current.sent = false; }, 100);
  };

  return {
    input, refs, draft, height, selection, onListLine, images, setImages,
    applySpoken, setTextAt, appendImages, startWith, insertToken, insertOffer, onSelectionChange, changeText, submit,
  };
}
