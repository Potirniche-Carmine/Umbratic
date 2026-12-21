/**
 * The model's dictation into a chat's message box, kept apart from the box: it goes on while the person opens other
 * chats, the Board or Settings, writing into the draft of the chat it began in, whose box shows the words while that
 * chat is open. One goes at a time; the mic of any box ends it.
 */
import {draftOf, keepDraft} from './drafts';
import type {Dictated, DictationDevice, DictationEngine, Settings} from './protocol';
import {joinSpeech, steadySpeech} from './speech';

/** The model that takes dictation (`Speech` in `Composer.tsx`). */
type Speech = {start(): Promise<number>; stop(id: number): Promise<string>; listen(heard: (dictated: Dictated) => void): () => void};

/** This computer's dictation actions and settings, used regardless of which computer is open. */
export type HomeDictation = {
  actions: {
    startDictation: () => Promise<number>;
    stopDictation: (id: number) => Promise<string>;
    onDictation: (heard: (dictated: Dictated) => void) => () => void;
    dictationDevices: () => Promise<DictationDevice[]>;
    setSettings: (change: Partial<Settings>) => void;
  };
  settings: Pick<Settings, 'dictationEngine' | 'dictationDevice'>;
};

/** Builds the message box's dictation controls and speech hooks solely from this computer's engine. */
export function homeDictation(home: HomeDictation, localReady: boolean) {
  const {actions, settings} = home;
  const controls = {
    engine: settings.dictationEngine,
    device: settings.dictationDevice,
    localReady,
    onEngine: (dictationEngine: DictationEngine) => actions.setSettings({dictationEngine}),
    onDevice: (dictationDevice: string | null) => actions.setSettings({dictationDevice}),
    loadDevices: actions.dictationDevices,
  };
  const speech: Speech | undefined = localReady && settings.dictationEngine === 'local'
    ? {start: actions.startDictation, stop: actions.stopDictation, listen: actions.onDictation}
    : undefined;
  return {controls, speech};
}

/** The dictation that goes: the chat it writes into, whether its microphone is still opening, and whether the model is
 * still being loaded. */
export type Dictating = {channelId: string; starting: boolean; loading: boolean};

let now: Dictating | null = null;
let session = 0;
/** Ends it at once, the words written staying. */
let end: (() => void) | null = null;
/** The model writes its last words, then it ends. */
let finish: (() => void) | null = null;
const watchers = new Set<() => void>();
const writers = new Set<(channelId: string, text: string) => void>();

function become(next: Dictating | null) {
  if (now === next || (now && next && now.channelId === next.channelId && now.starting === next.starting && now.loading === next.loading)) return;
  now = next;
  watchers.forEach(watcher => watcher());
}

/** The dictation that goes, or null. */
export function dictating(): Dictating | null {
  return now;
}

/** Calls `changed` each time a dictation starts, ends or loads. Returns what stops it. */
export function onDictating(changed: () => void): () => void {
  watchers.add(changed);
  return () => { watchers.delete(changed); };
}

/** Calls `wrote` with the chat and all of its draft each time the words grow. Returns what stops it. */
export function onDictated(wrote: (channelId: string, text: string) => void): () => void {
  writers.add(wrote);
  return () => { writers.delete(wrote); };
}

/** Opens the microphone for `channelId`'s message box: the words go after what its draft holds once it is open. Does
 * nothing while another dictation goes or opens. */
export function startDictating(speech: Speech, channelId: string) {
  if (now) return;
  const mine = ++session;
  const isMine = () => session === mine;
  become({channelId, starting: true, loading: false});
  speech.start().then(id => {
    // Ended before it began: the microphone closes again.
    if (!isMine()) { speech.stop(id).catch(() => undefined); return; }
    const base = draftOf(channelId);
    let shown = '';
    const write = (spoken: string) => {
      shown = spoken;
      const text = joinSpeech(base, spoken);
      keepDraft(channelId, text);
      writers.forEach(wrote => wrote(channelId, text));
    };
    const over = () => {
      if (!isMine()) return;
      off();
      end = null;
      finish = null;
      become(null);
    };
    const off = speech.listen(dictated => {
      if (dictated.id !== id || !isMine()) return;
      become({channelId, starting: false, loading: !!dictated.loading && !dictated.done});
      // While it listens, a shorter say of the words shown leaves them as they are; its last words are all of it.
      write(dictated.done ? dictated.text : steadySpeech(shown, dictated.text));
      if (dictated.done) over();
    });
    end = () => { off(); speech.stop(id).catch(() => undefined); };
    let finishing = false;
    finish = () => {
      if (finishing) return;
      finishing = true;
      speech.stop(id).then(said => { if (isMine() && said) write(said); over(); }, over);
    };
    become({channelId, starting: false, loading: false});
  }, () => { if (isMine()) become(null); });
}

/** Ends it as the person does: the model writes its last words first. */
export function finishDictating() {
  if (finish) finish();
  else stopDictating();
}

/** Ends it at once, with the words already written. */
export function stopDictating() {
  session++;
  end?.();
  end = null;
  finish = null;
  become(null);
}
