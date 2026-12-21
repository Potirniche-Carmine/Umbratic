/** Dictation on the phone, for the message box and for a question's own answer: the microphone records until it is
 * tapped again, and what it hears goes to the computer as it is said, which writes it down. The words so far show
 * faint in the field until the last of them are written. The phone has one microphone: a second recording is refused
 * while one is under way. */
import React, {useEffect, useRef, useState} from 'react';
import {ActivityIndicator, Pressable, StyleSheet} from 'react-native';
import {Icon} from '../Icon';
import type {Dictated} from '../protocol';
import {joinSpeech, steadySpeech} from '../speech';
import {useTheme} from '../theme';
import {canRecord, cancelRecording, startRecording, stopRecording, takeRecording} from './native';
import {sendDictation, type Sending} from './sending';

/** Sends the next piece of a dictation to the computer, and gives the words so far. */
export type Feed = (id: number | null, audio: string, end: boolean) => Promise<Dictated>;

export type Dictation = {
  /** Whether there is a microphone and a computer to write down what is said. */
  available: boolean;
  state: 'idle' | 'recording' | 'transcribing';
  /** The words written so far while it records, shown faint after what the field held. */
  heard: string;
  /** Whether the button cannot be tapped now: no computer, or the words are still being written down. */
  off: boolean;
  error: string | null;
  clearError: () => void;
  toggle: () => void;
  /** Ends it at once, keeping the field as it is: the person edited it. */
  cancel: () => void;
};

function messageOf(cause: unknown): string {
  return cause instanceof Error ? cause.message : String(cause);
}

/** Records and sends what is said as it goes, then hands `onSaid` all the words, trimmed; nothing when nothing was
 * said. */
export function useDictation(onFeed: Feed | undefined, connected: boolean, onSaid: (said: string) => void): Dictation {
  const [state, setState] = useState<Dictation['state']>('idle');
  const [heard, setHeard] = useState('');
  const [error, setError] = useState<string | null>(null);
  // The dictation under way, so leaving cancels only its own and not the other field's.
  const sending = useRef<Sending | null>(null);
  const starting = useRef(false);
  const mounted = useRef(true);
  const feedRef = useRef(onFeed);
  feedRef.current = onFeed;
  const said = useRef(onSaid);
  said.current = onSaid;
  useEffect(() => {
    mounted.current = true;
    return () => {
      mounted.current = false;
      if (sending.current) { sending.current.cancel(); void cancelRecording(); }
    };
  }, []);
  useEffect(() => {
    if (onFeed) return;
    const now = sending.current;
    if (!now) return;
    now.cancel();
    void cancelRecording();
    sending.current = null;
    setHeard('');
    setState('idle');
  }, [onFeed]);
  const over = (now: Sending) => {
    if (sending.current !== now) return false;
    sending.current = null;
    setHeard('');
    setState('idle');
    return true;
  };
  const cancel = () => {
    const now = sending.current;
    if (!now) return;
    now.cancel();
    void cancelRecording();
    over(now);
  };
  const toggle = () => {
    if (!onFeed || !connected || state === 'transcribing' || starting.current) return;
    setError(null);
    if (state === 'recording') {
      setState('transcribing');
      sending.current?.finish();
      return;
    }
    starting.current = true;
    startRecording().then(() => {
      starting.current = false;
      if (!mounted.current || !feedRef.current) { void cancelRecording(); return; }
      let shown = '';
      const now = sendDictation({take: takeRecording, rest: stopRecording, feed: feedRef.current, heard: dictated => {
        if (sending.current !== now) return;
        shown = steadySpeech(shown, dictated.text);
        setHeard(shown);
      }});
      sending.current = now;
      now.done.then(all => {
        if (!over(now)) return;
        const clean = all.trim();
        if (clean) said.current(clean);
      }, cause => {
        void cancelRecording();
        if (over(now)) setError(messageOf(cause));
      });
      setState('recording');
    }, cause => { starting.current = false; setError(messageOf(cause)); });
  };
  return {available: canRecord && !!onFeed, state, heard, off: !connected || state === 'transcribing', error, clearError: () => setError(null), toggle, cancel};
}

/** What a field shows: what it holds, then the words written so far while it records. */
export function spokenIn(dictation: Dictation, text: string): string {
  return dictation.heard ? joinSpeech(text.trimEnd(), dictation.heard) : text;
}

/** The field was edited: an edit by the person while it records ends it, the field as they left it. */
export function typedIn(dictation: Dictation, text: string, next: string, set: (next: string) => void) {
  if (dictation.state !== 'idle') {
    if (next === spokenIn(dictation, text)) return;
    dictation.cancel();
  }
  set(next);
}

/** What a field shows while it is empty: what it holds otherwise, or that it listens or writes down. */
export function dictationHint(dictation: Dictation, idle: string): string {
  return dictation.state === 'transcribing' ? 'Transcribing…' : dictation.state === 'recording' ? 'Listening…' : idle;
}

/** The microphone at a field's right end: Dictate, Stop dictation while it records, a spinner while it writes down. */
export function MicButton({dictation}: {dictation: Dictation}) {
  const {colors} = useTheme();
  const {state, off} = dictation;
  return <Pressable accessibilityRole="button" hitSlop={4}
    accessibilityLabel={state === 'recording' ? 'Stop dictation' : state === 'transcribing' ? 'Transcribing dictation' : 'Dictate'}
    disabled={off} onPress={dictation.toggle}
    style={({pressed}) => [styles.mic, state === 'recording' && {backgroundColor: colors.ink}, off && styles.off, pressed && styles.pressed]}>
    {state === 'transcribing'
      ? <ActivityIndicator size="small" color={colors.secondary} />
      : <Icon name="mic" size={19} color={state === 'recording' ? colors.onInk : colors.muted} />}
  </Pressable>;
}

const styles = StyleSheet.create({
  mic: {width: 36, height: 36, borderRadius: 18, alignItems: 'center', justifyContent: 'center'},
  off: {opacity: 0.45},
  pressed: {opacity: 0.6},
});
