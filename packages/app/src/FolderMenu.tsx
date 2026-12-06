import React, {useState} from 'react';
import {ScrollView} from 'react-native';
import {useTheme} from './theme';
import {noFocusRing} from './host';
import {Icon} from './Icon';
import {Accelerator, MenuRow, MenuRule, PopoverSheet, RowOptions, type Rect} from './Menu';
import {Portal} from './Portal';
import type {Folder} from './protocol';

type FolderMenuProps = {
  anchor: Rect; folders: Folder[]; currentId: string | null;
  /** The shortcuts of Add folder and Settings, shown beside them. */
  chords?: {add: string | null; settings: string | null};
  onSelect: (id: string) => void; onAdd: () => void; onRename: (folder: Folder) => void; onRemove: (folder: Folder) => void;
  onConnections: () => void; onSettings: () => void; onClose: () => void;
};

function FolderMenuBody({anchor, folders, currentId, chords, onSelect, onAdd, onRename, onRemove, onConnections, onSettings, onClose}: FolderMenuProps) {
  const {colors} = useTheme();
  const [options, setOptions] = useState<string | null>(null);
  const run = (action: () => void) => () => { onClose(); action(); };
  return <PopoverSheet anchor={anchor} width={255} offset={11} notch label="Folders" onClose={onClose}>
    <ScrollView {...noFocusRing} style={{maxHeight: 240}} keyboardShouldPersistTaps="handled">
      {folders.map(folder => <MenuRow key={folder.id} label={folder.name} selected={folder.id === currentId} onPress={run(() => onSelect(folder.id))}
        onSecondary={() => setOptions(folder.id)} accessibilityLabel={`${folder.name}, ${folder.path}`}
        right={hovered => <RowOptions name={folder.name} hovered={hovered} open={options === folder.id} onOpen={() => setOptions(folder.id)} onClose={() => setOptions(null)}
          status={folder.id === currentId ? <Icon name="check" color={colors.text} size={16} stroke={2} /> : null}>
          <MenuRow label="Rename…" icon="pencil" onPress={run(() => onRename(folder))} />
          <MenuRow label="Remove…" icon="trash" danger onPress={run(() => onRemove(folder))} />
        </RowOptions>} />)}
    </ScrollView>
    <MenuRule />
    <MenuRow label="Add folder…" icon="plus" onPress={run(onAdd)} right={<Accelerator chord={chords?.add ?? null} />} />
    <MenuRule />
    <MenuRow label="Connections" icon="plug" onPress={run(onConnections)} />
    <MenuRow label="Settings" icon="settings" onPress={run(onSettings)} right={<Accelerator chord={chords?.settings ?? null} />} />
  </PopoverSheet>;
}

/** The menu under the folder's name: the folders, Add folder, then Connections and Settings. A secondary click on a
 * folder's row, or its three dots, opens that folder's options: Rename and Remove. */
export function FolderMenu(props: FolderMenuProps) {
  return <Portal><FolderMenuBody {...props} /></Portal>;
}
