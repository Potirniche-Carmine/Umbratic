import React from 'react';
import {themed, useTheme} from './theme';
import {Icon} from './Icon';
import {MenuRow, MenuRule, Popover, type Rect} from './Menu';
import type {Folder} from './protocol';

/** The menu under the folder's name: the folders, then what can be done with the open one, then Connections. */
export function FolderMenu({anchor, folders, currentId, onSelect, onAdd, onRename, onRemove, onConnections, onClose}: {
  anchor: Rect; folders: Folder[]; currentId: string | null;
  onSelect: (id: string) => void; onAdd: () => void; onRename: () => void; onRemove: () => void; onConnections: () => void; onClose: () => void;
}) {
  const {colors} = useTheme();
  const run = (action: () => void) => () => { onClose(); action(); };
  return <Popover anchor={anchor} width={255} offset={11} notch label="Folders" onClose={onClose}>
    {folders.map(folder => <MenuRow key={folder.id} label={folder.name} selected={folder.id === currentId} onPress={run(() => onSelect(folder.id))}
      accessibilityLabel={`${folder.name}, ${folder.path}`}
      right={folder.id === currentId ? <Icon name="check" color={colors.text} size={16} stroke={2} /> : null} />)}
    <MenuRule />
    <MenuRow label="Add folder…" icon="plus" onPress={run(onAdd)} />
    <MenuRow label="Rename folder…" icon="pencil" onPress={run(onRename)} />
    <MenuRow label="Remove folder…" icon="trash" onPress={run(onRemove)} />
    <MenuRule />
    <MenuRow label="Connections" icon="plug" onPress={run(onConnections)} />
  </Popover>;
}
