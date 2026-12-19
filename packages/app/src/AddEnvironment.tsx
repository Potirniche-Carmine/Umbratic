import React, {useCallback, useEffect, useRef, useState} from 'react';
import {ActivityIndicator, StyleSheet, Text, View} from 'react-native';
import {Button, Hoverable, IconButton} from './controls';
import {DialogSheet, SingleLineInput} from './Dialog';
import {alreadyAdded, tailnetDetail} from './environments';
import {Icon} from './Icon';
import {Portal} from './Portal';
import type {DiscoveredComputer} from './protocol';
import {looksLikePairPhrase, parsePairLink} from './remote/pairing';
import {themed, useTheme} from './theme';

type Props = {
  /** Pairs with the computer a link names, keeps it and opens it: why it could not, or null. */
  onAdd: (link: string) => Promise<string | null>;
  onClose: () => void;
  /** The environments already kept, so a computer among them is not offered again. */
  list: readonly {pairing: unknown}[];
  /** Discovers Tailscale peers (answering or not yet answering) and local Wi-Fi computers. */
  discover: () => Promise<DiscoveredComputer[]>;
  pairTailnet: (address: string) => Promise<string>;
  pairByCode: (address: string, code: string, port?: number) => Promise<string>;
  pairByPhrase: (phrase: string) => Promise<string>;
};

/**
 * Discovered computers on Tailscale and local Wi-Fi (with clear status if a Tailscale peer is online but Remote
 * control isn't answering yet), plus a unified input for a 16-word pairing phrase or `umbratic://pair?…` link, and an
 * optional manual IP/hostname + 6-character code section.
 */
export function AddEnvironmentDialog(props: Props) {
  return <Portal><AddEnvironmentBody {...props} /></Portal>;
}

function AddEnvironmentBody({onAdd, onClose, list, discover, pairTailnet, pairByCode, pairByPhrase}: Props) {
  const styles = useStyles();
  const {colors} = useTheme();
  const [value, setValue] = useState('');
  const [manualOpen, setManualOpen] = useState(false);
  const [manualAddr, setManualAddr] = useState('');
  const [manualCode, setManualCode] = useState('');
  const [codeTarget, setCodeTarget] = useState<DiscoveredComputer | null>(null);
  const [rowCode, setRowCode] = useState('');
  const [busy, setBusy] = useState<string | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [computers, setComputers] = useState<DiscoveredComputer[] | null>(null);
  const live = useRef(true);

  const scan = useCallback(() => {
    setComputers(null);
    discover().then(
      found => { if (live.current) setComputers(found); },
      () => { if (live.current) setComputers([]); },
    );
  }, [discover]);

  useEffect(() => {
    live.current = true;
    scan();
    return () => { live.current = false; };
  }, [scan]);

  const finish = (why: string | null) => {
    if (!why) { onClose(); return; }
    if (!live.current) return;
    setBusy(null);
    setError(why);
  };
  const fail = (cause: unknown) => (cause instanceof Error ? cause.message : String(cause));

  const isLink = !!parsePairLink(value, __DEV__);
  const isPhrase = !isLink && looksLikePairPhrase(value);
  const canManual = manualOpen && !!manualAddr.trim() && manualCode.replace(/[^a-zA-Z0-9]/g, '').length === 6;
  const canSubmit = !busy && (isLink || isPhrase || canManual);

  const submit = () => {
    if (!canSubmit) return;
    setError(null);
    if (isLink) {
      setBusy('link');
      onAdd(value).then(finish);
    } else if (isPhrase) {
      setBusy('phrase');
      pairByPhrase(value).then(onAdd, fail).then(finish);
    } else if (canManual) {
      setBusy('manual');
      pairByCode(manualAddr.trim(), manualCode).then(onAdd, fail).then(finish);
    }
  };

  const pairTailscale = (address: string) => {
    if (busy) return;
    setBusy(address);
    setError(null);
    pairTailnet(address).then(onAdd, fail).then(finish);
  };

  const submitRowCode = (computer: DiscoveredComputer) => {
    const clean = rowCode.replace(/[^a-zA-Z0-9]/g, '');
    if (busy || clean.length !== 6) return;
    setBusy(computer.address);
    setError(null);
    pairByCode(computer.address, clean, computer.port).then(onAdd, fail).then(finish);
  };

  return <DialogSheet title="Add environment" onClose={onClose} style={styles.dialog} actions={<>
    <Button label="Cancel" onPress={onClose} />
    <Button label={busy === 'phrase' || busy === 'manual' ? 'Pairing…' : 'Add'} labels={['Add', 'Pairing…']} primary disabled={!canSubmit} onPress={submit} />
  </>}>
    <View style={styles.sectionHead}>
      <Text selectable={false} style={styles.sectionLabel}>Nearby &amp; Tailscale</Text>
      <IconButton icon="refresh" label="Refresh computers" size={14} disabled={computers === null || !!busy} onPress={scan} />
    </View>
    {computers === null ? <View style={styles.waiting} accessibilityRole="progressbar" accessibilityLabel="Looking for computers">
      <ActivityIndicator size="small" color={colors.muted} />
    </View> : computers.length ? <View style={styles.group}>
      {computers.map((computer, index) => {
        const added = alreadyAdded(computer, list);
        const host = tailnetDetail(computer);
        const subtitle = !computer.ready
          ? 'Online on Tailscale · turn on Remote control there'
          : computer.via === 'lan'
            ? (host ? `${host} · Local Wi-Fi` : 'Local Wi-Fi')
            : (host ? `${host} · Tailscale` : 'Tailscale');
        const askingCode = codeTarget?.address === computer.address;
        return <View key={`${computer.via}:${computer.address}`} style={[styles.rowWrap, index === computers.length - 1 && styles.rowLast]}>
          <View style={styles.row}>
            <View style={styles.copy}>
              <Text numberOfLines={1} style={[styles.name, !computer.ready && styles.nameDim]}>{computer.name}</Text>
              <Text numberOfLines={1} style={styles.detail}>{subtitle}</Text>
            </View>
            {added ? <Text style={styles.detail}>Added</Text>
              : !computer.ready ? <Button label="Use code" quiet disabled={!!busy} onPress={() => {
                setCodeTarget(askingCode ? null : computer);
                setRowCode('');
                setError(null);
              }} />
              : computer.via === 'lan' ? <Button label={askingCode ? 'Close' : 'Pair'} disabled={!!busy}
                accessibilityLabel={`Pair ${computer.name}`} onPress={() => {
                  setCodeTarget(askingCode ? null : computer);
                  setRowCode('');
                  setError(null);
                }} />
              : <Button label={busy === computer.address ? 'Pairing…' : 'Pair'} labels={['Pair', 'Pairing…']} disabled={!!busy}
                accessibilityLabel={`Pair ${computer.name}`} onPress={() => pairTailscale(computer.address)} />}
          </View>
          {askingCode ? <View style={styles.inlineCode}>
            <SingleLineInput autoFocus value={rowCode} onChangeText={text => { setRowCode(text); setError(null); }}
              placeholder="6-character code (e.g. K7M-4NP)" autoCapitalize="characters" autoCorrect={false}
              accessibilityLabel={`Pairing code for ${computer.name}`} onSubmitEditing={() => submitRowCode(computer)} style={styles.codeField} />
            <Button label={busy === computer.address ? 'Pairing…' : 'Pair'} labels={['Pair', 'Pairing…']} primary
              disabled={!!busy || rowCode.replace(/[^a-zA-Z0-9]/g, '').length !== 6} onPress={() => submitRowCode(computer)} />
          </View> : null}
        </View>;
      })}
    </View> : <Text style={styles.empty}>No computers found yet. Turn on Remote control in Settings › Remote on your other computer, or use a phrase, link, or IP address below.</Text>}

    <SingleLineInput autoFocus value={value} onChangeText={text => { setValue(text); setError(null); }}
      placeholder="Paste 16-word pairing phrase or umbratic://pair?…"
      autoCapitalize="none" autoCorrect={false} accessibilityLabel="Pairing phrase or link" onSubmitEditing={submit} />

    <Hoverable accessibilityRole="button" accessibilityLabel="Connect by IP address" onPress={() => setManualOpen(open => !open)}
      style={({hovered}) => [styles.manualToggle, hovered && {opacity: 0.75}]}>
      <Icon name={manualOpen ? 'chevronDown' : 'chevronRight'} color={colors.muted} size={13} stroke={2} />
      <Text selectable={false} style={styles.manualLabel}>Connect by IP address or hostname</Text>
    </Hoverable>
    {manualOpen ? <View style={styles.manualRow}>
      <SingleLineInput value={manualAddr} onChangeText={text => { setManualAddr(text); setError(null); }}
        placeholder="100.x.x.x, 192.168.x.x, or name.local" autoCapitalize="none" autoCorrect={false}
        accessibilityLabel="Computer IP address or hostname" style={styles.addrField} />
      <SingleLineInput value={manualCode} onChangeText={text => { setManualCode(text); setError(null); }}
        placeholder="K7M-4NP" autoCapitalize="characters" autoCorrect={false}
        accessibilityLabel="6-character pairing code" onSubmitEditing={submit} style={styles.shortCodeField} />
    </View> : null}

    {error ? <Text accessibilityRole="alert" style={styles.error}>{error}</Text> : null}
  </DialogSheet>;
}

const useStyles = themed(colors => StyleSheet.create({
  dialog: {width: 480},
  sectionHead: {flexDirection: 'row', alignItems: 'center', justifyContent: 'space-between', marginBottom: -4},
  sectionLabel: {fontSize: 12, fontWeight: '500', color: colors.muted},
  waiting: {height: 24, alignItems: 'center', justifyContent: 'center'},
  group: {borderWidth: StyleSheet.hairlineWidth, borderColor: colors.inputBorder, borderRadius: 10},
  rowWrap: {borderBottomWidth: StyleSheet.hairlineWidth, borderColor: colors.hairline},
  row: {flexDirection: 'row', alignItems: 'center', gap: 12, paddingHorizontal: 12, paddingVertical: 8},
  rowLast: {borderBottomWidth: 0},
  copy: {flex: 1, minWidth: 0},
  name: {fontSize: 14, color: colors.text},
  nameDim: {color: colors.secondary},
  detail: {fontSize: 12.5, lineHeight: 17, color: colors.muted},
  inlineCode: {flexDirection: 'row', alignItems: 'center', gap: 8, paddingHorizontal: 12, paddingBottom: 10},
  codeField: {flex: 1},
  empty: {fontSize: 12.5, lineHeight: 18, color: colors.muted},
  manualToggle: {flexDirection: 'row', alignItems: 'center', gap: 5, alignSelf: 'flex-start'},
  manualLabel: {fontSize: 12.5, color: colors.secondary},
  manualRow: {flexDirection: 'row', alignItems: 'center', gap: 8},
  addrField: {flex: 1},
  shortCodeField: {width: 112},
  error: {fontSize: 13, lineHeight: 18, color: colors.danger},
}));
