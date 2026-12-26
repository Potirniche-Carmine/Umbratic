import React, {useState} from 'react';
import {StyleSheet, Text, View} from 'react-native';
import {Button, IconButton} from './controls';
import {DialogSheet} from './Dialog';
import {FolderBrowser} from './FolderBrowser';
import {shortPath, withFolder, withoutFolder} from './folders';
import {Icon} from './Icon';
import {Portal} from './Portal';
import {folderName} from './projects';
import type {Browse} from './protocol';
import {themed, useTheme} from './theme';

export type Browsing = {home?: string; browse: (path?: string, files?: boolean) => Promise<Browse>};

/** A project's or chat's folders, each a row with its name, its path and a remove button, the one it works in first;
 * and Add folder…, which opens the folder browser. With `lockFirst`, the first folder stays put without a remove button. */
export function FolderList({folders, home, browse, onChange, lockFirst}: Browsing & {
  folders: string[]; onChange: (folders: string[]) => void; lockFirst?: boolean;
}) {
  const {colors} = useTheme(); const styles = useStyles();
  const [browsing, setBrowsing] = useState(false);
  return <>
    {folders.length ? <View style={styles.list}>
      {folders.map((path, index) => <View key={path} style={[styles.row, lockFirst && index === 0 && styles.lockedRow]}>
        <Icon name="folder" color={colors.secondary} size={15} />
        <Text selectable={false} numberOfLines={1} style={styles.name}>{folderName(path)}</Text>
        <Text selectable={false} numberOfLines={1} ellipsizeMode="middle" style={styles.path}>{shortPath(path, home)}</Text>
        {lockFirst && index === 0 ? null
          : <IconButton icon="close" label={`Remove ${folderName(path)}`} size={13} onPress={() => onChange(withoutFolder(folders, index))} />}
      </View>)}
    </View> : null}
    <Button label="Add folder…" icon="plus" quiet onPress={() => setBrowsing(true)} style={styles.add} />
    {browsing ? <FolderBrowser start={home} browse={browse}
      onChoose={path => { onChange(withFolder(folders, path)); setBrowsing(false); }} onClose={() => setBrowsing(false)} /> : null}
  </>;
}

type FoldersProps = Browsing & {initial: string[]; lockFirst?: boolean; onSave: (folders: string[]) => void; onClose: () => void};

function FoldersBody({initial, lockFirst, home, browse, onSave, onClose}: FoldersProps) {
  const [folders, setFolders] = useState(initial);
  const same = folders.length === initial.length && folders.every((path, index) => path === initial[index]);
  return <DialogSheet title="Folders" onClose={onClose} actions={<>
    <Button label="Cancel" onPress={onClose} />
    <Button label="Save" primary disabled={same} onPress={() => { onClose(); onSave(folders); }} />
  </>}>
    <FolderList folders={folders} home={home} browse={browse} onChange={setFolders} lockFirst={lockFirst} />
  </DialogSheet>;
}

/** A chat's folders, to add to and take from. */
export function FoldersDialog(props: FoldersProps) {
  return <Portal><FoldersBody {...props} /></Portal>;
}

const useStyles = themed(colors => StyleSheet.create({
  list: {borderWidth: StyleSheet.hairlineWidth, borderColor: colors.hairline, borderRadius: 8, padding: 4},
  row: {flexDirection: 'row', alignItems: 'center', gap: 8, height: 32, paddingLeft: 8, paddingRight: 4},
  lockedRow: {paddingRight: 10},
  name: {flexShrink: 0, maxWidth: '50%', fontSize: 13.5, color: colors.text},
  path: {flex: 1, minWidth: 0, fontSize: 12.5, color: colors.muted},
  add: {alignSelf: 'flex-start', paddingHorizontal: 8, marginLeft: -8},
}));
