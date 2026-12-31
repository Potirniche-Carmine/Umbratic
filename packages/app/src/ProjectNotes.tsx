import React, {memo, useCallback, useEffect, useRef, useState} from 'react';
import {StyleSheet, Text, TextInput, View, type NativeSyntheticEvent, type TextInputKeyPressEventData} from 'react-native';
import {Button, Hoverable} from './controls';
import {FadingScroll} from './FadingScroll';
import {HEADER_HEIGHT} from './Header';
import {desktop, keyProps, macos, noFocusRing, pressedKey, windows, type KeyInfo} from './host';
import {Icon} from './Icon';
import {Markdown} from './Markdown';
import {Arrive} from './motion';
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
  // Coming back from writing, the notes arrive; opened, they are simply there.
  const [left, setLeft] = useState(false);
  useEffect(() => { if (editing) setLeft(true); }, [editing]);

  const empty = !text.trim();
  return <View style={styles.page}>
    <View style={styles.header}>
      <Text selectable={false} accessibilityRole="header" numberOfLines={1} style={styles.title}>Notes</Text>
      {editing && count ? <Text selectable={false} style={styles.count}>{count}</Text> : null}
      {editing ? <Button label="Done" primary onPress={done} /> : !empty ? <Button label="Edit" icon="pencil" onPress={edit} /> : null}
    </View>
    {editing ? <Arrive key="edit" fresh fills>
      <TextInput autoFocus multiline {...noFocusRing} value={text} maxLength={NOTES_MOST} textAlignVertical="top" onChangeText={change}
        placeholder={NOTES_HINT} placeholderTextColor={colors.placeholder} accessibilityLabel="Notes"
        selectionColor={windows ? undefined : colors.selection} onBlur={save} {...keys} style={[styles.column, styles.input]} />
    </Arrive> : empty ? <View style={styles.empty}>
      <View style={styles.emptyIcon}><Icon name="notes" size={22} color={colors.secondary} /></View>
      <Text selectable={false} style={styles.hint}>{NOTES_HINT}</Text>
      <Button label="Write notes" onPress={edit} />
    </View> : <Arrive key="read" fresh={left} fills>
      <FadingScroll surface={colors.bg} onward="page" label="Scroll down" contentContainerStyle={styles.reading}>
        <View style={styles.column}>
          <Markdown body={text} />
        </View>
      </FadingScroll>
    </Arrive>}
    {error ? <Hoverable accessibilityRole="alert" accessibilityLabel={error} onPress={onDismissError}
      style={({hovered, pressed}) => [styles.errorWrap, (hovered || pressed) && {opacity: 0.72}]}>
      <Text style={styles.error}>{error}</Text>
    </Hoverable> : null}
  </View>;
});

const TOP = 32;
const useStyles = themed(colors => StyleSheet.create({
  page: {flex: 1, minWidth: 0, backgroundColor: colors.bg},
  header: {height: HEADER_HEIGHT, flexDirection: 'row', alignItems: 'center', gap: 12, paddingLeft: 20, paddingRight: 14,
    borderBottomWidth: StyleSheet.hairlineWidth, borderColor: colors.hairline},
  title: {flex: 1, fontSize: 15, fontWeight: '600', color: colors.text},
  count: {fontSize: 12, color: colors.muted, fontVariant: ['tabular-nums']},
  // Read and written in the same column, so that Edit moves no text sideways.
  column: {width: '100%', maxWidth: 720, alignSelf: 'center', paddingHorizontal: 28},
  reading: {paddingTop: TOP, paddingBottom: 56},
  // A Mac sets the caret and the placeholder by the font's own line, not by a line height.
  input: {flex: 1, minHeight: 0, paddingTop: TOP, paddingBottom: 24, fontSize: 15, ...(macos ? {} : {lineHeight: 23}), color: colors.text, outlineWidth: 0},
  empty: {flex: 1, alignItems: 'center', justifyContent: 'center', gap: 14, padding: 28, paddingBottom: HEADER_HEIGHT + 28},
  emptyIcon: {width: 48, height: 48, borderRadius: 13, alignItems: 'center', justifyContent: 'center', backgroundColor: colors.panel,
    borderWidth: StyleSheet.hairlineWidth, borderColor: colors.inputBorder},
  hint: {fontSize: 14, lineHeight: 20, color: colors.muted, textAlign: 'center'},
  errorWrap: {alignSelf: 'center', maxWidth: 720, paddingHorizontal: 28, paddingVertical: 10},
  error: {fontSize: 13, color: colors.danger},
}));
