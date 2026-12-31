/**
 * On-device model dictation into a chat's message box: continues across chat switches, writing into the
 * draft of the chat it began in. One runs at a time; clicking the mic in any box ends it.
 */
import {draftOf, keepDraft} from './drafts';
import type {Dictated, DictationDevice, DictationEngine, Settings} from './protocol';
import {joinSpeech, steadySpeech} from './speech';

/** The model that takes dictation (`Speech` in `Composer.tsx`). */
type Speech = {start(): Promise<number>; stop(id: number): Promise<string>; listen(heard: (dictated: Dictated) => void): () => void};

export type SpeechSession = {cancel: (ask?: boolean) => void; finish?: () => void};

/** Runs one on-device `speech` session, calling `onText` with cumulative spoken text and `onDone` when ended. */
export function runLocalSpeech(speech: Speech, opts: {
  alive: () => boolean;
  onStart: (session: SpeechSession) => void;
  onText: (spoken: string) => void;
  onLoading: (loading: boolean) => void;
  onDone: () => void;
}) {
  void speech.start().then(id => {
    // Ended before it began: the microphone closes again.
    if (!opts.alive()) {
      void speech.stop(id).catch(() => null);
      return;
    }
    let shown = '';
    const emit = (spoken: string) => { shown = spoken; opts.onText(spoken); };
    const over = () => { if (!opts.alive()) return; off(); opts.onDone(); };
    const off = speech.listen(dictated => {
      if (dictated.id !== id || !opts.alive()) return;
      opts.onLoading(Boolean(dictated.loading) && !dictated.done);
      // While it listens, a shorter say of the words shown leaves them as they are; its last words are all of it.
      emit(dictated.done ? dictated.text : steadySpeech(shown, dictated.text));
      if (dictated.done) over();
    });
    let finishing = false;
    opts.onStart({
      cancel: () => { off(); void speech.stop(id).catch(() => null); },
      finish: () => {
        if (finishing) return;
        finishing = true;
        void speech.stop(id).then(said => { if (opts.alive() && said) emit(said); over(); }, over);
      },
    });
  }, () => { if (opts.alive()) opts.onDone(); });
}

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
let active: SpeechSession | null = null;
const watchers = new Set<() => void>();
const writers = new Set<(channelId: string, text: string) => void>();

function become(next: Dictating | null) {
  if (now === next || (now && next && now.channelId === next.channelId && now.starting === next.starting && now.loading === next.loading)) return;
  now = next;
  for (const w of watchers) w();
}

/** The dictation that goes, or null. */
export const dictating = (): Dictating | null => now;
/** Calls `changed` each time a dictation starts, ends or loads. Returns what stops it. */
export const onDictating = (changed: () => void) => {
  watchers.add(changed);
  return () => { watchers.delete(changed); };
};
/** Calls `wrote` with the chat and all of its draft each time the words grow. Returns what stops it. */
export const onDictated = (wrote: (channelId: string, text: string) => void) => {
  writers.add(wrote);
  return () => { writers.delete(wrote); };
};

/** Opens the microphone for `channelId`'s message box: the words go after what its draft holds once it is open. Does
 * nothing while another dictation goes or opens. */
export function startDictating(speech: Speech, channelId: string) {
  if (now) return;
  const mine = ++session;
  let base = '';
  become({channelId, starting: true, loading: false});
  runLocalSpeech(speech, {
    alive: () => session === mine,
    onStart: s => {
      base = draftOf(channelId);
      active = s;
      become({channelId, starting: false, loading: false});
    },
    onText: spoken => {
      const text = joinSpeech(base, spoken);
      keepDraft(channelId, text);
      for (const wrote of writers) wrote(channelId, text);
    },
    onLoading: loading => become({channelId, starting: false, loading}),
    onDone: () => { active = null; become(null); },
  });
}

/** Ends it as the person does: the model writes its last words first. */
export function finishDictating() {
  if (active?.finish) active.finish();
  else stopDictating();
}

/** Ends it at once, with the words already written. */
export function stopDictating() {
  session++;
  active?.cancel();
  active = null;
  become(null);
}
