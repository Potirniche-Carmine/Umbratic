/** Dictation on the phone, for the message box and for a question's own answer: the microphone records until it is
 * tapped again, then the computer writes down what was said. The phone has one microphone: a second recording is
 * refused while one is under way. */
import React, {useEffect, useRef, useState} from 'react';
import {ActivityIndicator, Pressable, StyleSheet} from 'react-native';
import {Icon} from '../Icon';
import {useTheme} from '../theme';
import {canRecord, cancelRecording, startRecording, stopRecording} from './native';

export type Dictation = {
  /** Whether there is a microphone and a computer to write down what is said. */
  available: boolean;
  state: 'idle' | 'recording' | 'transcribing';
  /** Whether the button cannot be tapped now: no computer, or the words are still being written down. */
  off: boolean;
  error: string | null;
  clearError: () => void;
  toggle: () => void;
};

function messageOf(cause: unknown): string {
  return cause instanceof Error ? cause.message : String(cause);
}

/** Records, then hands `onSaid` the words said, trimmed; nothing when nothing was said. */
export function useDictation(onTranscribe: ((audio: string) => Promise<string>) | undefined, connected: boolean,
  onSaid: (said: string) => void): Dictation {
  const [state, setState] = useState<Dictation['state']>('idle');
  const [error, setError] = useState<string | null>(null);
  // Whether the recording under way is this one's, so leaving cancels only its own and not the other field's.
  const mine = useRef(false);
  useEffect(() => () => { if (mine.current) void cancelRecording(); }, []);
  const toggle = () => {
    if (!onTranscribe || !connected || state === 'transcribing') return;
    setError(null);
    if (state === 'idle') {
      mine.current = true;
      startRecording().then(() => setState('recording'), cause => { mine.current = false; setError(messageOf(cause)); });
      return;
    }
    mine.current = false;
    setState('transcribing');
    stopRecording()
      .then(audio => (audio ? onTranscribe(audio) : ''))
      .then(said => {
        const clean = said.trim();
        if (clean) onSaid(clean);
        setState('idle');
      }, cause => {
        setError(messageOf(cause));
        setState('idle');
      });
  };
  return {available: canRecord && !!onTranscribe, state, off: !connected || state === 'transcribing', error, clearError: () => setError(null), toggle};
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
