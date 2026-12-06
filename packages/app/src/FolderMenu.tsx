import React from 'react';
import {ScrollView} from 'react-native';
import {useTheme} from './theme';
import {Icon} from './Icon';
import {Accelerator, MenuRow, MenuRule, Popover, type Rect} from './Menu';
import type {Folder} from './protocol';

/** The menu under the folder's name: the folders, then what can be done with the open one, then Connections and Settings. */
export function FolderMenu({anchor, folders, currentId, chords, onSelect, onAdd, onRename, onRemove, onConnections, onSettings, onClose}: {
  anchor: Rect; folders: Folder[]; currentId: string | null;
  /** The shortcuts of Add folder and Settings, shown beside them. */
  chords?: {add: string | null; settings: string | null};
  onSelect: (id: string) => void; onAdd: () => void; onRename: () => void; onRemove: () => void; onConnections: () => void; onSettings: () => void;
  onClose: () => void;
}) {
  const {colors} = useTheme();
  const run = (action: () => void) => () => { onClose(); action(); };
  return <Popover anchor={anchor} width={255} offset={11} notch label="Folders" onClose={onClose}>
    <ScrollView style={{maxHeight: 240}} keyboardShouldPersistTaps="handled">
      {folders.map(folder => <MenuRow key={folder.id} label={folder.name} selected={folder.id === currentId} onPress={run(() => onSelect(folder.id))}
        accessibilityLabel={`${folder.name}, ${folder.path}`}
        right={folder.id === currentId ? <Icon name="check" color={colors.text} size={16} stroke={2} /> : null} />)}
    </ScrollView>
    <MenuRule />
    <MenuRow label="Add folder…" icon="plus" onPress={run(onAdd)} right={<Accelerator chord={chords?.add ?? null} />} />
    <MenuRow label="Rename folder…" icon="pencil" onPress={run(onRename)} />
    <MenuRow label="Remove folder…" icon="trash" onPress={run(onRemove)} />
    <MenuRule />
    <MenuRow label="Connections" icon="plug" onPress={run(onConnections)} />
    <MenuRow label="Settings" icon="settings" onPress={run(onSettings)} right={<Accelerator chord={chords?.settings ?? null} />} />
  </Popover>;
}
