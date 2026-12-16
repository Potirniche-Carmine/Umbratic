import React, {useState} from 'react';
import {StyleSheet, Text, View} from 'react-native';
import {Button, IconButton} from './controls';
import {DialogSheet, SingleLineInput} from './Dialog';
import {folderName} from './dms';
import {FolderBrowser} from './FolderBrowser';
import {shortPath, withFolder, withoutFolder} from './folders';
import {Icon} from './Icon';
import {Portal} from './Portal';
import type {Browse} from './protocol';
import {themed, useTheme} from './theme';

type Browsing = {home?: string; browse: (path?: string, files?: boolean) => Promise<Browse>};

/** A channel's folders, each a row with its name, its path and a remove button, the one it works in first; and Add
 * folder…, which opens the folder browser. */
function FolderList({folders, home, browse, onChange}: Browsing & {folders: string[]; onChange: (folders: string[]) => void}) {
  const {colors} = useTheme(); const styles = useStyles();
  const [browsing, setBrowsing] = useState(false);
  return <>
    {folders.length ? <View style={styles.list}>
      {folders.map((path, index) => <View key={path} style={styles.row}>
        <Icon name="folder" color={colors.secondary} size={15} />
        <Text selectable={false} numberOfLines={1} style={styles.name}>{folderName(path)}</Text>
        <Text selectable={false} numberOfLines={1} ellipsizeMode="middle" style={styles.path}>{shortPath(path, home)}</Text>
        <IconButton icon="close" label={`Remove ${folderName(path)}`} size={13} onPress={() => onChange(withoutFolder(folders, index))} />
      </View>)}
    </View> : null}
    <Button label="Add folder…" icon="plus" quiet onPress={() => setBrowsing(true)} style={styles.add} />
    {browsing ? <FolderBrowser start={folders[folders.length - 1] ?? home} browse={browse}
      onChoose={path => { onChange(withFolder(folders, path)); setBrowsing(false); }} onClose={() => setBrowsing(false)} /> : null}
  </>;
}

type NewChannelProps = Browsing & {onSubmit: (name: string, folders: string[]) => void; onClose: () => void};

function NewChannelBody({home, browse, onSubmit, onClose}: NewChannelProps) {
  const [name, setName] = useState('');
  const [folders, setFolders] = useState<string[]>([]);
  const trimmed = name.trim();
  const submit = () => { if (trimmed) { onClose(); onSubmit(trimmed, folders); } };
  return <DialogSheet title="New channel" onClose={onClose} actions={<>
    <Button label="Cancel" onPress={onClose} />
    <Button label="Create" primary disabled={!trimmed} onPress={submit} />
  </>}>
    <SingleLineInput autoFocus value={name} onChangeText={setName} placeholder="Name" accessibilityLabel="Name" onSubmitEditing={submit} />
    <FolderList folders={folders} home={home} browse={browse} onChange={setFolders} />
  </DialogSheet>;
}

/** Asks for a new channel's name and, if the person wants them, the folders it works on. */
export function NewChannelDialog(props: NewChannelProps) {
  return <Portal><NewChannelBody {...props} /></Portal>;
}

type FoldersProps = Browsing & {initial: string[]; onSave: (folders: string[]) => void; onClose: () => void};

function FoldersBody({initial, home, browse, onSave, onClose}: FoldersProps) {
  const [folders, setFolders] = useState(initial);
  const same = folders.length === initial.length && folders.every((path, index) => path === initial[index]);
  return <DialogSheet title="Folders" onClose={onClose} actions={<>
    <Button label="Cancel" onPress={onClose} />
    <Button label="Save" primary disabled={same} onPress={() => { onClose(); onSave(folders); }} />
  </>}>
    <FolderList folders={folders} home={home} browse={browse} onChange={setFolders} />
  </DialogSheet>;
}

/** A channel's folders, to add to and take from. */
export function FoldersDialog(props: FoldersProps) {
  return <Portal><FoldersBody {...props} /></Portal>;
}

const useStyles = themed(colors => StyleSheet.create({
  list: {borderWidth: StyleSheet.hairlineWidth, borderColor: colors.hairline, borderRadius: 8, padding: 4},
  row: {flexDirection: 'row', alignItems: 'center', gap: 8, height: 32, paddingLeft: 8, paddingRight: 4},
  name: {flexShrink: 0, maxWidth: '50%', fontSize: 13.5, color: colors.text},
  path: {flex: 1, minWidth: 0, fontSize: 12.5, color: colors.muted},
  add: {alignSelf: 'flex-start', paddingHorizontal: 8, marginLeft: -8},
}));
