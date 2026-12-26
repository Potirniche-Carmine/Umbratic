import React, {memo, useCallback, useEffect, useMemo, useRef, useState} from 'react';
import {Pressable, StyleSheet, Text, View} from 'react-native';
import {dot, since} from './attention';
import {useNow} from './Chat';
import {Button, Hoverable} from './controls';
import {ConfirmDialog, PromptDialog} from './Dialog';
import {pastModelChats} from './dms';
import {FadingScroll} from './FadingScroll';
import {cursorStyle, hoverProps, noFocusRing, pressedAt, secondaryProps, useHoverCursor} from './host';
import {Icon} from './Icon';
import {isControlClick, measure, MenuRow, MenuRule, pointed, Popover, rowMenu, type Rect} from './Menu';
import {lastAt} from './projects';
import type {Channel, Seat} from './protocol';
import {StatusDot} from './Sidebar';
import {themed, useTheme} from './theme';
import {PanelHeaderButton} from './ThreadsPanel';

const MENU_WIDTH = 190;

type OpenMenu = {chat: Channel; anchor: Rect};
type Asking = {kind: 'rename'; chat: Channel} | {kind: 'delete'; chat: Channel};

/**
 * Every direct chat with a model in the current project, newest first, with New chat at the top and archived chats
 * folded away at the foot. A chat's menu renames, archives/unarchives, or deletes it.
 */
export const PastChats = memo(function PastChats({
  chat, channels, paused = false, onOpen, onNewChat, onClose, onRename, onArchive, onDelete, onMenu,
}: {
  chat: Channel & {model: Seat};
  channels: Channel[];
  paused?: boolean;
  onOpen: (id: string) => void;
  onNewChat: () => void;
  onClose: () => void;
  /** Absent for another computer's chats when read-only. */
  onRename?: (id: string, name: string) => void;
  onArchive?: (ids: string[], archived: boolean) => void;
  onDelete?: (ids: string[]) => void;
  /** Told when a menu or dialog of the panel opens and closes. */
  onMenu: (open: boolean) => void;
}) {
  const {colors} = useTheme(); const styles = useStyles();
  const now = useNow(!paused);
  const {active, archived} = useMemo(
    () => pastModelChats(channels, chat.model, chat.projectId),
    [channels, chat.model.provider, chat.model.model, chat.projectId],
  );
  const activeList = useMemo(() => {
    if (chat.archived || active.some(item => item.id === chat.id)) return active;
    return [chat, ...active];
  }, [active, chat]);
  const archivedList = useMemo(() => {
    if (!chat.archived || archived.some(item => item.id === chat.id)) return archived;
    return [chat, ...archived];
  }, [archived, chat]);

  const [menu, setMenu] = useState<OpenMenu | null>(null);
  const [asking, setAsking] = useState<Asking | null>(null);
  const [folded, setFolded] = useState(true);
  useEffect(() => { if (chat.archived) setFolded(false); }, [chat.id, chat.archived]);
  useEffect(() => { onMenu(!!menu || !!asking); }, [menu, asking, onMenu]);
  useEffect(() => () => onMenu(false), [onMenu]);

  const openChatMenu = useCallback((item: Channel, anchor: Rect) => setMenu({chat: item, anchor}), []);
  const editable = !!(onRename || onArchive || onDelete);
  const run = (action: () => void) => () => { setMenu(null); action(); };

  const row = (item: Channel) => (
    <ChatRow
      key={item.id}
      item={item}
      current={item.id === chat.id}
      now={now}
      paused={paused}
      menuOpen={menu?.chat.id === item.id}
      onOpen={onOpen}
      onMenu={editable ? openChatMenu : undefined}
    />
  );

  return <>
    <View style={styles.top}>
      <Text selectable={false} numberOfLines={1} style={styles.title}>Chats</Text>
      <PanelHeaderButton icon="close" label="Hide chats" onPress={onClose} />
    </View>
    <View style={styles.newChat}><Button label="New chat" icon="plus" onPress={onNewChat} style={styles.newButton} /></View>
    <FadingScroll surface={colors.panel} onward="page" label="Scroll down" contentContainerStyle={styles.content}>
      {activeList.map(row)}
      {archivedList.length ? <View>
        <Hoverable accessibilityRole="button" accessibilityLabel={`Archived, ${archivedList.length}`} accessibilityState={{expanded: !folded}}
          onPress={() => setFolded(value => !value)} style={() => styles.fold}>
          {({hovered}) => <>
            <Icon name={folded ? 'chevronRight' : 'chevronDown'} color={hovered ? colors.text : colors.secondary} size={14} />
            <Text selectable={false} numberOfLines={1} style={[styles.groupTitle, hovered && {color: colors.text}]}>Archived</Text>
            <Text selectable={false} style={styles.count}>{archivedList.length}</Text>
          </>}
        </Hoverable>
        {folded ? null : archivedList.map(row)}
      </View> : null}
    </FadingScroll>
    {menu ? <Popover anchor={rowMenu(menu.anchor, MENU_WIDTH)} width={MENU_WIDTH} offset={0}
      label={`Options for ${menu.chat.name}`} onClose={() => setMenu(null)} style={styles.menu}>
      {menu.chat.archived ? <>
        {onArchive ? <MenuRow label="Unarchive" icon="unarchive" onPress={run(() => onArchive([menu.chat.id], false))} /> : null}
        {onArchive && onDelete ? <MenuRule /> : null}
        {onDelete ? <MenuRow label="Delete…" icon="trash" danger onPress={run(() => setAsking({kind: 'delete', chat: menu.chat}))} /> : null}
      </> : <>
        {onRename ? <MenuRow label="Rename…" icon="pencil" onPress={run(() => setAsking({kind: 'rename', chat: menu.chat}))} /> : null}
        {onArchive ? <MenuRow label="Archive" icon="archive" onPress={run(() => onArchive([menu.chat.id], true))} /> : null}
        {onDelete && (onRename || onArchive) ? <MenuRule /> : null}
        {onDelete ? <MenuRow label="Delete…" icon="trash" danger onPress={run(() => setAsking({kind: 'delete', chat: menu.chat}))} /> : null}
      </>}
    </Popover> : null}
    {asking?.kind === 'rename' && onRename ? <PromptDialog title="Rename chat" initial={asking.chat.name} confirm="Rename" onClose={() => setAsking(null)}
      onSubmit={name => onRename(asking.chat.id, name)} /> : null}
    {asking?.kind === 'delete' && onDelete ? <ConfirmDialog confirm="Delete" onClose={() => setAsking(null)}
      title={`Delete ${asking.chat.name}?`}
      body={asking.chat.working
        ? 'It stops working, and its messages go with it. Nothing in its folder is touched.'
        : 'Its messages go with it. Nothing in its folder is touched.'}
      onConfirm={() => onDelete([asking.chat.id])} /> : null}
  </>;
});

/** The ⋯ button on a hovered or menu-open row. */
function MoreButton({label, shown, open, onPress}: {label: string; shown: boolean; open: boolean; onPress: () => void}) {
  const {colors} = useTheme(); const styles = useStyles();
  const [over, setOver] = useState(false);
  useHoverCursor('pointer', over);
  return <View style={[styles.more, !shown && styles.hidden]} pointerEvents={shown ? 'auto' : 'none'}>
    <Pressable {...noFocusRing} accessibilityRole="button" accessibilityLabel={`Options for ${label}`} accessibilityState={{expanded: open}}
      onPress={onPress} onHoverIn={() => setOver(true)} onHoverOut={() => setOver(false)}
      style={({pressed}) => [styles.moreButton, (over || open) && {backgroundColor: colors.fill}, pressed && {opacity: 0.7}]}>
      <Icon name="more" color={over || open ? colors.text : colors.secondary} size={16} />
    </Pressable>
  </View>;
}

/** A chat row: its name, a worktree badge, its dot, and relative age (replaced by ⋯ on hover). */
const ChatRow = memo(function ChatRow({item, current, now, paused, menuOpen, onOpen, onMenu}: {
  item: Channel; current: boolean; now: number; paused?: boolean; menuOpen: boolean;
  onOpen: (id: string) => void; onMenu?: (item: Channel, anchor: Rect) => void;
}) {
  const {colors} = useTheme(); const styles = useStyles();
  const ref = useRef<View>(null);
  const [hovered, setHovered] = useState(false);
  const hover = useMemo(() => hoverProps(setHovered), []);
  const menu = () => { if (onMenu) measure(ref).then(anchor => onMenu(item, anchor)); };
  const menuAt = onMenu ? (at: {x: number; y: number} | null) => { (at ? pointed(at) : measure(ref)).then(anchor => onMenu(item, anchor)); } : undefined;
  const shown = !!onMenu && (hovered || menuOpen);
  const state = item.archived ? null : dot(item);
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

const useStyles = themed(colors => StyleSheet.create({
  top: {height: 52, flexDirection: 'row', alignItems: 'center', justifyContent: 'space-between', paddingLeft: 14, paddingRight: 10,
    borderBottomWidth: StyleSheet.hairlineWidth, borderColor: colors.hairline, gap: 6},
  title: {fontSize: 14, fontWeight: '600', color: colors.text, flexShrink: 1},
  newChat: {paddingHorizontal: 14, paddingTop: 12},
  newButton: {alignSelf: 'stretch', justifyContent: 'center'},
  content: {paddingLeft: 10, paddingRight: 14, paddingTop: 10, paddingBottom: 24, gap: 1},
  groupTitle: {fontSize: 12.5, fontWeight: '600', color: colors.muted, flexShrink: 1},
  fold: {flexDirection: 'row', alignItems: 'center', gap: 6, paddingHorizontal: 8, paddingTop: 16, paddingBottom: 4, alignSelf: 'flex-start'},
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
