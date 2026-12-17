import React, {memo, useEffect, useRef, useState} from 'react';
import {Pressable, StyleSheet, Text, TextInput, View, type NativeSyntheticEvent, type TextInputKeyPressEventData} from 'react-native';
import {Hoverable, Tip} from './controls';
import {FadingScroll} from './FadingScroll';
import {desktop, keyProps, noFocusRing, pressedKey, windows, type KeyInfo} from './host';
import {Icon} from './Icon';
import {Markdown} from './Markdown';
import type {Channel} from './protocol';
import {notesCount, NOTES_MOST} from './tasks';
import {themed, useTheme} from './theme';
import {PanelHeaderButton} from './ThreadsPanel';

/**
 * A channel's Notes in the right panel: rendered Markdown by default so the lead's structured notes are clean and
 * readable, with an Edit toggle for direct editing (saved on Done, blur, or ⌘S / Ctrl+S).
 */
export const ChannelNotes = memo(function ChannelNotes({channel, onSave, onBack, onClose, onOpenFile}: {
  channel: Channel; onSave: (id: string, notes: string) => Promise<unknown>; onBack: () => void; onClose: () => void;
  onOpenFile?: (path: string) => void;
}) {
  const {colors} = useTheme(); const styles = useStyles();
  const [text, setText] = useState(channel.notes);
  const [editing, setEditing] = useState(false);
  /** What the engine has: the last notes it sent, or the last the person saved. */
  const kept = useRef(channel.notes);
  /** The person changed the text since it was last kept or brought up to date. */
  const dirty = useRef(false);
  const editingRef = useRef(false);
  editingRef.current = editing;

  useEffect(() => {
    kept.current = channel.notes;
    if (!editingRef.current || !dirty.current) {
      dirty.current = false;
      setText(channel.notes);
    }
  }, [channel.notes]);

  const save = (value = text) => {
    if (!dirty.current) return;
    dirty.current = false;
    if (value === kept.current) return;
    const before = kept.current;
    kept.current = value;
    onSave(channel.id, value).catch(() => { kept.current = before; dirty.current = true; });
  };
  const finishEdit = () => {
    if (dirty.current) save();
    else setText(kept.current);
    setEditing(false);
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
  const empty = text.trim().length === 0;

  return <>
    <View style={styles.top}>
      <View style={styles.titleRow}>
        <PanelHeaderButton icon="chevronLeft" label="Back to members" size={17} onPress={() => { if (editing) finishEdit(); onBack(); }} />
        <Text selectable={false} numberOfLines={1} style={styles.title}>Notes</Text>
      </View>
      <View style={styles.actions}>
        {editing ? <Hoverable accessibilityRole="button" accessibilityLabel="Done editing notes" onPress={finishEdit}
          style={({hovered, pressed}) => [styles.doneBtn, hovered && {backgroundColor: colors.fill}, pressed && {opacity: 0.72}]}>
          <Text selectable={false} style={styles.doneText}>Done</Text>
        </Hoverable> : <Tip text="Edit notes">
          <Hoverable accessibilityRole="button" accessibilityLabel="Edit notes" onPress={() => setEditing(true)} hitSlop={6}
            style={({hovered, pressed}) => [styles.iconBtn, hovered && {backgroundColor: colors.fill}, pressed && {opacity: 0.72}]}>
            {({hovered}) => <Icon name="pencil" color={hovered ? colors.text : colors.secondary} size={15} />}
          </Hoverable>
        </Tip>}
        <PanelHeaderButton icon="close" label="Close" onPress={() => { if (editing) finishEdit(); onClose(); }} />
      </View>
    </View>
    {editing ? <View style={styles.editorWrap}>
      <TextInput autoFocus multiline {...noFocusRing} value={text} maxLength={NOTES_MOST} textAlignVertical="top"
        onChangeText={next => { dirty.current = true; setText(next); }}
        placeholder="What the team should keep in mind here" placeholderTextColor={colors.placeholder} accessibilityLabel="Notes"
        selectionColor={windows ? undefined : colors.selection}
        onBlur={() => { if (dirty.current) save(); }}
        {...keys}
        style={styles.input} />
      {count ? <Text selectable={false} style={styles.count}>{count}</Text> : null}
    </View> : empty ? <Pressable accessibilityRole="button" accessibilityLabel="Add notes" onPress={() => setEditing(true)} style={styles.emptyWrap}>
      <Text selectable={false} style={styles.emptyText}>What the team should keep in mind here</Text>
    </Pressable> : <FadingScroll surface={colors.panel} onward="page" label="Scroll down" contentContainerStyle={styles.viewContent}>
      <Markdown body={text} style={styles.md} surface={colors.panel} onFilePress={onOpenFile} />
    </FadingScroll>}
  </>;
});

const useStyles = themed(colors => StyleSheet.create({
  top: {height: 52, flexDirection: 'row', alignItems: 'center', justifyContent: 'space-between', paddingLeft: 14, paddingRight: 10,
    borderBottomWidth: StyleSheet.hairlineWidth, borderColor: colors.hairline, gap: 6},
  titleRow: {flexDirection: 'row', alignItems: 'center', gap: 8, flex: 1, minWidth: 0, marginLeft: -6},
  title: {fontSize: 14, fontWeight: '600', color: colors.text, flexShrink: 1},
  actions: {flexDirection: 'row', alignItems: 'center', gap: 2, flexShrink: 0},
  iconBtn: {width: 28, height: 28, borderRadius: 7, alignItems: 'center', justifyContent: 'center'},
  doneBtn: {height: 26, paddingHorizontal: 9, borderRadius: 7, alignItems: 'center', justifyContent: 'center',
    borderWidth: StyleSheet.hairlineWidth, borderColor: colors.inputBorder, marginRight: 2},
  doneText: {fontSize: 12, fontWeight: '500', color: colors.text},
  viewContent: {paddingHorizontal: 16, paddingTop: 14, paddingBottom: 24},
  md: {fontSize: 13.5, lineHeight: 21},
  emptyWrap: {flex: 1, paddingHorizontal: 16, paddingTop: 16},
  emptyText: {fontSize: 13.5, lineHeight: 21, color: colors.placeholder},
  editorWrap: {flex: 1, minHeight: 0, padding: 12, gap: 6},
  input: {flex: 1, fontSize: 13.5, lineHeight: 21, color: colors.text, paddingHorizontal: 10, paddingVertical: 10, borderRadius: 8,
    borderWidth: StyleSheet.hairlineWidth, borderColor: colors.inputBorder, backgroundColor: colors.raised},
  count: {fontSize: 11.5, color: colors.muted, textAlign: 'right', paddingRight: 4, fontVariant: ['tabular-nums']},
}));
