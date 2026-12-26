import React, {useState} from 'react';
import {StyleSheet, Text, View} from 'react-native';
import {Button, Hoverable, IconButton} from './controls';
import {DialogSheet} from './Dialog';
import {FolderBrowser} from './FolderBrowser';
import {shortPath, withFolder, withoutFolder} from './folders';
import {Icon} from './Icon';
import {Portal} from './Portal';
import {folderName} from './projects';
import type {Browse} from './protocol';
import {themed, useTheme} from './theme';

export type Browsing = {home?: string; browse: (path?: string, files?: boolean) => Promise<Browse>};

/**
 * A project's or chat's folders in a single grouped inset card: each folder sits on a two-line row (name and shortened
 * path) with a remove button, followed by an integrated Add folder… row at the foot of the card. With `lockFirst`, the
 * first folder stays put without a remove button.
 */
export function FolderList({folders, home, browse, onChange, lockFirst}: Browsing & {
  folders: string[]; onChange: (folders: string[]) => void; lockFirst?: boolean;
}) {
  const {colors} = useTheme(); const styles = useStyles();
  const [browsing, setBrowsing] = useState(false);
  return <>
    <View style={styles.group}>
      {folders.map((path, index) => (
        <View key={path}>
          <View style={[styles.row, lockFirst && index === 0 && styles.lockedRow]}>
            <View style={styles.iconBadge}>
              <Icon name="folder" color={colors.secondary} size={15} />
            </View>
            <View style={styles.copy}>
              <Text selectable={false} numberOfLines={1} style={styles.name}>{folderName(path)}</Text>
              <Text selectable={false} numberOfLines={1} ellipsizeMode="middle" style={styles.path}>{shortPath(path, home)}</Text>
            </View>
            {lockFirst && index === 0 ? null : (
              <IconButton icon="close" label={`Remove ${folderName(path)}`} size={13}
                onPress={() => onChange(withoutFolder(folders, index))} style={styles.remove} />
            )}
          </View>
          <View style={styles.separator} />
        </View>
      ))}
      <Hoverable accessibilityRole="button" accessibilityLabel="Add folder" onPress={() => setBrowsing(true)}
        style={({hovered, pressed}) => [styles.addRow, hovered && {backgroundColor: colors.fill}, pressed && {opacity: 0.78}]}>
        {({hovered}) => <>
          <View style={[styles.iconBadge, hovered && {backgroundColor: colors.menuSelected}]}>
            <Icon name="plus" color={hovered ? colors.text : colors.secondary} size={14} stroke={2} />
          </View>
          <Text selectable={false} numberOfLines={1} style={[styles.addLabel, hovered && {color: colors.text}]}>Add folder…</Text>
          <Icon name="chevronRight" color={hovered ? colors.secondary : colors.faint} size={14} stroke={1.8} />
        </>}
      </Hoverable>
    </View>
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
  group: {borderRadius: 12, backgroundColor: colors.panel, borderWidth: StyleSheet.hairlineWidth, borderColor: colors.hairline, overflow: 'hidden'},
  row: {minHeight: 46, flexDirection: 'row', alignItems: 'center', gap: 10, paddingLeft: 10, paddingRight: 8, paddingVertical: 6},
  lockedRow: {paddingRight: 12},
  iconBadge: {width: 28, height: 28, borderRadius: 7, backgroundColor: colors.fill, alignItems: 'center', justifyContent: 'center'},
  copy: {flex: 1, minWidth: 0, gap: 1},
  name: {fontSize: 13.5, fontWeight: '500', color: colors.text},
  path: {fontSize: 11.5, color: colors.muted},
  remove: {width: 26, height: 26, borderRadius: 7},
  separator: {height: StyleSheet.hairlineWidth, backgroundColor: colors.hairline, marginLeft: 48},
  addRow: {height: 42, flexDirection: 'row', alignItems: 'center', gap: 10, paddingHorizontal: 10},
  addLabel: {flex: 1, fontSize: 13.5, fontWeight: '500', color: colors.secondary},
}));
