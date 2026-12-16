import React, {memo, useEffect, useMemo, useState} from 'react';
import {StyleSheet, Text, View} from 'react-native';
import {dot, since} from './attention';
import {Button, Hoverable} from './controls';
import {chatGroups, lastAt} from './dms';
import {FadingScroll} from './FadingScroll';
import {Icon} from './Icon';
import type {Channel, Seat} from './protocol';
import {StatusDot} from './Sidebar';
import {themed, useTheme} from './theme';
import {PanelHeaderButton} from './ThreadsPanel';

const NONE: Channel[] = [];

/** The chats last loaded for each `provider/model`, shown at once when that model is opened again. */
const lastLoaded = new Map<string, Channel[]>();

/**
 * Every chat with a DM's model, by folder, newest first, with New chat at the top. The engine is asked again whenever
 * a chat changes.
 */
export const PastChats = memo(function PastChats({chat, load, listen, onOpen, onNewChat, onClose}: {
  chat: Channel;
  load: (seat: Pick<Seat, 'provider' | 'model'>) => Promise<Channel[]>;
  listen: (heard: () => void) => () => void;
  onOpen: (id: string) => void; onNewChat: () => void; onClose: () => void;
}) {
  const {colors} = useTheme(); const styles = useStyles();
  const provider = chat.model?.provider;
  const model = chat.model?.model;
  const key = provider && model ? `${provider}/${model}` : '';
  // The list with the model it was loaded for: another model's list is never shown, not even until this one's comes.
  const [loaded, setLoaded] = useState<{key: string; chats: Channel[]} | null>(null);
  const [now, setNow] = useState(() => Date.now());
  useEffect(() => {
    if (!provider || !model) return;
    const at = `${provider}/${model}`;
    let live = true;
    let timer: ReturnType<typeof setTimeout> | undefined;
    const ask = () => load({provider, model}).then(list => {
      lastLoaded.set(at, list);
      if (live) { setLoaded({key: at, chats: list}); setNow(Date.now()); }
    }, () => undefined);
    ask();
    // Several changes in a row ask once.
    const off = listen(() => { clearTimeout(timer); timer = setTimeout(ask, 150); });
    return () => { live = false; clearTimeout(timer); off(); };
  }, [provider, model, load, listen]);
  const chats = (loaded?.key === key ? loaded.chats : lastLoaded.get(key)) ?? NONE;
  const groups = useMemo(() => chatGroups(chats.some(item => item.id === chat.id) ? chats : [chat, ...chats]), [chats, chat]);

  return <>
    <View style={styles.top}>
      <Text selectable={false} numberOfLines={1} style={styles.title}>Chats</Text>
      <PanelHeaderButton icon="close" label="Hide chats" onPress={onClose} />
    </View>
    <View style={styles.newChat}><Button label="New chat" icon="plus" onPress={onNewChat} style={styles.newButton} /></View>
    <FadingScroll surface={colors.panel} onward="page" label="Scroll down" contentContainerStyle={styles.content}>
      {groups.map(group => <View key={group.folder ?? ''}>
        <View style={styles.group}>
          <Icon name="folder" color={colors.secondary} size={16} />
          <Text selectable={false} numberOfLines={1} style={styles.groupTitle}>{group.name}</Text>
        </View>
        {group.chats.map(item => {
          const current = item.id === chat.id;
          const state = dot(item);
          return <Hoverable key={item.id} accessibilityRole="button" accessibilityLabel={item.name} accessibilityState={{selected: current}}
            onPress={() => { if (!current) onOpen(item.id); }}
            style={({hovered, pressed}) => [styles.row, current ? {backgroundColor: colors.menuSelected} : hovered && {backgroundColor: colors.fill}, pressed && {opacity: 0.75}]}>
            <Text selectable={false} numberOfLines={1} style={[styles.name, current && styles.nameCurrent]}>{item.name}</Text>
            {item.worktree ? <Text selectable={false} style={styles.mark}>Worktree</Text> : null}
            {state ? <StatusDot state={state} size={7} /> : null}
            <Text selectable={false} style={styles.time}>{since(lastAt(item), now)}</Text>
          </Hoverable>;
        })}
      </View>)}
    </FadingScroll>
  </>;
});

const useStyles = themed(colors => StyleSheet.create({
  top: {height: 52, flexDirection: 'row', alignItems: 'center', justifyContent: 'space-between', paddingLeft: 14, paddingRight: 10,
    borderBottomWidth: StyleSheet.hairlineWidth, borderColor: colors.hairline, gap: 6},
  title: {fontSize: 14, fontWeight: '600', color: colors.text, flexShrink: 1},
  newChat: {paddingHorizontal: 14, paddingTop: 12},
  newButton: {alignSelf: 'stretch', justifyContent: 'center'},
  content: {paddingLeft: 10, paddingRight: 14, paddingTop: 4, paddingBottom: 24},
  group: {flexDirection: 'row', alignItems: 'center', gap: 7, paddingHorizontal: 8, paddingTop: 14, paddingBottom: 4},
  groupTitle: {fontSize: 12.5, fontWeight: '600', color: colors.muted, flexShrink: 1},
  row: {height: 32, flexDirection: 'row', alignItems: 'center', gap: 8, paddingHorizontal: 8, borderRadius: 7},
  name: {flex: 1, minWidth: 0, fontSize: 13, color: colors.secondary},
  nameCurrent: {color: colors.text},
  mark: {fontSize: 10.5, fontWeight: '500', color: colors.tagText, backgroundColor: colors.tag, borderRadius: 4, paddingHorizontal: 5, paddingVertical: 1, overflow: 'hidden'},
  time: {fontSize: 11.5, color: colors.faint, fontVariant: ['tabular-nums']},
}));
