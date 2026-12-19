import React, {useMemo, useRef, useState} from 'react';
import {Pressable, StyleSheet, Text, TextInput, View} from 'react-native';
import {Button} from './controls';
import {DialogSheet, SingleLineInput} from './Dialog';
import {pressEscape} from './escape';
import {desktop, keyProps, noFocusRing, pressedKey, useHoverCursor, windows} from './host';
import {Portal} from './Portal';
import {parsePairInput, type Pairing} from './remote/pairing';
import {parsePhrase, phraseWords, WORD_COUNT} from './remote/phrase';
import {themed, useTheme} from './theme';

type Props = {
  /** Pairs with the computer named by the 16-word phrase or link, keeps it under the name given (or its address when
   * none is) and opens it: why it could not, or null. */
  onAdd: (pairing: Pairing, name: string) => Promise<string | null>;
  /** Resolves a Tailscale IPv4 or MagicDNS hostname to its `100.64.0.0/10` IPv4. */
  resolveHost: (host: string) => Promise<string | null>;
  onClose: () => void;
};

/** Adds another computer using the 16-word pairing phrase shown in Settings › Remote (or a pasted pairing link). */
export function AddEnvironmentDialog(props: Props) {
  return <Portal><AddEnvironmentBody {...props} /></Portal>;
}

function AddEnvironmentBody({onAdd, resolveHost, onClose}: Props) {
  const styles = useStyles();
  const {colors} = useTheme();
  const [value, setValue] = useState('');
  const [address, setAddress] = useState('');
  const [name, setName] = useState('');
  const [customAddress, setCustomAddress] = useState(false);
  const [focused, setFocused] = useState(false);
  const [over, setOver] = useState(false);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const live = useRef(true);
  const inputRef = useRef<TextInput>(null);
  useHoverCursor('field', over);

  const isRelayPhrase = useMemo(() => {
    const trimmed = value.trim();
    if (!trimmed || trimmed.startsWith('umbratic://')) return false;
    const decoded = parsePhrase(trimmed, __DEV__);
    return decoded.ok && decoded.value.kind === 'relay';
  }, [value]);

  const showAddress = isRelayPhrase || customAddress;
  const isLink = /^umbratic:\/\//i.test(value.trim());
  const wordCount = isLink ? 0 : phraseWords(value).length;
  const canAdd = !busy && value.trim().length > 0 && (!isRelayPhrase || address.trim().length > 0);

  const add = async () => {
    if (busy || !value.trim()) return;
    setError(null);
    const givenAddress = showAddress ? address.trim() : '';
    let parsed = parsePairInput(value, {address: givenAddress, debug: __DEV__});
    if (!parsed.ok && parsed.needsAddress) {
      setCustomAddress(true);
      setError(parsed.error);
      return;
    }
    if (!parsed.ok && parsed.needsResolve) {
      setBusy(true);
      try {
        const ip = await resolveHost(parsed.needsResolve.host);
        if (!live.current) return;
        parsed = parsePairInput(value, {address: givenAddress, resolvedIp: ip, debug: __DEV__});
      } catch {
        if (!live.current) return;
      }
      if (!parsed.ok) {
        setBusy(false);
        setError(parsed.error);
        return;
      }
    }
    if (!parsed.ok) {
      setError(parsed.error);
      return;
    }
    setBusy(true);
    const why = await onAdd(parsed.pairing, name.trim());
    if (!live.current) return;
    if (!why) { onClose(); return; }
    setBusy(false);
    setError(why);
  };

  const desktopKeys = desktop ? keyProps(['Escape'], () => pressEscape()) : {};

  return <DialogSheet title="Add environment" onClose={() => { live.current = false; onClose(); }} style={styles.sheet} actions={<>
    {!isRelayPhrase ? <Button label={customAddress ? 'Hide address' : 'Custom address'} quiet onPress={() => {
      setCustomAddress(shown => !shown);
      setError(null);
    }} style={styles.lead} /> : null}
    <Button label="Cancel" onPress={() => { live.current = false; onClose(); }} />
    <Button label={busy ? 'Pairing…' : 'Add'} labels={['Add', 'Pairing…']} primary disabled={!canAdd} onPress={() => { void add(); }} />
  </>}>
    <Pressable focusable={false} tabIndex={-1} onPress={() => inputRef.current?.focus()}
      onHoverIn={() => setOver(true)} onHoverOut={() => setOver(false)}
      style={[styles.phraseBox, focused && {borderColor: colors.muted}]}>
      <TextInput ref={inputRef} {...noFocusRing} {...desktopKeys} autoFocus multiline spellCheck={false}
        autoCapitalize="none" autoCorrect={false} placeholder="Enter 16-word pairing phrase"
        placeholderTextColor={colors.faint} selectionColor={windows ? undefined : colors.selection}
        accessibilityLabel="Pairing phrase" value={value}
        onChangeText={text => { setValue(text.replace(/[\r\n]+/g, ' ')); setError(null); }}
        onFocus={() => setFocused(true)} onBlur={() => setFocused(false)}
        onKeyPress={event => {
          const pressed = pressedKey(event);
          if (!desktop && pressed.key === 'Escape') pressEscape();
          if (pressed.key === 'Enter' && !pressed.shift) {
            event.preventDefault?.();
            void add();
          }
        }}
        style={styles.phraseInput} />
    </Pressable>
    {!isLink ? <Text style={[styles.count, wordCount > WORD_COUNT && {color: colors.danger}]}>{wordCount} of {WORD_COUNT} words</Text> : null}
    <SingleLineInput autoCapitalize="words" autoCorrect={false} value={name} maxLength={60}
      onChangeText={text => { setName(text); setError(null); }}
      placeholder="Name (optional)" accessibilityLabel="Name"
      onSubmitEditing={() => { void add(); }} />
    {showAddress ? <View style={styles.field}>
      <Text style={styles.label}>{isRelayPhrase ? 'Relay address' : 'Tailscale IP or hostname'}</Text>
      <SingleLineInput autoCapitalize="none" autoCorrect={false} keyboardType="url" value={address}
        onChangeText={text => { setAddress(text); setError(null); }}
        placeholder={isRelayPhrase ? 'relay.example.com' : 'my-pc.tailnet.ts.net or 100.x.y.z'}
        accessibilityLabel={isRelayPhrase ? 'Relay address' : 'Custom address'}
        onSubmitEditing={() => { void add(); }} />
    </View> : null}
    {error ? <Text accessibilityRole="alert" style={styles.error}>{error}</Text> : null}
  </DialogSheet>;
}

const useStyles = themed(colors => StyleSheet.create({
  sheet: {width: 420},
  phraseBox: {minHeight: 76, borderRadius: 8, borderWidth: 1, borderColor: colors.inputBorder, paddingHorizontal: 10, paddingVertical: 8,
    backgroundColor: colors.raised},
  phraseInput: {minHeight: 58, paddingVertical: 0, paddingHorizontal: 0, fontSize: 14, lineHeight: 20, color: colors.text,
    backgroundColor: 'transparent', borderWidth: 0, textAlignVertical: 'top'},
  count: {marginTop: -6, alignSelf: 'flex-end', fontSize: 12, color: colors.faint, fontVariant: ['tabular-nums']},
  field: {gap: 6},
  label: {fontSize: 12.5, color: colors.muted},
  lead: {marginRight: 'auto'},
  error: {fontSize: 13, lineHeight: 18, color: colors.danger},
}));
