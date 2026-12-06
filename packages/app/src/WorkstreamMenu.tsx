import React, {useEffect, useState} from 'react';
import {ScrollView, StyleSheet, TextInput, View} from 'react-native';
import {themed, useTheme} from './theme';
import {pressEscape} from './escape';
import {desktop, keyProps, macos, noFocusRing, pressedKey, useCursorOver, windows, type KeyInfo} from './host';
import {Icon} from './Icon';
import {MenuHeading, MenuRow, MenuRule, PopoverSheet, RowOptions, type Rect} from './Menu';
import {Portal} from './Portal';
import type {Workstream} from './protocol';

/** What a workstream's row says at its right: a check on the open one, a yellow dot while its team works, a blue
 * one when it has an answer not yet read. */
function Status({workstream, current}: {workstream: Workstream; current: boolean}) {
  const {colors} = useTheme(); const styles = useStyles();
  if (current) return <Icon name="check" color={colors.text} size={16} stroke={2} />;
  if (workstream.working) return <View style={[styles.dot, {backgroundColor: colors.working}]} />;
  if (workstream.unread > 0) return <View style={[styles.dot, {backgroundColor: colors.unread}]} />;
  return null;
}

type WorkstreamMenuProps = {
  anchor: Rect; workstreams: Workstream[]; currentId: string | null;
  onSelect: (id: string) => void; onCreate: () => void; onRename: (workstream: Workstream) => void; onRemove: (workstream: Workstream) => void;
  onClose: () => void;
};

function WorkstreamMenuBody({anchor, workstreams, currentId, onSelect, onCreate, onRename, onRemove, onClose}: WorkstreamMenuProps) {
  const {colors} = useTheme(); const styles = useStyles();
  const [query, setQuery] = useState('');
  const [options, setOptions] = useState<string | null>(null);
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
  const field = useCursorOver('field');

  return <PopoverSheet anchor={anchor} width={255} offset={11} notch label="Workstreams" onClose={onClose} style={styles.panel}>
    <View {...field} style={styles.search}>
      <TextInput autoFocus {...noFocusRing} spellCheck={false} value={query} onChangeText={setQuery} placeholder="Search workstreams…" placeholderTextColor={colors.placeholder}
        selectionColor={windows ? undefined : colors.selection}
        accessibilityLabel="Search workstreams" style={styles.searchInput}
        onSubmitEditing={() => { const target = shown[Math.min(highlight ?? 0, shown.length - 1)]; if (target) pick(target.id); }}
        onKeyPress={event => { if (!desktop && onKey(pressedKey(event))) event.preventDefault(); }} {...desktopKeys} />
      <Icon name="search" color={colors.secondary} size={17} />
    </View>
    <MenuHeading>Workstreams</MenuHeading>
    <ScrollView {...noFocusRing} style={styles.list} keyboardShouldPersistTaps="handled">
      {shown.map((item, index) => <MenuRow key={item.id} label={item.name} selected={highlight === index || (highlight === null && item.id === currentId)}
        onPress={() => pick(item.id)} onSecondary={() => setOptions(item.id)}
        accessibilityLabel={`${item.name}${item.working ? ', working' : ''}${item.unread ? `, ${item.unread} unread` : ''}`}
        right={hovered => <RowOptions name={item.name} hovered={hovered} open={options === item.id} onOpen={() => setOptions(item.id)} onClose={() => setOptions(null)}
          status={<Status workstream={item} current={item.id === currentId} />}>
          <MenuRow label="Rename…" icon="pencil" onPress={() => { onClose(); onRename(item); }} />
          <MenuRow label="Remove…" icon="trash" danger onPress={() => { onClose(); onRemove(item); }} />
        </RowOptions>} />)}
    </ScrollView>
    <MenuRule />
    <MenuRow label="New workstream" icon="plus" onPress={() => { onClose(); onCreate(); }} />
  </PopoverSheet>;
}

/** The menu under the workstream's name: a search field, the folder's workstreams, and New workstream. A secondary
 * click on a row, or its three dots, opens that row's options: Rename and Remove. */
export function WorkstreamMenu(props: WorkstreamMenuProps) {
  return <Portal><WorkstreamMenuBody {...props} /></Portal>;
}

const useStyles = themed(colors => StyleSheet.create({
  panel: {paddingTop: 10, paddingBottom: 6},
  list: {maxHeight: 280},
  search: {flexDirection: 'row', alignItems: 'center', height: 34, marginHorizontal: 11, borderRadius: 8, backgroundColor: colors.menuField, paddingLeft: 10, paddingRight: 10},
  // A Mac draws a field's text from its top: no taller than its line, the text is in the middle of the box.
  searchInput: {flex: 1, minWidth: 0, fontSize: 14.5, color: colors.text, height: macos ? 18 : 22, paddingVertical: 0, paddingHorizontal: 0, backgroundColor: 'transparent', borderWidth: 0},
  dot: {width: 8, height: 8, borderRadius: 4},
}));
