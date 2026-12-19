import React, {useEffect, useRef, useState} from 'react';
import {ActivityIndicator, StyleSheet, Text, View} from 'react-native';
import {Button} from './controls';
import {DialogSheet, SingleLineInput} from './Dialog';
import {alreadyAdded, tailnetDetail} from './environments';
import {Portal} from './Portal';
import type {TailnetComputer} from './protocol';
import {parsePairLink} from './remote/pairing';
import {themed, useTheme} from './theme';

type Props = {
  /** Pairs with the computer a link names, keeps it and opens it: why it could not, or null. */
  onAdd: (link: string) => Promise<string | null>;
  onClose: () => void;
  /** The environments already kept, so a computer among them is not offered again. */
  list: readonly {pairing: unknown}[];
  /** This computer's Tailscale peers with Umbratic answering, and a pairing link from one of them. */
  tailnet: () => Promise<TailnetComputer[]>;
  pairTailnet: (address: string) => Promise<string>;
};

/** The computers on this one's tailnet, each with Pair, over the pairing link another computer shows in Settings ›
 * Remote, which works from anywhere. */
export function AddEnvironmentDialog(props: Props) {
  return <Portal><AddEnvironmentBody {...props} /></Portal>;
}

function AddEnvironmentBody({onAdd, onClose, list, tailnet, pairTailnet}: Props) {
  const styles = useStyles();
  const {colors} = useTheme();
  const [value, setValue] = useState('');
  // What is being added: the link typed in, or the address of a computer being paired; null while nothing is.
  const [busy, setBusy] = useState<string | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [computers, setComputers] = useState<TailnetComputer[] | null>(null);
  const live = useRef(true);
  useEffect(() => {
    live.current = true;
    tailnet().then(found => { if (live.current) setComputers(found); }, () => { if (live.current) setComputers([]); });
    return () => { live.current = false; };
  }, [tailnet]);
  const finish = (why: string | null) => {
    if (!why) { onClose(); return; }
    if (!live.current) return;
    setBusy(null);
    setError(why);
  };
  const canAdd = !busy && !!parsePairLink(value, __DEV__);
  const add = () => {
    if (!canAdd) return;
    setBusy('link');
    setError(null);
    onAdd(value).then(finish);
  };
  const pair = (address: string) => {
    if (busy) return;
    setBusy(address);
    setError(null);
    pairTailnet(address).then(onAdd, (cause: unknown) => (cause instanceof Error ? cause.message : String(cause))).then(finish);
  };
  return <DialogSheet title="Add environment" onClose={onClose} actions={<>
    <Button label="Cancel" onPress={onClose} />
    <Button label="Add" primary disabled={!canAdd} onPress={add} />
  </>}>
    {computers === null ? <View style={styles.waiting} accessibilityRole="progressbar" accessibilityLabel="Looking for computers">
      <ActivityIndicator size="small" color={colors.muted} />
    </View> : computers.length ? <View style={styles.group}>
      {computers.map((computer, index) => {
        const detail = tailnetDetail(computer);
        return <View key={computer.address} style={[styles.row, index === computers.length - 1 && styles.rowLast]}>
          <View style={styles.copy}>
            <Text numberOfLines={1} style={styles.name}>{computer.name}</Text>
            {detail ? <Text numberOfLines={1} style={styles.detail}>{detail}</Text> : null}
          </View>
          {alreadyAdded(computer, list) ? <Text style={styles.detail}>Added</Text>
            : <Button label={busy === computer.address ? 'Pairing…' : 'Pair'} labels={['Pair', 'Pairing…']} disabled={!!busy}
              accessibilityLabel={`Pair ${computer.name}`} onPress={() => pair(computer.address)} />}
        </View>;
      })}
    </View> : null}
    <SingleLineInput autoFocus value={value} onChangeText={text => { setValue(text); setError(null); }} placeholder="umbratic://pair?…"
      autoCapitalize="none" autoCorrect={false} accessibilityLabel="Pairing link" onSubmitEditing={add} />
    {error ? <Text accessibilityRole="alert" style={styles.error}>{error}</Text> : null}
  </DialogSheet>;
}

const useStyles = themed(colors => StyleSheet.create({
  waiting: {height: 20, alignItems: 'center', justifyContent: 'center'},
  group: {borderWidth: StyleSheet.hairlineWidth, borderColor: colors.inputBorder, borderRadius: 10},
  row: {flexDirection: 'row', alignItems: 'center', gap: 12, paddingHorizontal: 12, paddingVertical: 8,
    borderBottomWidth: StyleSheet.hairlineWidth, borderColor: colors.hairline},
  rowLast: {borderBottomWidth: 0},
  copy: {flex: 1, minWidth: 0},
  name: {fontSize: 14, color: colors.text},
  detail: {fontSize: 12.5, lineHeight: 17, color: colors.muted},
  error: {fontSize: 13, lineHeight: 18, color: colors.danger},
}));
