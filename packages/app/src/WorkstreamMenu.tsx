import React, {useState} from 'react';
import {Pressable, StyleSheet, Text, TextInput, View} from 'react-native';
import {themed, useTheme} from './theme';
import {pressEscape} from './escape';
import {pressedKey} from './host';
import {Icon} from './Icon';
import {Accelerator, MenuHeading, MenuRow, MenuRule, Popover, type Rect} from './Menu';
import type {Workstream} from './protocol';

/** What sits at the right of a workstream's row: a check on the open one, its unread count, an orange dot while
 * its team works, and, on hover, the three dots that offer Rename and Remove. */
function Trailing({workstream, current, hovered, onOptions}: {workstream: Workstream; current: boolean; hovered: boolean; onOptions: () => void}) {
  const {colors} = useTheme(); const styles = useStyles();
  return <View style={styles.trailing}>
    {hovered && <Pressable accessibilityRole="button" accessibilityLabel={`Options for ${workstream.name}`} onPress={onOptions} style={styles.more}>
      <Icon name="more" color={colors.secondary} size={15} />
    </Pressable>}
    {workstream.working && !current && <View style={styles.dot} />}
    {workstream.unread > 0 && !current && <View style={styles.badge}><Text selectable={false} style={styles.badgeText}>{workstream.unread}</Text></View>}
    {current && <Icon name="check" color={colors.text} size={16} stroke={2} />}
  </View>;
}

/** The menu under the workstream's name: a search field, the folder's workstreams, and New workstream. A secondary
 * click on a row, or its three dots, turns the menu into that row's options. */
export function WorkstreamMenu({anchor, workstreams, currentId, newChord, onSelect, onCreate, onRename, onRemove, onClose}: {
  anchor: Rect; workstreams: Workstream[]; currentId: string | null;
  /** The New workstream shortcut, shown beside it. */
  newChord?: string | null;
  onSelect: (id: string) => void; onCreate: () => void; onRename: (workstream: Workstream) => void; onRemove: (workstream: Workstream) => void;
  onClose: () => void;
}) {
  const {colors} = useTheme(); const styles = useStyles();
  const [query, setQuery] = useState('');
  const [options, setOptions] = useState<Workstream | null>(null);
  const shown = workstreams.filter(item => item.name.toLowerCase().includes(query.trim().toLowerCase()));
  const pick = (id: string) => { onClose(); onSelect(id); };

  if (options) {
    return <Popover anchor={anchor} width={255} offset={11} notch label={`Options for ${options.name}`} onClose={onClose}>
      <MenuRow label={options.name} icon="chevronLeft" onPress={() => setOptions(null)} accessibilityLabel={`Back to workstreams from ${options.name}`} />
      <MenuRule />
      <MenuRow label="Rename…" icon="pencil" onPress={() => { onClose(); onRename(options); }} />
      <MenuRow label="Remove…" icon="trash" danger onPress={() => { onClose(); onRemove(options); }} />
    </Popover>;
  }
  return <Popover anchor={anchor} width={255} offset={11} notch label="Workstreams" onClose={onClose} style={styles.panel}>
    <View style={styles.search}>
      <TextInput autoFocus value={query} onChangeText={setQuery} placeholder="Search workstreams…" placeholderTextColor={colors.placeholder}
        accessibilityLabel="Search workstreams" style={styles.searchInput}
        onSubmitEditing={() => { if (shown[0]) pick(shown[0].id); }}
        onKeyPress={event => { if (pressedKey(event).key === 'Escape') pressEscape(); }} />
      <Icon name="search" color={colors.secondary} size={17} />
    </View>
    <MenuHeading>WORKSTREAMS</MenuHeading>
    {shown.map(item => <MenuRow key={item.id} label={item.name} selected={item.id === currentId} onPress={() => pick(item.id)} onSecondary={() => setOptions(item)}
      accessibilityLabel={`${item.name}${item.working ? ', working' : ''}${item.unread ? `, ${item.unread} unread` : ''}`}
      right={hovered => <Trailing workstream={item} current={item.id === currentId} hovered={hovered} onOptions={() => setOptions(item)} />} />)}
    <MenuRule />
    <MenuRow label="New workstream" icon="plus" onPress={() => { onClose(); onCreate(); }} right={<Accelerator chord={newChord ?? null} />} />
  </Popover>;
}

const useStyles = themed(colors => StyleSheet.create({
  panel: {paddingTop: 10, paddingBottom: 6},
  search: {flexDirection: 'row', alignItems: 'center', height: 34, marginHorizontal: 11, borderRadius: 8, backgroundColor: colors.menuField, paddingLeft: 10, paddingRight: 10},
  searchInput: {flex: 1, minWidth: 0, fontSize: 15, color: colors.text, height: 34},
  trailing: {flexDirection: 'row', alignItems: 'center', gap: 6},
  more: {width: 22, height: 20, borderRadius: 5, alignItems: 'center', justifyContent: 'center'},
  dot: {width: 7, height: 7, borderRadius: 3.5, backgroundColor: colors.working, marginRight: 3},
  badge: {minWidth: 19, height: 19, borderRadius: 9.5, paddingHorizontal: 5, backgroundColor: colors.menuSelected, alignItems: 'center', justifyContent: 'center', marginRight: -2},
  badgeText: {fontSize: 11.5, color: colors.tagText},
}));
