import React, {useEffect, useState} from 'react';
import {ScrollView, StyleSheet, Text, TextInput, View} from 'react-native';
import {themed, useTheme} from './theme';
import {Hoverable} from './controls';
import {pressEscape} from './escape';
import {desktop, keyProps, noFocusRing, pressedKey, type KeyInfo} from './host';
import {Icon} from './Icon';
import {MenuHeading, MenuRow, MenuRule, PopoverSheet, type Rect} from './Menu';
import {Portal} from './Portal';
import type {Workstream} from './protocol';

/** What sits at the right of a workstream's row: a check on the open one, its unread count, an orange dot while
 * its team works, and, on hover, the three dots that offer Rename and Remove. */
function Trailing({workstream, current, hovered, onOptions}: {workstream: Workstream; current: boolean; hovered: boolean; onOptions: () => void}) {
  const {colors} = useTheme(); const styles = useStyles();
  return <View style={styles.trailing}>
    {hovered && <Hoverable accessibilityRole="button" accessibilityLabel={`Options for ${workstream.name}`} hitSlop={6} onPress={onOptions}
      style={({hovered: over, pressed}) => [styles.more, over && {backgroundColor: colors.menuSelected}, pressed && {opacity: 0.7}]}>
      <Icon name="more" color={colors.secondary} size={15} />
    </Hoverable>}
    {workstream.working && !current && <View style={styles.dot} />}
    {workstream.unread > 0 && !current && <View style={styles.badge}><Text selectable={false} style={styles.badgeText}>{workstream.unread}</Text></View>}
    {current && <Icon name="check" color={colors.text} size={16} stroke={2} />}
  </View>;
}

type WorkstreamMenuProps = {
  anchor: Rect; workstreams: Workstream[]; currentId: string | null;
  onSelect: (id: string) => void; onCreate: () => void; onRename: (workstream: Workstream) => void; onRemove: (workstream: Workstream) => void;
  onClose: () => void;
};

function WorkstreamMenuBody({anchor, workstreams, currentId, onSelect, onCreate, onRename, onRemove, onClose}: WorkstreamMenuProps) {
  const {colors} = useTheme(); const styles = useStyles();
  const [query, setQuery] = useState('');
  const [options, setOptions] = useState<Workstream | null>(null);
  const shown = workstreams.filter(item => item.name.toLowerCase().includes(query.trim().toLowerCase()));
  const [highlight, setHighlight] = useState<number | null>(null);
  useEffect(() => { setHighlight(query.trim() && shown.length ? 0 : null); }, [query, shown.length]);
  const pick = (id: string) => { onClose(); onSelect(id); };
  const onKey = ({key}: KeyInfo): boolean => {
    if (key === 'Escape') return pressEscape();
    if (!shown.length) return false;
    if (key === 'ArrowDown') { setHighlight(index => (index === null ? 0 : (index + 1) % shown.length)); return true; }
    if (key === 'ArrowUp') { setHighlight(index => (index === null ? shown.length - 1 : (index - 1 + shown.length) % shown.length)); return true; }
    if (key === 'Enter') {
      const target = shown[Math.min(highlight ?? 0, shown.length - 1)];
      if (target) { pick(target.id); return true; }
    }
    return false;
  };
  const desktopKeys = desktop ? keyProps(['ArrowDown', 'ArrowUp', 'Enter', 'Escape'], onKey) : {};

  if (options) {
    return <PopoverSheet anchor={anchor} width={255} offset={11} notch label={`Options for ${options.name}`} onClose={onClose}>
      <MenuRow label={options.name} icon="chevronLeft" onPress={() => setOptions(null)} accessibilityLabel={`Back to workstreams from ${options.name}`} />
      <MenuRule />
      <MenuRow label="Rename…" icon="pencil" onPress={() => { onClose(); onRename(options); }} />
      <MenuRow label="Remove…" icon="trash" danger onPress={() => { onClose(); onRemove(options); }} />
    </PopoverSheet>;
  }
  return <PopoverSheet anchor={anchor} width={255} offset={11} notch label="Workstreams" onClose={onClose} style={styles.panel}>
    <View style={styles.search}>
      <TextInput autoFocus {...noFocusRing} spellCheck={false} value={query} onChangeText={setQuery} placeholder="Search workstreams…" placeholderTextColor={colors.placeholder}
        accessibilityLabel="Search workstreams" style={styles.searchInput}
        onSubmitEditing={() => { const target = shown[Math.min(highlight ?? 0, shown.length - 1)]; if (target) pick(target.id); }}
        onKeyPress={event => { if (!desktop && onKey(pressedKey(event))) event.preventDefault(); }} {...desktopKeys} />
      <Icon name="search" color={colors.secondary} size={17} />
    </View>
    <MenuHeading>WORKSTREAMS</MenuHeading>
    <ScrollView {...noFocusRing} style={styles.list} keyboardShouldPersistTaps="handled">
      {shown.map((item, index) => <MenuRow key={item.id} label={item.name} selected={highlight === index || (highlight === null && item.id === currentId)}
        onPress={() => pick(item.id)} onSecondary={() => setOptions(item)}
        accessibilityLabel={`${item.name}${item.working ? ', working' : ''}${item.unread ? `, ${item.unread} unread` : ''}`}
        right={hovered => <Trailing workstream={item} current={item.id === currentId} hovered={hovered} onOptions={() => setOptions(item)} />} />)}
    </ScrollView>
    <MenuRule />
    <MenuRow label="New workstream" icon="plus" onPress={() => { onClose(); onCreate(); }} />
  </PopoverSheet>;
}

/** The menu under the workstream's name: a search field, the folder's workstreams, and New workstream. A secondary
 * click on a row, or its three dots, turns the menu into that row's options. */
export function WorkstreamMenu(props: WorkstreamMenuProps) {
  return <Portal><WorkstreamMenuBody {...props} /></Portal>;
}

const useStyles = themed(colors => StyleSheet.create({
  panel: {paddingTop: 10, paddingBottom: 6},
  list: {maxHeight: 280},
  search: {flexDirection: 'row', alignItems: 'center', height: 34, marginHorizontal: 11, borderRadius: 8, backgroundColor: colors.menuField, paddingLeft: 10, paddingRight: 10},
  searchInput: {flex: 1, minWidth: 0, fontSize: 14.5, color: colors.text, height: 22, paddingVertical: 0, paddingHorizontal: 0, backgroundColor: 'transparent', borderWidth: 0},
  trailing: {flexDirection: 'row', alignItems: 'center', gap: 6},
  more: {width: 22, height: 20, borderRadius: 5, alignItems: 'center', justifyContent: 'center'},
  dot: {width: 7, height: 7, borderRadius: 3.5, backgroundColor: colors.working, marginRight: 3},
  badge: {minWidth: 19, height: 19, borderRadius: 9.5, paddingHorizontal: 5, backgroundColor: colors.menuSelected, alignItems: 'center', justifyContent: 'center', marginRight: -2},
  badgeText: {fontSize: 11.5, color: colors.tagText},
}));
