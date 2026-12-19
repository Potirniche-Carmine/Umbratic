import React, {memo, useCallback, useEffect, useMemo, useRef, useState} from 'react';
import {Pressable, StyleSheet, Text, View, type ViewStyle} from 'react-native';
import {dot, since} from './attention';
import {Button, Hoverable} from './controls';
import {ConfirmDialog, PromptDialog} from './Dialog';
import {lastAt, pastChats, type ChatGroup} from './dms';
import {FadingScroll} from './FadingScroll';
import {cursorStyle, hoverProps, noFocusRing, pressedAt, secondaryProps, useHoverCursor} from './host';
import {Icon} from './Icon';
import {isControlClick, measure, MenuRow, MenuRule, pointed, Popover, rowMenu, type Rect} from './Menu';
import type {Channel, Seat} from './protocol';
import {StatusDot} from './Sidebar';
import {themed, useTheme} from './theme';
import {PanelHeaderButton} from './ThreadsPanel';

const NONE: Channel[] = [];
const MENU_WIDTH = 190;

/** The chats last loaded for each `provider/model`, shown at once when that model is opened again. */
const lastLoaded = new Map<string, Channel[]>();
/** Chats deleted from here: never shown again, even by a list asked for before the engine had removed them all. */
const deleted = new Set<string>();

type OpenMenu = {kind: 'chat'; chat: Channel; anchor: Rect} | {kind: 'folder'; group: ChatGroup; anchor: Rect};
type Asking = {kind: 'rename'; chat: Channel} | {kind: 'delete'; chats: Channel[]};

/**
 * Every chat with a DM's model, by folder, newest first, with New chat at the top and the archived ones folded away
 * at the foot. A chat's menu renames, archives or deletes it; a folder's archives or deletes all its chats. The
 * engine is asked again whenever a chat changes; what is done here shows at once.
 */
export const PastChats = memo(function PastChats({chat, load, listen, paused = false, onOpen, onNewChat, onClose, onRename, onArchive, onDelete, onMenu}: {
  chat: Channel;
  load: (seat: Pick<Seat, 'provider' | 'model'>) => Promise<Channel[]>;
  listen: (heard: (channel?: Channel) => void) => () => void;
  paused?: boolean;
  onOpen: (id: string) => void; onNewChat: () => void; onClose: () => void;
  /** All three absent for another computer's chats, which are only listed and opened. */
  onRename?: (id: string, name: string) => void;
  onArchive?: (ids: string[], archived: boolean) => void;
  /** Deletes the chats, the open one too. */
  onDelete?: (ids: string[]) => void;
  /** Told when a menu or a dialog of the panel opens and closes. */
  onMenu: (open: boolean) => void;
}) {
  const {colors} = useTheme(); const styles = useStyles();
  const provider = chat.model?.provider;
  const model = chat.model?.model;
  const key = provider && model ? `${provider}/${model}` : '';
  // The list with the model it was loaded for: another model's list is never shown, not even until this one's comes.
  const [loaded, setLoaded] = useState<{key: string; chats: Channel[]} | null>(null);
  const [now, setNow] = useState(() => Date.now());
  // Bumped by each change made here: a list asked for before it is out of date.
  const edits = useRef(0);
  useEffect(() => {
    if (!provider || !model) return;
    const at = `${provider}/${model}`;
    let live = true;
    let timer: ReturnType<typeof setTimeout> | undefined;
    const ask = () => {
      const asked = edits.current;
      load({provider, model}).then(list => {
        if (asked !== edits.current) return;
        lastLoaded.set(at, list);
        if (live) {
          setLoaded({key: at, chats: list});
          const ts = Date.now();
          setNow(prev => (ts - prev >= 60_000 ? ts : prev));
        }
      }, () => undefined);
    };
    ask();
    // Several changes in a row ask once; skip channel updates belonging to other models or channels.
    const off = listen(changed => {
      if (changed && (changed.kind !== 'dm' || changed.model?.provider !== provider || changed.model?.model !== model)) return;
      clearTimeout(timer);
      timer = setTimeout(ask, 150);
    });
    return () => { live = false; clearTimeout(timer); off(); };
  }, [provider, model, load, listen]);
  const chats = (loaded?.key === key ? loaded.chats : lastLoaded.get(key)) ?? NONE;
  const listed = useMemo(() => {
    const all = chats.some(item => item.id === chat.id) ? chats : [chat, ...chats];
    return all.some(item => deleted.has(item.id)) ? all.filter(item => !deleted.has(item.id)) : all;
  }, [chats, chat]);
  const {groups, archived} = useMemo(() => pastChats(listed), [listed]);

  /** Shows a change at once, until the engine's list has it. */
  const edit = (change: (list: Channel[]) => Channel[]) => {
    if (!key) return;
    edits.current += 1;
    const next = change(listed);
    lastLoaded.set(key, next);
    setLoaded({key, chats: next});
  };
  const archive = (ids: string[], value: boolean) => {
    edit(list => list.map(item => (ids.includes(item.id) ? {...item, archived: value} : item)));
    onArchive?.(ids, value);
  };
  const remove = (ids: string[]) => {
    ids.forEach(id => deleted.add(id));
    edit(list => list.filter(item => !deleted.has(item.id)));
    onDelete?.(ids);
  };
  const rename = (id: string, name: string) => {
    edit(list => list.map(item => (item.id === id ? {...item, name} : item)));
    onRename?.(id, name);
  };

  const [menu, setMenu] = useState<OpenMenu | null>(null);
  const [asking, setAsking] = useState<Asking | null>(null);
  const [folded, setFolded] = useState(true);
  // The open chat, archived, shows among the archived.
  const openArchived = !!listed.find(item => item.id === chat.id)?.archived;
  useEffect(() => { if (openArchived) setFolded(false); }, [chat.id, openArchived]);
  useEffect(() => { onMenu(!!menu || !!asking); }, [menu, asking, onMenu]);
  useEffect(() => () => onMenu(false), [onMenu]);
  const openChatMenu = useCallback((item: Channel, anchor: Rect) => setMenu({kind: 'chat', chat: item, anchor}), []);
  const editable = !!(onRename && onArchive && onDelete);
  const run = (action: () => void) => () => { setMenu(null); action(); };

  const row = (item: Channel) => <ChatRow key={item.id} item={item} current={item.id === chat.id} now={now} paused={paused} menuOpen={menu?.kind === 'chat' && menu.chat.id === item.id}
    onOpen={onOpen} onMenu={editable ? openChatMenu : undefined} />;

  return <>
    <View style={styles.top}>
      <Text selectable={false} numberOfLines={1} style={styles.title}>Chats</Text>
      <PanelHeaderButton icon="close" label="Hide chats" onPress={onClose} />
    </View>
    <View style={styles.newChat}><Button label="New chat" icon="plus" onPress={onNewChat} style={styles.newButton} /></View>
    <FadingScroll surface={colors.panel} onward="page" label="Scroll down" contentContainerStyle={styles.content}>
      {groups.map(group => <View key={group.folder ?? ''}>
        <FolderHeading group={group} menuOpen={menu?.kind === 'folder' && menu.group.folder === group.folder}
          onMenu={editable ? anchor => setMenu({kind: 'folder', group, anchor}) : undefined} />
        {group.chats.map(row)}
      </View>)}
      {archived.length ? <View>
        <Hoverable accessibilityRole="button" accessibilityLabel={`Archived, ${archived.length}`} accessibilityState={{expanded: !folded}}
          onPress={() => setFolded(value => !value)} style={() => styles.fold}>
          {({hovered}) => <>
            <Icon name={folded ? 'chevronRight' : 'chevronDown'} color={hovered ? colors.text : colors.secondary} size={14} />
            <Text selectable={false} numberOfLines={1} style={[styles.groupTitle, hovered && {color: colors.text}]}>Archived</Text>
            <Text selectable={false} style={styles.count}>{archived.length}</Text>
          </>}
        </Hoverable>
        {folded ? null : archived.map(row)}
      </View> : null}
    </FadingScroll>
    {menu ? <Popover anchor={rowMenu(menu.anchor, MENU_WIDTH)}
      width={MENU_WIDTH} offset={0} label={`Options for ${menu.kind === 'chat' ? menu.chat.name : menu.group.name}`} onClose={() => setMenu(null)} style={styles.menu}>
      {menu.kind === 'folder' ? <>
        <MenuRow label="Archive all" icon="archive" onPress={run(() => archive(menu.group.chats.map(item => item.id), true))} />
        <MenuRule />
        <MenuRow label="Delete all…" icon="trash" danger onPress={run(() => setAsking({kind: 'delete', chats: menu.group.chats}))} />
      </> : menu.chat.archived ? <>
        <MenuRow label="Unarchive" icon="unarchive" onPress={run(() => archive([menu.chat.id], false))} />
        <MenuRule />
        <MenuRow label="Delete…" icon="trash" danger onPress={run(() => setAsking({kind: 'delete', chats: [menu.chat]}))} />
      </> : <>
        <MenuRow label="Rename…" icon="pencil" onPress={run(() => setAsking({kind: 'rename', chat: menu.chat}))} />
        <MenuRow label="Archive" icon="archive" onPress={run(() => archive([menu.chat.id], true))} />
        <MenuRule />
        <MenuRow label="Delete…" icon="trash" danger onPress={run(() => setAsking({kind: 'delete', chats: [menu.chat]}))} />
      </>}
    </Popover> : null}
    {asking?.kind === 'rename' ? <PromptDialog title="Rename chat" initial={asking.chat.name} confirm="Rename" onClose={() => setAsking(null)}
      onSubmit={name => rename(asking.chat.id, name)} /> : null}
    {asking?.kind === 'delete' ? <ConfirmDialog confirm="Delete" onClose={() => setAsking(null)}
      title={asking.chats.length === 1 ? `Delete ${asking.chats[0].name}?` : `Delete ${asking.chats.length} chats?`}
      body={deleteWords(asking.chats)} onConfirm={() => remove(asking.chats.map(item => item.id))} /> : null}
  </>;
});

/** What deleting chats takes with it: a chat at work stops first. */
function deleteWords(chats: Channel[]): string {
  const one = chats.length === 1;
  const stops = chats.some(item => item.working) ? (one ? 'It stops working, and its' : 'Those at work stop, and their') : one ? 'Its' : 'Their';
  return `${stops} messages go with ${one ? 'it' : 'them'}. Nothing in ${one ? 'its' : 'the'} folder is touched.`;
}

/** The ⋯ at the right of a row while the pointer is on it or its menu is open. */
function MoreButton({label, shown, open, onPress, style}: {label: string; shown: boolean; open: boolean; onPress: () => void; style?: ViewStyle}) {
  const {colors} = useTheme(); const styles = useStyles();
  const [over, setOver] = useState(false);
  useHoverCursor('pointer', over);
  return <View style={[styles.more, style, !shown && styles.hidden]} pointerEvents={shown ? 'auto' : 'none'}>
    <Pressable {...noFocusRing} accessibilityRole="button" accessibilityLabel={`Options for ${label}`} accessibilityState={{expanded: open}}
      onPress={onPress} onHoverIn={() => setOver(true)} onHoverOut={() => setOver(false)}
      style={({pressed}) => [styles.moreButton, (over || open) && {backgroundColor: colors.fill}, pressed && {opacity: 0.7}]}>
      <Icon name="more" color={over || open ? colors.text : colors.secondary} size={16} />
    </Pressable>
  </View>;
}

/** A chat: its name, a worktree's mark, its dot, and how long ago it was last at, or ⋯ for its menu. */
const ChatRow = memo(function ChatRow({item, current, now, paused, menuOpen, onOpen, onMenu}: {
  item: Channel; current: boolean; now: number; paused?: boolean; menuOpen: boolean;
  onOpen: (id: string) => void; onMenu?: (item: Channel, anchor: Rect) => void;
}) {
  const {colors} = useTheme(); const styles = useStyles();
  const ref = useRef<View>(null);
  const [hovered, setHovered] = useState(false);
  const hover = useMemo(() => hoverProps(setHovered), []);
  const menu = () => { if (onMenu) measure(ref).then(anchor => onMenu(item, anchor)); };
  // A secondary click opens the menu where the pointer is; ⋯ opens it under the row.
  const menuAt = onMenu ? (at: {x: number; y: number} | null) => { (at ? pointed(at) : measure(ref)).then(anchor => onMenu(item, anchor)); } : undefined;
  const shown = !!onMenu && (hovered || menuOpen);
  const state = dot(item);
  return <View ref={ref} collapsable={false} {...hover}>
    <Pressable {...noFocusRing} accessibilityRole="button" accessibilityLabel={item.name} accessibilityState={{selected: current}}
      onPress={event => { if (menuAt && isControlClick(event)) menuAt(pressedAt(event)); else if (!current) onOpen(item.id); }} {...secondaryProps(menuAt)}
      style={({pressed}) => [styles.row, cursorStyle('pointer'), current ? {backgroundColor: colors.menuSelected} : hovered && {backgroundColor: colors.fill},
        pressed && {opacity: 0.75}]}>
      <Text selectable={false} numberOfLines={1} style={[styles.name, current && styles.nameCurrent]}>{item.name}</Text>
      {item.worktree ? <Text selectable={false} style={styles.mark}>Worktree</Text> : null}
      {state ? <StatusDot state={state} size={7} paused={paused} /> : null}
      <Text selectable={false} style={[styles.time, shown && styles.hidden]}>{since(lastAt(item), now)}</Text>
    </Pressable>
    {onMenu ? <MoreButton label={item.name} shown={shown} open={menuOpen} onPress={menu} /> : null}
  </View>;
});

/** A folder's heading, with ⋯ for the menu of all its chats. */
function FolderHeading({group, menuOpen, onMenu}: {group: ChatGroup; menuOpen: boolean; onMenu?: (anchor: Rect) => void}) {
  const {colors} = useTheme(); const styles = useStyles();
  const ref = useRef<View>(null);
  const [hovered, setHovered] = useState(false);
  const hover = useMemo(() => hoverProps(setHovered), []);
  const menu = () => { if (onMenu) measure(ref).then(onMenu); };
  const menuAt = onMenu ? (at: {x: number; y: number} | null) => { (at ? pointed(at) : measure(ref)).then(onMenu); } : undefined;
  return <View ref={ref} collapsable={false} {...hover} {...secondaryProps(menuAt)} style={styles.group}>
    <Icon name="folder" color={colors.secondary} size={16} />
    <Text selectable={false} numberOfLines={1} style={styles.groupTitle}>{group.name}</Text>
    {onMenu ? <MoreButton label={group.name} shown={hovered || menuOpen} open={menuOpen} onPress={menu} style={styles.groupMore} /> : null}
  </View>;
}

const useStyles = themed(colors => StyleSheet.create({
  top: {height: 52, flexDirection: 'row', alignItems: 'center', justifyContent: 'space-between', paddingLeft: 14, paddingRight: 10,
    borderBottomWidth: StyleSheet.hairlineWidth, borderColor: colors.hairline, gap: 6},
  title: {fontSize: 14, fontWeight: '600', color: colors.text, flexShrink: 1},
  newChat: {paddingHorizontal: 14, paddingTop: 12},
  newButton: {alignSelf: 'stretch', justifyContent: 'center'},
  content: {paddingLeft: 10, paddingRight: 14, paddingTop: 4, paddingBottom: 24},
  group: {flexDirection: 'row', alignItems: 'center', gap: 7, paddingLeft: 8, paddingRight: 32, paddingTop: 14, paddingBottom: 4},
  groupMore: {bottom: 1},
  groupTitle: {fontSize: 12.5, fontWeight: '600', color: colors.muted, flexShrink: 1},
  fold: {flexDirection: 'row', alignItems: 'center', gap: 6, paddingHorizontal: 8, paddingTop: 18, paddingBottom: 4, alignSelf: 'flex-start'},
  count: {fontSize: 12, color: colors.faint, fontVariant: ['tabular-nums']},
  row: {height: 32, flexDirection: 'row', alignItems: 'center', gap: 8, paddingHorizontal: 8, borderRadius: 7},
  name: {flex: 1, minWidth: 0, fontSize: 13, color: colors.secondary},
  nameCurrent: {color: colors.text},
  mark: {fontSize: 10.5, fontWeight: '500', color: colors.tagText, backgroundColor: colors.tag, borderRadius: 4, paddingHorizontal: 5, paddingVertical: 1, overflow: 'hidden'},
  time: {fontSize: 11.5, color: colors.faint, fontVariant: ['tabular-nums']},
  hidden: {opacity: 0},
  more: {position: 'absolute', right: 4, bottom: 5},
  moreButton: {width: 24, height: 22, borderRadius: 5, alignItems: 'center', justifyContent: 'center'},
  menu: {paddingVertical: 6},
}));
