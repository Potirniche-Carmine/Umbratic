import React, {useState} from 'react';
import {StyleSheet, Text, TextInput, type StyleProp, type ViewStyle} from 'react-native';
import {Button, Checkbox, Hoverable, Segmented} from './controls';
import {DialogSheet} from './Dialog';
import {noFocusRing, windows} from './host';
import {Icon} from './Icon';
import {Portal} from './Portal';
import type {FeedbackKind} from './protocol';
import {themed, useTheme} from './theme';

/** The longest message, as the engine allows it. */
export const FEEDBACK_MOST = 4000;

const KINDS: {id: FeedbackKind; label: string}[] = [{id: 'bug', label: 'Bug'}, {id: 'idea', label: 'Idea'}, {id: 'feedback', label: 'Feedback'}];
const PLACEHOLDERS: Record<FeedbackKind, string> = {
  bug: 'What happened, and what did you expect?',
  idea: 'What should Umbratic do?',
  feedback: 'What is on your mind?',
};

/** Kept inside the Portal subtree so controlled inputs update synchronously on Windows. */
function FeedbackDialogBody({onSend, onClose}: {onSend: (kind: FeedbackKind, message: string, logs: boolean) => Promise<unknown>; onClose: () => void}) {
  const {colors} = useTheme(); const styles = useStyles();
  const [kind, setKind] = useState<FeedbackKind>('bug');
  const [message, setMessage] = useState('');
  const [logs, setLogs] = useState(false);
  const [stage, setStage] = useState<'write' | 'sending' | 'sent'>('write');
  const [refused, setRefused] = useState<string | null>(null);
  const ready = stage === 'write' && !!message.trim();
  const send = () => {
    if (!ready) return;
    setStage('sending'); setRefused(null);
    onSend(kind, message.trim(), logs).then(() => setStage('sent'), reason => { setStage('write'); setRefused(String(reason?.message ?? reason)); });
  };
  if (stage === 'sent') {
    return <DialogSheet title="Thank you" onClose={onClose} actions={<Button label="Done" primary onPress={onClose} />}>
      <Text style={styles.body}>Your feedback was sent.</Text>
    </DialogSheet>;
  }
  return <DialogSheet title="Send feedback" onClose={onClose} style={styles.card} actions={<>
    <Button label="Cancel" onPress={onClose} />
    <Button label={stage === 'sending' ? 'Sending…' : 'Send'} primary disabled={!ready} onPress={send} />
  </>}>
    <Segmented label="Kind" value={kind} options={KINDS} onChange={setKind} disabled={stage !== 'write'} />
    <TextInput autoFocus multiline {...noFocusRing} value={message} onChangeText={setMessage} maxLength={FEEDBACK_MOST} editable={stage === 'write'}
      textAlignVertical="top" placeholder={PLACEHOLDERS[kind]} placeholderTextColor={colors.faint} selectionColor={windows ? undefined : colors.selection}
      accessibilityLabel="Your feedback" style={styles.message} />
    <Checkbox label="Include logs" value={logs} onChange={setLogs} disabled={stage !== 'write'} />
    <Text style={styles.body}>Sent anonymously and encrypted, with only your Umbratic version and system.</Text>
    {refused ? <Text style={styles.refused}>{refused}</Text> : null}
  </DialogSheet>;
}

/** Send feedback: a bug, an idea or anything else, sealed on this computer before it leaves (feedback/README.md). */
export function FeedbackDialog(props: {onSend: (kind: FeedbackKind, message: string, logs: boolean) => Promise<unknown>; onClose: () => void}) {
  return <Portal><FeedbackDialogBody {...props} /></Portal>;
}

/** Prominent, clean "Leave feedback" button, at the right of the line over the message box and at the foot of the Board. */
export function FeedbackLink({onPress, style}: {onPress: () => void; style?: StyleProp<ViewStyle>}) {
  const {colors} = useTheme(); const styles = useStyles();
  return <Hoverable accessibilityRole="button" accessibilityLabel="Leave feedback" onPress={onPress}
    style={({hovered, pressed}) => [
      styles.link,
      {backgroundColor: hovered ? colors.fill : colors.raised, borderColor: hovered ? colors.muted : colors.inputBorder},
      pressed && {opacity: 0.72},
      style,
    ]}>
    {({hovered}) => <>
      <Icon name="feedback" size={13} color={hovered ? colors.text : colors.secondary} stroke={1.6} />
      <Text selectable={false} style={[styles.linkText, hovered && {color: colors.text}]}>Leave feedback</Text>
    </>}
  </Hoverable>;
}

const useStyles = themed(colors => StyleSheet.create({
  link: {flexShrink: 0, height: 26, flexDirection: 'row', alignItems: 'center', gap: 5, paddingHorizontal: 9, borderRadius: 7, borderWidth: 1},
  linkText: {fontSize: 12, fontWeight: '500', color: colors.text},
  card: {width: 440},
  message: {minHeight: 120, maxHeight: 240, borderRadius: 8, borderWidth: 1, borderColor: colors.inputBorder, paddingHorizontal: 10, paddingTop: 8, paddingBottom: 8,
    fontSize: 14, lineHeight: 20, color: colors.text, backgroundColor: colors.raised},
  body: {fontSize: 12.5, lineHeight: 17, color: colors.muted},
  refused: {fontSize: 12.5, lineHeight: 17, color: colors.danger},
}));
