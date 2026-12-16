import React, {useCallback, useEffect, useMemo, useRef, useState} from 'react';
import {ScrollView, StyleSheet, Text, TextInput, View} from 'react-native';
import {Avatar} from './Avatar';
import {dot, jumpList, outstanding} from './attention';
import {Hoverable} from './controls';
import {folderName} from './dms';
import {hasDraft} from './drafts';
import {pressEscape, useEscape} from './escape';
import {desktop, keyProps, macos, noFocusRing, pressedKey, useCursorOver, windows, type KeyInfo} from './host';
import {Icon} from './Icon';
import {Backdrop} from './Menu';
import {Appear, FadeBackdrop, SPRING} from './motion';
import {Portal} from './Portal';
import type {Channel, Provider} from './protocol';
import {describe, StatusDot} from './Sidebar';
import {agentModelName} from './team';
import {themed, useTheme} from './theme';

const ROW = 38;
const GAP = 2;
const LIST = 340;
const JUMP_KEYS = ['ArrowDown', 'ArrowUp', 'Enter', 'Escape'] as const;

type JumpProps = {channels: Channel[]; providers: Provider[]; onOpen: (id: string) => void; onClose: () => void};

function JumpBody({channels, providers, onOpen, onClose}: JumpProps) {
  const {colors} = useTheme(); const styles = useStyles();
  useEscape(onClose);
  const [query, setQuery] = useState('');
  const [index, setIndex] = useState(0);
  const shown = useMemo(() => {
    const model = (channel: Channel) => (channel.model ? agentModelName({...channel.model, name: channel.model.provider}, providers) : '');
    return jumpList(channels, query, model).map(item => {
      const m = model(item);
      const f = item.folder ? folderName(item.folder) : '';
      const place = m && f ? `${m} · ${f}` : (m || f);
      return {item, place, state: dot(item)};
    });
  }, [channels, query, providers]);
  const at = Math.min(index, Math.max(0, shown.length - 1));
  const list = useRef<ScrollView>(null);
  const offset = useRef(0);
  // The row the arrows reach stays in sight.
  useEffect(() => {
    const top = at * (ROW + GAP);
    if (top < offset.current) list.current?.scrollTo({y: top, animated: false});
    else if (top + ROW > offset.current + LIST) list.current?.scrollTo({y: top + ROW - LIST, animated: false});
  }, [at]);
  const pick = useCallback((id: string) => { onClose(); onOpen(id); }, [onClose, onOpen]);
  const onKey = ({key}: KeyInfo): boolean => {
    if (key === 'Escape') return pressEscape();
    if (!shown.length) return false;
    if (key === 'ArrowDown' || key === 'ArrowUp') {
      const step = key === 'ArrowDown' ? 1 : -1;
      setIndex((at + step + shown.length) % shown.length);
      return true;
    }
    if (key === 'Enter') { pick(shown[at].item.id); return true; }
    return false;
  };
  const onKeyRef = useRef(onKey);
  onKeyRef.current = onKey;
  const desktopKeys = useMemo(() => (desktop ? keyProps([...JUMP_KEYS], info => onKeyRef.current(info)) : {}), []);
  const field = useCursorOver('field');

  return <>
    <FadeBackdrop style={StyleSheet.absoluteFill}>
      <Backdrop label="Close dialog" onPress={onClose} style={styles.backdrop} />
    </FadeBackdrop>
    <View style={styles.place} pointerEvents="box-none">
      <Appear origin="top" from={0.97} response={SPRING.modal} accessibilityLabel="Jump to a channel" accessibilityViewIsModal style={styles.sheet}>
        <View {...field} style={styles.search}>
          <Icon name="search" color={colors.secondary} size={16} />
          <TextInput autoFocus {...noFocusRing} spellCheck={false} value={query} onChangeText={text => { setQuery(text); setIndex(0); }}
            placeholder="Jump to a channel or DM…" placeholderTextColor={colors.placeholder} selectionColor={windows ? undefined : colors.selection}
            accessibilityLabel="Jump to a channel" style={styles.input}
            onSubmitEditing={() => { if (shown[at]) pick(shown[at].item.id); }}
            onKeyPress={event => { if (!desktop && onKeyRef.current(pressedKey(event))) event.preventDefault(); }} {...desktopKeys} />
        </View>
        <ScrollView ref={list} {...noFocusRing} style={styles.list} contentContainerStyle={styles.rows} keyboardShouldPersistTaps="handled"
          scrollEventThrottle={16} onScroll={event => { offset.current = event.nativeEvent.contentOffset.y; }}>
          {shown.map(({item, place, state}, row) => (
            <Hoverable key={item.id} accessibilityRole="button" accessibilityLabel={`${describe(item, hasDraft(item.id))}${place ? `, ${place}` : ''}`}
              onPress={() => pick(item.id)}
              style={({hovered, pressed}) => [styles.row, hovered && {backgroundColor: colors.fill}, row === at && {backgroundColor: colors.menuSelected}, pressed && {opacity: 0.85}]}>
              {item.model ? <Avatar provider={item.model.provider} size={22} />
                : <View style={styles.tile}><Icon name="hash" color={colors.secondary} size={13} /></View>}
              <View style={styles.nameWrap}>
                <Text selectable={false} numberOfLines={1} style={[styles.name, outstanding(item) && styles.bold]}>{item.name}</Text>
              </View>
              <Text selectable={false} numberOfLines={1} style={styles.folder}>{place}</Text>
              <View style={styles.dot}>{state ? <StatusDot state={state} /> : null}</View>
            </Hoverable>
          ))}
          {!shown.length ? <Text selectable={false} style={styles.none}>Nothing matches.</Text> : null}
        </ScrollView>
      </Appear>
    </View>
  </>;
}

/** ⌘K: every channel and DM chat with its dot, found by typing a part of a name and opened with Enter or a click. */
export function Jump(props: JumpProps) {
  return <Portal><JumpBody {...props} /></Portal>;
}

const useStyles = themed(colors => StyleSheet.create({
  backdrop: {backgroundColor: colors.backdrop},
  place: {...StyleSheet.absoluteFillObject, alignItems: 'center', paddingTop: 90, paddingHorizontal: 24},
  sheet: {width: 540, maxWidth: '100%', backgroundColor: colors.menu, borderWidth: 1, borderColor: colors.menuBorder, borderRadius: 14, padding: 10,
    shadowColor: colors.shadow, shadowOpacity: 0.18, shadowRadius: 30, shadowOffset: {width: 0, height: 10}},
  search: {flexDirection: 'row', alignItems: 'center', gap: 8, height: 40, paddingHorizontal: 12, borderRadius: 9, backgroundColor: colors.menuField},
  // A Mac draws a field's text from its top: no taller than its line, the text is in the middle of the box.
  input: {flex: 1, minWidth: 0, fontSize: 15, color: colors.text, height: macos ? 19 : 24, paddingVertical: 0, paddingHorizontal: 0, backgroundColor: 'transparent', borderWidth: 0},
  list: {maxHeight: LIST, marginTop: 8},
  rows: {gap: GAP},
  row: {height: ROW, flexDirection: 'row', alignItems: 'center', gap: 10, paddingHorizontal: 12, borderRadius: 7},
  tile: {width: 22, height: 22, borderRadius: 11, alignItems: 'center', justifyContent: 'center', backgroundColor: colors.fill},
  nameWrap: {flex: 1, minWidth: 0, flexDirection: 'row', alignItems: 'center'},
  name: {flexShrink: 1, minWidth: 0, fontSize: 14, color: colors.text},
  bold: {fontWeight: '600'},
  folder: {flexShrink: 0, maxWidth: 180, fontSize: 12.5, color: colors.muted},
  dot: {width: 16, alignItems: 'center', justifyContent: 'center'},
  none: {padding: 14, fontSize: 13.5, color: colors.muted},
}));
