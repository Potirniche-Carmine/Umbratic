import React, {memo, useCallback, useEffect, useState} from 'react';
import {ScrollView, StyleSheet, Text, View, type NativeScrollEvent, type NativeSyntheticEvent} from 'react-native';
import {themed, useTheme} from './theme';
import {Button, Hoverable} from './controls';
import {DialogSheet, SingleLineInput} from './Dialog';
import {noFocusRing} from './host';
import {Icon} from './Icon';
import {Portal} from './Portal';
import type {Browse, BrowseEntry} from './protocol';

const INITIAL_ENTRIES = 30;
const LOAD_MORE_ENTRIES = 40;

/** A path inside `root`, written from `root`. */
export function relativePath(root: string, path: string): string {
  const base = root.replace(/[\\/]+$/, '');
  if (path === base) return '.';
  return path.startsWith(`${base}/`) || path.startsWith(`${base}\\`) ? path.slice(base.length + 1) : path;
}

type FolderBrowserProps = {
  start?: string; files?: boolean; browse: (path?: string, files?: boolean) => Promise<Browse>;
  onChoose: (path: string) => void; onClose: () => void;
};

const EntryRow = memo(function EntryRow({entry, onChoose}: {entry: BrowseEntry; onChoose: (entry: BrowseEntry) => void}) {
  const {colors} = useTheme(); const styles = useStyles();
  return <Hoverable accessibilityRole="button"
    accessibilityLabel={entry.folder ? `Open folder ${entry.name}` : `Choose file ${entry.name}`} onPress={() => onChoose(entry)}
    style={({hovered, pressed}) => [styles.entry, hovered && {backgroundColor: colors.fill}, pressed && {opacity: 0.72}]}>
    <Icon name={entry.folder ? 'folder' : 'file'} color={entry.folder ? colors.secondary : colors.muted} size={15} />
    <Text selectable={false} numberOfLines={1} style={[styles.entryText, !entry.folder && {color: colors.secondary}]}>{entry.name}</Text>
    {entry.folder && <Icon name="chevronRight" color={colors.muted} size={14} />}
  </Hoverable>;
});

function FolderBrowserBody({start, files, browse, onChoose, onClose}: FolderBrowserProps) {
  const styles = useStyles();
  const [listing, setListing] = useState<Browse | null>(null);
  const [shownCount, setShownCount] = useState(INITIAL_ENTRIES);
  const [field, setField] = useState(start ?? '');
  const [error, setError] = useState<string | null>(null);
  const go = useCallback((path?: string) => {
    browse(path, files).then(result => { setListing(result); setShownCount(INITIAL_ENTRIES); setField(result.path); setError(null); },
      cause => setError(cause instanceof Error ? cause.message : String(cause)));
  }, [browse, files]);
  useEffect(() => { go(start); }, []);
  const choose = useCallback((entry: BrowseEntry) => {
    if (entry.folder) go(entry.path);
    else { onClose(); onChoose(entry.path); }
  }, [go, onClose, onChoose]);
  const total = listing?.entries.length ?? 0;
  const onScroll = useCallback((event: NativeSyntheticEvent<NativeScrollEvent>) => {
    const {contentOffset, contentSize, layoutMeasurement} = event.nativeEvent;
    if (contentOffset.y + layoutMeasurement.height >= contentSize.height - 140) {
      setShownCount(prev => (prev < total ? Math.min(total, prev + LOAD_MORE_ENTRIES) : prev));
    }
  }, [total]);
  const entries = listing ? (total <= shownCount ? listing.entries : listing.entries.slice(0, shownCount)) : null;
  return <DialogSheet title={files ? 'Choose a file' : 'Choose a folder'} onClose={onClose} style={styles.card} actions={<>
    <Text accessibilityRole={error ? 'alert' : undefined} numberOfLines={2} style={styles.error}>{error ?? ''}</Text>
    <Button label="Cancel" onPress={onClose} />
    {!files && <Button label="Use this folder" primary disabled={!listing} onPress={() => { if (listing) { onClose(); onChoose(listing.path); } }} />}
  </>}>
    <View style={styles.pathRow}>
      <Button label="Up" icon="up" disabled={!listing?.parent} onPress={() => go(listing?.parent ?? undefined)} accessibilityLabel="Up to the parent folder" style={styles.upButton} />
      <SingleLineInput value={field} onChangeText={setField} onSubmitEditing={() => go(field)} accessibilityLabel="Path"
        autoCorrect={false} autoCapitalize="none" spellCheck={false} style={styles.path} />
    </View>
    <ScrollView {...noFocusRing} style={styles.list} contentContainerStyle={styles.listContent} keyboardShouldPersistTaps="handled"
      scrollEventThrottle={16} onScroll={onScroll}>
      {entries?.map(entry => <EntryRow key={entry.path} entry={entry} onChoose={choose} />)}
      {listing && !listing.entries.length && <Text style={styles.nothing}>{files ? 'Nothing here.' : 'No folders here.'}</Text>}
    </ScrollView>
  </DialogSheet>;
}

/**
 * Moves through the folders on this computer with the engine's `browse`, the same on every host. In folder mode it
 * ends with Use this folder; with `files` it lists files too and a file is chosen by pressing it.
 */
export function FolderBrowser(props: FolderBrowserProps) {
  return <Portal><FolderBrowserBody {...props} /></Portal>;
}

const useStyles = themed(colors => StyleSheet.create({
  card: {width: 520, height: 460, maxHeight: '90%'},
  pathRow: {flexDirection: 'row', alignItems: 'center', gap: 8},
  upButton: {height: 38, borderRadius: 10, paddingHorizontal: 11},
  path: {flex: 1},
  error: {flex: 1, fontSize: 12, lineHeight: 15, color: colors.danger, alignSelf: 'center'},
  list: {flex: 1, borderWidth: StyleSheet.hairlineWidth, borderColor: colors.hairline, borderRadius: 11, backgroundColor: colors.panel},
  listContent: {padding: 5},
  entry: {flexDirection: 'row', alignItems: 'center', gap: 9, height: 34, paddingHorizontal: 9, borderRadius: 8},
  entryText: {flex: 1, fontSize: 13.5, color: colors.text},
  nothing: {fontSize: 13, color: colors.muted, padding: 12},
}));
