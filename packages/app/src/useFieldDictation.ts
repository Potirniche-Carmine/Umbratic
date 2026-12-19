import {useCallback, useEffect, useRef, useState} from 'react';
import type {Speech} from './Composer';
import {useEscape} from './escape';
import {canDictate, desktop, onWindowBlur, startDictation} from './host';
import {joinSpeech, spokenAfter, steadySpeech} from './speech';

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
  const session = useRef(0);
  const starting = useRef(false);
  /** Ends it at once; `ask` false when the system has already stopped. */
  const end = useRef<((ask?: boolean) => void) | null>(null);
  /** The model writes its last words, then it ends. */
  const finish = useRef<(() => void) | null>(null);
  /** The model is writing: an edit by the person ends it, since it writes all of it anew each time. */
  const writing = useRef(false);
  /** What this last put in the field, so the field saying it again is no edit. */
  const written = useRef<string | null>(null);
  const base = useRef('');
  const heard = useRef('');
  const interim = useRef('');

  const write = (next: string) => {
    written.current = next;
    latest.current.setText(next);
  };
  const stop = useCallback((ask = true) => {
    session.current++;
    end.current?.(ask);
    end.current = null;
    finish.current = null;
    writing.current = false;
    setDictating(false);
    setLoading(false);
  }, []);
  const done = useCallback(() => {
    if (finish.current) finish.current();
    else stop();
  }, [stop]);
  useEffect(() => () => stop(), [stop]);
  useEscape(done, dictating);
  useEffect(() => {
    if (!desktop || !dictating) return;
    return onWindowBlur(() => { if (finish.current) finish.current(); else stop(false); });
  }, [dictating, stop]);

  const toggle = () => {
    if (dictating) { done(); return; }
    if (starting.current) return;
    latest.current.focus();
    const mine = ++session.current;
    const isMine = () => session.current === mine;
    base.current = latest.current.text;
    heard.current = '';
    interim.current = '';
    if (speech) {
      starting.current = true;
      speech.start().then(id => {
        starting.current = false;
        if (!isMine()) { speech.stop(id).catch(() => undefined); return; }
        base.current = latest.current.text;
        let shown = '';
        const show = (spoken: string) => {
          shown = spoken;
          write(joinSpeech(base.current, spoken));
        };
        const over = () => {
          if (!isMine()) return;
          off();
          end.current = null;
          finish.current = null;
          writing.current = false;
          setDictating(false);
          setLoading(false);
        };
        const off = speech.listen(dictated => {
          if (dictated.id !== id || !isMine()) return;
          setLoading(!!dictated.loading && !dictated.done);
          show(dictated.done ? dictated.text : steadySpeech(shown, dictated.text));
          if (dictated.done) over();
        });
        end.current = () => { off(); speech.stop(id).catch(() => undefined); };
        let finishing = false;
        finish.current = () => {
          if (finishing) return;
          finishing = true;
          speech.stop(id).then(said => { if (isMine() && said) show(said); over(); }, over);
        };
        writing.current = true;
        setDictating(true);
      }, () => { starting.current = false; });
      return;
    }
    const sync = () => { if (isMine()) write(spokenAfter(base.current, heard.current, interim.current)); };
    const ended = () => {
      if (!isMine()) return;
      end.current = null;
      setDictating(false);
    };
    const stopSystem = startDictation({
      onTranscript: words => {
        if (!isMine()) return;
        heard.current = joinSpeech(heard.current, words);
        sync();
      },
      onInterim: words => {
        if (!isMine()) return;
        interim.current = words;
        sync();
      },
      onEnd: ended,
      onError: ended,
    });
    if (stopSystem) {
      end.current = stopSystem;
      setDictating(true);
    }
  };

  /** The person edited the field: the model's writing ends with the words as they are; a browser's words go after
   * the edit. */
  const typed = (next: string) => {
    if (next === written.current) return;
    if (writing.current) { stop(); return; }
    if (!end.current) return;
    base.current = next;
    heard.current = '';
    interim.current = '';
  };
  /** The field lost the focus: the system's dictation has stopped by then, and the model's is ended. Not in a browser,
   * where a click on the mic takes the focus first. */
  const blurred = () => {
    if (!desktop || !dictating) return;
    if (finish.current) finish.current();
    else stop(false);
  };

  return {available: !!speech || canDictate(), dictating, loading, toggle, stop, typed, blurred};
}
