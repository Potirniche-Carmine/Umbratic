import React, {useCallback, useMemo, useRef, useState} from 'react';
import {Clipboard, StyleSheet, Text, TextInput, View} from 'react-native';
import {Logo} from '../Connect';
import {parsePhrase} from '../remote/phrase';
import {themed, useTheme} from '../theme';
import {canScan, ScannerView} from './native';
import {Bar, GlyphButton, WideButton} from './ui';

/**
 * The first screen while the phone is paired with no computer, and with `back` Add environment's: scan the QR code the
 * computer shows, or enter its 16-word pairing phrase (or paste a pairing link). `onLink` asks before pairing; returns
 * an error message or null.
 */
export function Pair({onLink, error, back}: {onLink: (text: string, address?: string) => string | null; error?: string | null; back?: boolean}) {
  const {colors} = useTheme(); const styles = useStyles();
  const [mode, setMode] = useState<'start' | 'scan' | 'phrase'>('start');
  const [text, setText] = useState('');
  const [address, setAddress] = useState('');
  const [wrong, setWrong] = useState<string | null>(null);
  const [denied, setDenied] = useState(false);
  const seen = useRef<string | null>(null);

  const isRelayPhrase = useMemo(() => {
    const trimmed = text.trim();
    if (!trimmed || trimmed.startsWith('umbratic://')) return false;
    const decoded = parsePhrase(trimmed, __DEV__);
    return decoded.ok && decoded.value.kind === 'relay';
  }, [text]);

  const submit = useCallback((value: string, relayAddress?: string) => {
    const why = onLink(value.trim(), relayAddress?.trim() || undefined);
    setWrong(why);
    return why === null;
  }, [onLink]);

  const paste = useCallback(() => {
    Clipboard.getString().then(value => {
      if (!value) return;
      setText(value);
      setWrong(null);
      if (value.trim().startsWith('umbratic://pair?')) submit(value);
    }, () => undefined);
  }, [submit]);

  if (mode === 'scan' && ScannerView) {
    return <View style={styles.scan}>
      <ScannerView style={StyleSheet.absoluteFill} onDenied={() => { setDenied(true); setMode('start'); }} onCode={event => {
        const code = event.nativeEvent.data;
        // The camera reads the same code many times a second: ask once for each.
        if (code === seen.current) return;
        seen.current = code;
        if (submit(code)) setMode('start');
      }} />
      <View style={styles.scanBar}>
        <GlyphButton name="close" label="Close" size={22} color={colors.knob} onPress={() => { seen.current = null; setMode('start'); }} />
      </View>
      <View pointerEvents="none" style={styles.frame} />
    </View>;
  }

  const page = <View style={styles.root}>
    <View style={styles.middle}>
      <Logo style={styles.logo} />
      {mode === 'phrase'
        ? <View style={styles.paste}>
          <TextInput value={text} onChangeText={value => { setText(value.replace(/[\r\n]+/g, ' ')); setWrong(null); }}
            autoFocus multiline autoCapitalize="none" autoCorrect={false}
            placeholder="Enter 16-word pairing phrase" placeholderTextColor={colors.placeholder}
            style={[styles.field, styles.phraseField, wrong && {borderColor: colors.danger}]} accessibilityLabel="Pairing phrase" />
          {isRelayPhrase ? <TextInput value={address} onChangeText={value => { setAddress(value); setWrong(null); }}
            autoCapitalize="none" autoCorrect={false} keyboardType="url"
            placeholder="Relay address (relay.example.com)" placeholderTextColor={colors.placeholder}
            returnKeyType="done" onSubmitEditing={() => submit(text, address)}
            style={styles.field} accessibilityLabel="Relay address" /> : null}
          {wrong ? <Text style={styles.wrong}>{wrong}</Text> : null}
        </View>
        : null}
      {error ? <Text style={styles.wrong}>{error}</Text> : null}
      {denied ? <Text style={styles.wrong}>Camera not allowed</Text> : null}
    </View>
    <View style={styles.buttons}>
      {mode === 'phrase'
        ? <>
          <WideButton label="Pair" onPress={() => submit(text, address)} />
          <WideButton plain label="Paste" onPress={paste} />
        </>
        : <>
          {canScan ? <WideButton label="Scan" onPress={() => { seen.current = null; setMode('scan'); }} /> : null}
          <WideButton plain={canScan} label="Enter phrase" onPress={() => { setMode('phrase'); setWrong(null); }} />
        </>}
    </View>
  </View>;
  if (!back) return page;
  return <View style={styles.screen}>
    <Bar back title="Add environment" />
    {page}
  </View>;
}

const useStyles = themed(colors => StyleSheet.create({
  root: {flex: 1, backgroundColor: colors.bg, paddingHorizontal: 24, paddingBottom: 16},
  screen: {flex: 1, backgroundColor: colors.bg},
  middle: {flex: 1, alignItems: 'center', justifyContent: 'center', gap: 20},
  logo: {width: 56, height: 70},
  paste: {alignSelf: 'stretch', gap: 10},
  field: {minHeight: 50, borderRadius: 12, borderWidth: 1, borderColor: colors.inputBorder, backgroundColor: colors.raised, color: colors.text, fontSize: 16, paddingHorizontal: 14},
  phraseField: {minHeight: 92, paddingVertical: 12, textAlignVertical: 'top'},
  wrong: {fontSize: 15, color: colors.danger, textAlign: 'center'},
  buttons: {gap: 10},
  scan: {flex: 1, backgroundColor: colors.shadow},
  scanBar: {position: 'absolute', top: 8, left: 8},
  frame: {position: 'absolute', alignSelf: 'center', top: '30%', width: 240, height: 240, borderRadius: 24, borderWidth: 3, borderColor: colors.knob},
}));
