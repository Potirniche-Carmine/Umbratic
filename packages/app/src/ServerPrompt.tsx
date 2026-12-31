import React, {useState} from 'react';
import {StyleSheet, Text} from 'react-native';
import {Checkbox} from './controls';
import {FormDialog, SingleLineInput} from './Dialog';
import {Portal} from './Portal';
import type {ServerQuestion} from './protocol';
import {themed} from './theme';

/** What `ssh` asks while it reaches a server (`remote/ssh.rs`): something to type unseen (a password, a key's
 * passphrase, a code), or whether to trust a server seen for the first time, with its fingerprint. Cancel ends that
 * try at connecting. */
export function ServerPromptDialog(props: {question: ServerQuestion; onAnswer: (answer: string | null, remember?: boolean) => void}) {
  return <Portal><ServerPromptBody {...props} /></Portal>;
}

function ServerPromptBody({question, onAnswer}: {question: ServerQuestion; onAnswer: (answer: string | null, remember?: boolean) => void}) {
  const styles = useStyles();
  const [value, setValue] = useState('');
  const [remember, setRemember] = useState(true);
  const cancel = () => onAnswer(null);
  if (question.kind === 'confirm') {
    const said = question.prompt.split('\n').filter(line => !/\(yes\/no/.test(line)).join('\n');
    return <FormDialog title={`Connect to ${question.name}?`} confirm="Connect" onSubmit={() => onAnswer('yes')} onClose={cancel}>
      <Text selectable style={styles.said}>{said}</Text>
    </FormDialog>;
  }
  const submit = () => onAnswer(value, Boolean(question.canSave) && remember);
  const label = question.prompt.replace(/:\s*$/, '');
  const kept = /passphrase/i.test(question.prompt) ? 'Remember passphrase' : 'Remember password';
  return <FormDialog title={question.name} confirm="Connect" error={question.again
    ? "That didn't work. Try again."
    : null}
    onSubmit={submit} onClose={cancel}>
    <Text selectable style={styles.label}>{label}</Text>
    <SingleLineInput autoFocus secureTextEntry autoCapitalize="none" autoCorrect={false} value={value} onChangeText={setValue}
      accessibilityLabel={label} onSubmitEditing={submit} />
    {question.canSave ? <Checkbox label={kept} value={remember} onChange={setRemember} /> : null}
  </FormDialog>;
}

const useStyles = themed(colors => StyleSheet.create({
  said: {fontSize: 13, lineHeight: 19, color: colors.text},
  label: {fontSize: 13, lineHeight: 18, color: colors.muted},
}));
