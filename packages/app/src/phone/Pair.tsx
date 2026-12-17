import React, {useCallback, useRef, useState} from 'react';
import {Clipboard, StyleSheet, Text, TextInput, View} from 'react-native';
import {Logo} from '../Connect';
import {themed, useTheme} from '../theme';
import {canScan, ScannerView} from './native';
import {GlyphButton, WideButton} from './ui';

/**
 * The first screen while the phone is paired with no computer: scan the code the computer shows, or paste its link.
 * `onLink` asks before it pairs; it returns false for text that is no pairing link.
 */
export function Pair({onLink, error}: {onLink: (text: string) => boolean; error?: string | null}) {
  const {colors} = useTheme(); const styles = useStyles();
  const [mode, setMode] = useState<'start' | 'scan' | 'paste'>('start');
  const [text, setText] = useState('');
  const [wrong, setWrong] = useState(false);
  const [denied, setDenied] = useState(false);
  const seen = useRef<string | null>(null);

  const submit = useCallback((value: string) => {
    const ok = onLink(value.trim());
    setWrong(!ok);
    return ok;
  }, [onLink]);

  const paste = useCallback(() => {
    Clipboard.getString().then(value => { setText(value); if (value) submit(value); }, () => undefined);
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

  return <View style={styles.root}>
    <View style={styles.middle}>
      <Logo style={styles.logo} />
      {mode === 'paste'
        ? <View style={styles.paste}>
          <TextInput value={text} onChangeText={value => { setText(value); setWrong(false); }} autoFocus autoCapitalize="none" autoCorrect={false}
            placeholder="umbratic://pair?…" placeholderTextColor={colors.placeholder} returnKeyType="done" onSubmitEditing={() => submit(text)}
            style={[styles.field, wrong && {borderColor: colors.danger}]} accessibilityLabel="Pairing link" />
          {wrong ? <Text style={styles.wrong}>Not a pairing link</Text> : null}
        </View>
        : null}
      {error ? <Text style={styles.wrong}>{error}</Text> : null}
      {denied ? <Text style={styles.wrong}>Camera not allowed</Text> : null}
    </View>
    <View style={styles.buttons}>
      {mode === 'paste'
        ? <>
          <WideButton label="Pair" onPress={() => submit(text)} />
          <WideButton plain label="Paste" onPress={paste} />
        </>
        : <>
          {canScan ? <WideButton label="Scan" onPress={() => { seen.current = null; setMode('scan'); }} /> : null}
          <WideButton plain={canScan} label="Paste a link" onPress={() => { setMode('paste'); paste(); }} />
        </>}
    </View>
  </View>;
}

const useStyles = themed(colors => StyleSheet.create({
  root: {flex: 1, backgroundColor: colors.bg, paddingHorizontal: 24, paddingBottom: 16},
  middle: {flex: 1, alignItems: 'center', justifyContent: 'center', gap: 20},
  logo: {width: 56, height: 70},
  paste: {alignSelf: 'stretch', gap: 8},
  field: {minHeight: 50, borderRadius: 12, borderWidth: 1, borderColor: colors.inputBorder, backgroundColor: colors.raised, color: colors.text, fontSize: 16, paddingHorizontal: 14},
  wrong: {fontSize: 15, color: colors.danger, textAlign: 'center'},
  buttons: {gap: 10},
  scan: {flex: 1, backgroundColor: colors.shadow},
  scanBar: {position: 'absolute', top: 8, left: 8},
  frame: {position: 'absolute', alignSelf: 'center', top: '30%', width: 240, height: 240, borderRadius: 24, borderWidth: 3, borderColor: colors.knob},
}));
