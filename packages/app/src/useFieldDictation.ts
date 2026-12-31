import {useCallback, useEffect, useRef, useState} from 'react';
import type {Speech} from './Composer';
import {runLocalSpeech, type SpeechSession} from './dictating';
import {useEscape} from './escape';
import {canDictate, desktop, onWindowBlur, startDictation} from './host';
import {joinSpeech, spokenAfter} from './speech';

/** Runs one system/browser dictation session, merging final + interim text onto `getBase()`. */
export function runSystemSpeech(opts: {
  alive: () => boolean;
  getBase: () => string;
  onText: (next: string) => void;
  onDone: () => void;
}): {cancel: (ask?: boolean) => void; reset: () => void} | null {
  let final = '';
  let interim = '';
  const sync = () => { if (opts.alive()) opts.onText(spokenAfter(opts.getBase(), final, interim)); };
  const end = () => { if (opts.alive()) opts.onDone(); };
  // The system's dictation types into the field itself, which reports it like typing; a browser's words come here.
  const stop = startDictation({
    onTranscript: t => { if (opts.alive()) { final = joinSpeech(final, t); sync(); } },
    onInterim: t => { if (opts.alive()) { interim = t; sync(); } },
    onEnd: end,
    onError: end,
  });
  return stop ? {cancel: stop, reset: () => { final = ''; interim = ''; }} : null;
}

/**
 * Dictation into one field, as the message box has it: with the model on this computer when `speech` is given, its
 * words after what the field held; otherwise the system's, which types into the focused field itself (a browser's
 * words come here and go after it). `typed` takes the person's own edits and `blurred` the field losing the focus.
 * Escape, the window losing the focus, and unmounting end it; `stop` ends it at once and keeps the words.
 */
export function useFieldDictation({speech, text, setText, focus}: {
  speech?: Speech; text: string; setText: (text: string) => void; focus: () => void;
}) {
  const [dictating, setDictating] = useState(false);
  const [loading, setLoading] = useState(false);
  const latest = useRef({text, setText, focus});
  latest.current = {text, setText, focus};
  const s = useRef({
    session: 0, starting: false, writing: false, written: null as string | null, base: '',
    active: null as (SpeechSession & {reset?: () => void}) | null,
  });

  const write = (next: string) => {
    s.current.written = next;
    latest.current.setText(next);
  };
  const clear = useCallback(() => {
    Object.assign(s.current, {starting: false, writing: false, active: null});
    setDictating(false);
    setLoading(false);
  }, []);
  const stop = useCallback((ask = true) => {
    s.current.session++;
    s.current.active?.cancel(ask);
    clear();
  }, [clear]);
  const done = useCallback(() => { if (s.current.active?.finish) s.current.active.finish(); else stop(); }, [stop]);

  useEffect(() => () => stop(), [stop]);
  useEscape(done, dictating);
  useEffect(() => (desktop && dictating ? onWindowBlur(() => { if (!s.current.active?.finish) stop(false); }) : undefined), [dictating, stop]);

  const toggle = () => {
    if (dictating) { done(); return; }
    if (s.current.starting) return;
    latest.current.focus();
    const mine = ++s.current.session;
    const alive = () => s.current.session === mine;
    s.current.base = latest.current.text;
    if (speech) {
      s.current.starting = true;
      runLocalSpeech(speech, {
        alive,
        onStart: active => {
          s.current.base = latest.current.text;
          Object.assign(s.current, {starting: false, writing: true, active});
          setDictating(true);
        },
        onText: spoken => write(joinSpeech(s.current.base, spoken)),
        onLoading: setLoading,
        onDone: clear,
      });
      return;
    }
    const sys = runSystemSpeech({alive, getBase: () => s.current.base, onText: write, onDone: clear});
    if (sys) { s.current.active = sys; setDictating(true); }
  };

  const typed = (next: string) => {
    if (next === s.current.written) return;
    if (s.current.writing) { stop(); return; }
    if (!s.current.active) return;
    s.current.base = next;
    s.current.active.reset?.();
  };
  /** The field lost the focus: the system's dictation has stopped by then. Local model dictation stays on until
   * explicitly stopped. */
  const blurred = () => { if (desktop && dictating && !s.current.active?.finish) stop(false); };

  return {available: Boolean(speech) || canDictate(), dictating, loading, toggle, stop, typed, blurred};
}
