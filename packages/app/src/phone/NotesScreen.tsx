/** A project's Notes on the phone: Markdown to read, and the text itself after Edit. */
import React, {memo} from 'react';
import {Pressable, ScrollView, StyleSheet, Text, TextInput, View} from 'react-native';
import {Markdown} from '../Markdown';
import {NOTES_HINT, useNotes, type SaveNotes} from '../ProjectNotes';
import type {Project} from '../protocol';
import {notesCount, NOTES_MOST} from '../tasks';
import {themed, useTheme} from '../theme';
import {Bar, TARGET} from './ui';

export const NotesScreen = memo(function NotesScreen({project, onSave}: {project: Project; onSave: SaveNotes}) {
  const {colors} = useTheme(); const styles = useStyles();
  const {text, editing, change, save, edit, done} = useNotes(project, onSave);
  const count = notesCount(text);
  const empty = !text.trim();
  return <View style={styles.screen}>
    <Bar back title="Notes" subtitle={project.name} right={editing || !empty
      ? <Pressable accessibilityRole="button" onPress={editing ? done : edit} style={({pressed}) => [styles.action, pressed && styles.pressed]}>
        <Text maxFontSizeMultiplier={1.4} style={styles.actionText}>{editing ? 'Done' : 'Edit'}</Text>
      </Pressable> : null} />
    {editing ? <>
      <TextInput autoFocus multiline value={text} maxLength={NOTES_MOST} textAlignVertical="top" onChangeText={change} onBlur={save}
        placeholder={NOTES_HINT} placeholderTextColor={colors.placeholder} accessibilityLabel="Notes" style={styles.input} />
      {count ? <Text style={styles.count}>{count}</Text> : null}
    </> : empty ? <Pressable accessibilityRole="button" accessibilityLabel="Write notes" onPress={edit} style={styles.empty}>
      <Text style={styles.hint}>{NOTES_HINT}</Text>
    </Pressable> : <ScrollView contentContainerStyle={styles.reading}><Markdown body={text} /></ScrollView>}
  </View>;
});

const useStyles = themed(colors => StyleSheet.create({
  screen: {flex: 1, backgroundColor: colors.bg},
  action: {minWidth: TARGET, height: TARGET, paddingHorizontal: 8, alignItems: 'center', justifyContent: 'center'},
  actionText: {fontSize: 16, fontWeight: '600', color: colors.text},
  pressed: {opacity: 0.6},
  reading: {padding: 16, paddingBottom: 32},
  empty: {flex: 1, padding: 16},
  hint: {fontSize: 16, lineHeight: 23, color: colors.placeholder},
  input: {flex: 1, paddingHorizontal: 16, paddingTop: 16, paddingBottom: 16, fontSize: 16, lineHeight: 23, color: colors.text},
  count: {fontSize: 12, color: colors.muted, textAlign: 'right', paddingHorizontal: 16, paddingBottom: 8},
}));
