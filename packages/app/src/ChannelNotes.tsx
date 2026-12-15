import React, {memo, useEffect, useRef, useState} from 'react';
import {StyleSheet, Text, TextInput, View, type NativeSyntheticEvent, type TextInputKeyPressEventData} from 'react-native';
import {desktop, keyProps, noFocusRing, pressedKey, windows, type KeyInfo} from './host';
import type {Channel} from './protocol';
import {notesCount, NOTES_MOST} from './tasks';
import {themed, useTheme} from './theme';
import {PanelHeaderButton} from './ThreadsPanel';

/**
 * A channel's Notes in the right panel: what its team keeps in mind there, which the lead keeps current and the person
 * can edit. Kept as it loses the focus and on ⌘S / Ctrl+S. While it is not being edited, what the lead writes shows.
 */
export const ChannelNotes = memo(function ChannelNotes({channel, onSave, onBack, onClose}: {
  channel: Channel; onSave: (id: string, notes: string) => Promise<unknown>; onBack: () => void; onClose: () => void;
}) {
  const {colors} = useTheme(); const styles = useStyles();
  const [text, setText] = useState(channel.notes);
  const [focused, setFocused] = useState(false);
  /** What the engine has: the last notes it sent, or the last the person saved. */
  const kept = useRef(channel.notes);
  /** The person changed the text since it was last kept or brought up to date. */
  const dirty = useRef(false);
  const focusedRef = useRef(false);

  useEffect(() => {
    kept.current = channel.notes;
    if (!focusedRef.current || !dirty.current) {
      dirty.current = false;
      setText(channel.notes);
    }
  }, [channel.notes]);

  const save = () => {
    if (!dirty.current) return;
    dirty.current = false;
    if (text === kept.current) return;
    const before = kept.current;
    kept.current = text;
    onSave(channel.id, text).catch(() => { kept.current = before; dirty.current = true; });
  };
  const onKey = ({key, mod}: KeyInfo): boolean => {
    if (key.toLowerCase() !== 's' || !mod) return false;
    save();
    return true;
  };
  // As in the message box: the desktop hosts hand the field's keys over, the web reads them as they are pressed.
  const keys = desktop ? keyProps([{key: 's', mod: true}], onKey)
    : {onKeyPress: (event: NativeSyntheticEvent<TextInputKeyPressEventData>) => { if (onKey(pressedKey(event as never))) event.preventDefault(); }};
  const count = notesCount(text);

  return <>
    <View style={styles.top}>
      <View style={styles.titleRow}>
        <PanelHeaderButton icon="chevronLeft" label="Back to members" size={17} onPress={onBack} />
        <Text selectable={false} numberOfLines={1} style={styles.title}>Notes</Text>
      </View>
      <PanelHeaderButton icon="close" label="Close" onPress={onClose} />
    </View>
    <View style={styles.body}>
      <TextInput multiline {...noFocusRing} value={text} maxLength={NOTES_MOST} textAlignVertical="top"
        onChangeText={next => { dirty.current = true; setText(next); }}
        placeholder="What the team should keep in mind here" placeholderTextColor={colors.placeholder} accessibilityLabel="Notes"
        selectionColor={windows ? undefined : colors.selection}
        onFocus={() => { focusedRef.current = true; setFocused(true); }}
        onBlur={() => {
          focusedRef.current = false;
          setFocused(false);
          if (dirty.current) save();
          else setText(kept.current);
        }}
        {...keys}
        style={[styles.input, focused && styles.inputFocused]} />
      {count ? <Text selectable={false} style={styles.count}>{count}</Text> : null}
    </View>
  </>;
});

const useStyles = themed(colors => StyleSheet.create({
  top: {height: 52, flexDirection: 'row', alignItems: 'center', justifyContent: 'space-between', paddingLeft: 14, paddingRight: 10,
    borderBottomWidth: StyleSheet.hairlineWidth, borderColor: colors.hairline, gap: 6},
  titleRow: {flexDirection: 'row', alignItems: 'center', gap: 8, flex: 1, minWidth: 0, marginLeft: -6},
  title: {fontSize: 14, fontWeight: '600', color: colors.text, flexShrink: 1},
  body: {flex: 1, minHeight: 0, padding: 10, gap: 6},
  input: {flex: 1, fontSize: 13.5, lineHeight: 21, color: colors.text, paddingHorizontal: 8, paddingVertical: 8, borderRadius: 8,
    borderWidth: StyleSheet.hairlineWidth, borderColor: 'transparent'},
  inputFocused: {borderColor: colors.inputBorder, backgroundColor: colors.raised},
  count: {fontSize: 11.5, color: colors.muted, textAlign: 'right', paddingRight: 8, fontVariant: ['tabular-nums']},
}));
