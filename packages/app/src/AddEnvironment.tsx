import React, {useState} from 'react';
import {StyleSheet, Text} from 'react-native';
import {Button} from './controls';
import {DialogSheet, SingleLineInput} from './Dialog';
import {Portal} from './Portal';
import {parsePairLink} from './remote/pairing';
import {themed} from './theme';

/** Asks for the pairing link another computer shows in Settings › Remote. `onAdd` gives why it could not, or null. */
export function AddEnvironmentDialog(props: {onAdd: (link: string) => Promise<string | null>; onClose: () => void}) {
  return <Portal><AddEnvironmentBody {...props} /></Portal>;
}

function AddEnvironmentBody({onAdd, onClose}: {onAdd: (link: string) => Promise<string | null>; onClose: () => void}) {
  const styles = useStyles();
  const [value, setValue] = useState('');
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const canAdd = !busy && !!parsePairLink(value, __DEV__);
  const add = () => {
    if (!canAdd) return;
    setBusy(true);
    setError(null);
    onAdd(value).then(why => {
      if (!why) { onClose(); return; }
      setBusy(false);
      setError(why);
    });
  };
  return <DialogSheet title="Add environment" onClose={onClose} actions={<>
    <Button label="Cancel" onPress={onClose} />
    <Button label="Add" primary disabled={!canAdd} onPress={add} />
  </>}>
    <SingleLineInput autoFocus value={value} onChangeText={text => { setValue(text); setError(null); }} placeholder="umbratic://pair?…"
      autoCapitalize="none" autoCorrect={false} accessibilityLabel="Pairing link" onSubmitEditing={add} />
    {error ? <Text accessibilityRole="alert" style={styles.error}>{error}</Text> : null}
  </DialogSheet>;
}

const useStyles = themed(colors => StyleSheet.create({
  error: {fontSize: 13, lineHeight: 18, color: colors.danger},
}));
