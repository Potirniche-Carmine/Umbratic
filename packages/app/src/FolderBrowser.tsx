import React, {useEffect, useState} from 'react';
import {ScrollView, StyleSheet, Text, TextInput, View} from 'react-native';
import {themed, useTheme} from './theme';
import {Button, Hoverable} from './controls';
import {Dialog, dialogInput} from './Dialog';
import {pressEscape} from './escape';
import {noFocusRing, pressedKey} from './host';
import {Icon} from './Icon';
import type {Browse, BrowseEntry} from './protocol';

/** A path inside `root`, written from `root`. */
export function relativePath(root: string, path: string): string {
  const base = root.replace(/[\\/]+$/, '');
  if (path === base) return '.';
  return path.startsWith(`${base}/`) || path.startsWith(`${base}\\`) ? path.slice(base.length + 1) : path;
}

/**
 * Moves through the folders on this computer with the engine's `browse`, the same on every host. In folder mode it
 * ends with Use this folder; with `files` it lists files too and a file is chosen by pressing it.
 */
export function FolderBrowser({start, files, browse, onChoose, onClose}: {
  start?: string; files?: boolean; browse: (path?: string, files?: boolean) => Promise<Browse>;
  onChoose: (path: string) => void; onClose: () => void;
}) {
  const {colors} = useTheme(); const styles = useStyles();
  const [listing, setListing] = useState<Browse | null>(null);
  const [field, setField] = useState(start ?? '');
  const [error, setError] = useState<string | null>(null);
  const go = (path?: string) => {
    browse(path, files).then(result => { setListing(result); setField(result.path); setError(null); },
      cause => setError(cause instanceof Error ? cause.message : String(cause)));
  };
  useEffect(() => { go(start); }, []);
  const choose = (entry: BrowseEntry) => {
    if (entry.folder) go(entry.path);
    else { onClose(); onChoose(entry.path); }
  };
  return <Dialog title={files ? 'Choose a file' : 'Choose a folder'} onClose={onClose} style={styles.card} actions={<>
    <Text accessibilityRole={error ? 'alert' : undefined} numberOfLines={2} style={styles.error}>{error ?? ''}</Text>
    <Button label="Cancel" onPress={onClose} />
    {!files && <Button label="Use this folder" primary disabled={!listing} onPress={() => { if (listing) { onClose(); onChoose(listing.path); } }} />}
  </>}>
    <View style={styles.pathRow}>
      <Button label="Up" icon="up" disabled={!listing?.parent} onPress={() => go(listing?.parent ?? undefined)} accessibilityLabel="Up to the parent folder" />
      <TextInput {...noFocusRing} value={field} onChangeText={setField} onSubmitEditing={() => go(field)} accessibilityLabel="Path"
        autoCorrect={false} autoCapitalize="none" spellCheck={false}
        onKeyPress={event => { if (pressedKey(event).key === 'Escape') pressEscape(); }}
        style={[styles.input, styles.path]} />
    </View>
    <ScrollView {...noFocusRing} style={styles.list} contentContainerStyle={styles.listContent} keyboardShouldPersistTaps="handled">
      {listing?.entries.map(entry => <Hoverable key={entry.path} accessibilityRole="button"
        accessibilityLabel={entry.folder ? `Open folder ${entry.name}` : `Choose file ${entry.name}`} onPress={() => choose(entry)}
        style={({hovered, pressed}) => [styles.entry, hovered && {backgroundColor: colors.fill}, pressed && {opacity: 0.72}]}>
        <Icon name={entry.folder ? 'folder' : 'file'} color={entry.folder ? colors.secondary : colors.muted} size={15} />
        <Text selectable={false} numberOfLines={1} style={[styles.entryText, !entry.folder && {color: colors.secondary}]}>{entry.name}</Text>
        {entry.folder && <Icon name="chevronRight" color={colors.faint} size={14} />}
      </Hoverable>)}
      {listing && !listing.entries.length && <Text style={styles.nothing}>{files ? 'Nothing here.' : 'No folders here.'}</Text>}
    </ScrollView>
  </Dialog>;
}

const useStyles = themed(colors => StyleSheet.create({
  input: dialogInput(colors),
  card: {width: 520, height: 460, maxHeight: '90%'},
  pathRow: {flexDirection: 'row', alignItems: 'center', gap: 8},
  path: {flex: 1},
  error: {flex: 1, fontSize: 12, lineHeight: 15, color: colors.danger, alignSelf: 'center'},
  list: {flex: 1, borderWidth: StyleSheet.hairlineWidth, borderColor: colors.hairline, borderRadius: 8},
  listContent: {padding: 4},
  entry: {flexDirection: 'row', alignItems: 'center', gap: 9, height: 30, paddingHorizontal: 8, borderRadius: 6},
  entryText: {flex: 1, fontSize: 13.5, color: colors.text},
  nothing: {fontSize: 13, color: colors.muted, padding: 10},
}));
