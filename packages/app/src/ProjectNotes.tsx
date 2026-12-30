import React, {memo, useCallback, useEffect, useRef, useState} from 'react';
import {Pressable, StyleSheet, Text, TextInput, View, type NativeSyntheticEvent, type TextInputKeyPressEventData} from 'react-native';
import {Button, Hoverable, INSTANT_PRESS} from './controls';
import {FadingScroll} from './FadingScroll';
import {HEADER_HEIGHT} from './Header';
import {desktop, keyProps, noFocusRing, pressedKey, windows, type KeyInfo} from './host';
import {Markdown} from './Markdown';
import type {Project} from './protocol';
import {notesCount, NOTES_MOST} from './tasks';
import {themed, useTheme} from './theme';

export const NOTES_HINT = 'What every agent in this project should keep in mind';

export type SaveNotes = (id: string, notes: string) => Promise<unknown>;

/** A project's notes as they are read and edited: kept on Done, when the field is left, and when the page goes away. */
export function useNotes(project: Project, onSave: SaveNotes) {
  const [text, setText] = useState(project.notes);
  const [editing, setEditing] = useState(false);
  const projectIdRef = useRef(project.id);
  /** What the engine has: the last notes it sent, or the last the person saved. */
  const kept = useRef(project.notes);
  const latest = useRef(project.notes);
  /** The person changed the text since it was last kept. */
  const dirty = useRef(false);

  const change = useCallback((next: string) => { dirty.current = true; latest.current = next; setText(next); }, []);
  const saveFor = useCallback((id: string) => {
    if (!dirty.current) return;
    dirty.current = false;
    const before = kept.current;
    if (latest.current === before) return;
    kept.current = latest.current;
    onSave(id, latest.current).catch(() => {
      if (projectIdRef.current === id) { kept.current = before; dirty.current = true; }
    });
  }, [onSave]);
  const save = useCallback(() => saveFor(project.id), [saveFor, project.id]);
  useEffect(() => {
    if (projectIdRef.current !== project.id) {
      saveFor(projectIdRef.current);
      projectIdRef.current = project.id;
      dirty.current = false;
      kept.current = project.notes;
      latest.current = project.notes;
      setText(project.notes);
      setEditing(false);
      return;
    }
    kept.current = project.notes;
    // What the person is writing stays, whatever another window saved meanwhile.
    if (!dirty.current) { latest.current = project.notes; setText(project.notes); }
  }, [project.id, project.notes, saveFor]);
  const leave = useRef(save);
  leave.current = save;
  useEffect(() => () => leave.current(), []);

  const edit = useCallback(() => setEditing(true), []);
  const done = useCallback(() => { save(); setEditing(false); }, [save]);
  return {text, editing, change, save, edit, done};
}

/** A project's Notes in the main area: Markdown to read, and the text itself after Edit. ⌘S or Ctrl+S keeps it. */
export const ProjectNotes = memo(function ProjectNotes({project, onSave, error, onDismissError}: {
  project: Project; onSave: SaveNotes; error: string | null; onDismissError: () => void;
}) {
  const {colors} = useTheme(); const styles = useStyles();
  const {text, editing, change, save, edit, done} = useNotes(project, onSave);
  const onKey = ({key, mod}: KeyInfo): boolean => {
    if (key.toLowerCase() !== 's' || !mod) return false;
    save();
    return true;
  };
  // As in the message box: the desktop hosts hand the field's keys over, the web reads them as they are pressed.
  const keys = desktop ? keyProps([{key: 's', mod: true}], onKey)
    : {onKeyPress: (event: NativeSyntheticEvent<TextInputKeyPressEventData>) => { if (onKey(pressedKey(event as never))) event.preventDefault(); }};
  const count = notesCount(text);

  return <View style={styles.page}>
    <View style={styles.header}>
      <Text selectable={false} accessibilityRole="header" numberOfLines={1} style={styles.title}>Notes</Text>
      {editing ? <Button label="Done" onPress={done} /> : text.trim() ? <Button label="Edit" onPress={edit} /> : null}
    </View>
    {editing ? <View style={[styles.column, styles.editor]}>
      <TextInput autoFocus multiline {...noFocusRing} value={text} maxLength={NOTES_MOST} textAlignVertical="top" onChangeText={change}
        placeholder={NOTES_HINT} placeholderTextColor={colors.placeholder} accessibilityLabel="Notes"
        selectionColor={windows ? undefined : colors.selection} onBlur={save} {...keys} style={styles.input} />
      {count ? <Text selectable={false} style={styles.count}>{count}</Text> : null}
    </View> : !text.trim() ? <Pressable {...INSTANT_PRESS} accessibilityRole="button" accessibilityLabel="Write notes" onPress={edit}
      style={({pressed}) => [styles.column, styles.empty, pressed && {opacity: 0.72}]}>
      <Text selectable={false} style={styles.hint}>{NOTES_HINT}</Text>
    </Pressable> : <FadingScroll surface={colors.bg} onward="page" label="Scroll down" contentContainerStyle={styles.reading}>
      <View style={styles.column}>
        <Markdown body={text} />
      </View>
    </FadingScroll>}
    {error ? <Hoverable accessibilityRole="alert" accessibilityLabel={error} onPress={onDismissError}
      style={({hovered, pressed}) => [styles.errorWrap, (hovered || pressed) && {opacity: 0.72}]}>
      <Text style={styles.error}>{error}</Text>
    </Hoverable> : null}
  </View>;
});

const useStyles = themed(colors => StyleSheet.create({
  page: {flex: 1, minWidth: 0, backgroundColor: colors.bg},
  header: {height: HEADER_HEIGHT, flexDirection: 'row', alignItems: 'center', justifyContent: 'space-between', paddingLeft: 20, paddingRight: 14,
    borderBottomWidth: StyleSheet.hairlineWidth, borderColor: colors.hairline},
  title: {fontSize: 15, fontWeight: '600', color: colors.text},
  column: {width: '100%', maxWidth: 800, alignSelf: 'center', paddingHorizontal: 28},
  reading: {paddingTop: 24, paddingBottom: 40},
  empty: {flex: 1, paddingTop: 24},
  hint: {fontSize: 15, lineHeight: 22, color: colors.placeholder},
  editor: {flex: 1, minHeight: 0, paddingTop: 24, paddingBottom: 20, gap: 6},
  input: {flex: 1, padding: 0, fontSize: 15, lineHeight: 22, color: colors.text, outlineWidth: 0},
  count: {fontSize: 11.5, color: colors.muted, textAlign: 'right', fontVariant: ['tabular-nums']},
  errorWrap: {alignSelf: 'center', maxWidth: 800, paddingHorizontal: 28, paddingVertical: 10},
  error: {fontSize: 13, color: colors.danger},
}));
