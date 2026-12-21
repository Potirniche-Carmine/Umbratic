import React, {memo, useCallback, useEffect, useMemo, useRef, useState, useSyncExternalStore} from 'react';
import {Animated, PanResponder, Pressable, ScrollView, StyleSheet, Text, View, type GestureResponderEvent, type ViewStyle} from 'react-native';
import {Avatar, CircleDot} from './Avatar';
import {dot, outstanding, readable, summary, type Dot} from './attention';
import {Pulse} from './Chat';
import {Hoverable, Tip} from './controls';
import {DragList} from './DragList';
import {chatsWith, modelDots} from './dms';
import {draftsVersion, hasDraft, subscribeDrafts} from './drafts';
import type {EnvironmentPresence} from './environments';
import {cursorStyle, hoverProps, lockDragCursor, noFocusRing, pressedAt, secondaryProps, useHoverCursor} from './host';
import {Icon, type IconName} from './Icon';
import {hasRing, LimitRings} from './LimitRings';
import {isControlClick, measure, MenuRow, MenuRule, pointed, Popover, rowMenu, type Rect} from './Menu';
import type {Channel, Provider, ProviderId, Seat} from './protocol';
import {agentModelName} from './team';
import {themed, useTheme} from './theme';
import type {UpdateNotice} from './updateHost';

const UPDATE = {available: 'Update available', ready: 'Update ready'};

export const SIDEBAR_WIDTH = 240;
export const MIN_SIDEBAR_WIDTH = 200;
export const MAX_SIDEBAR_WIDTH = 400;

const WORDS: Record<Dot, string> = {waiting: 'needs you', unread: 'unread', working: 'working'};

/** The computers the window can show: this one, then each other one paired with, the open one selected. */
export type SidebarEnvironments = {
  /** This computer's row: This Mac, This PC or This computer. */
  here: string;
  list: {id: string; name: string; status?: EnvironmentPresence; disconnected?: boolean; outdated?: boolean}[];
  /** The other computer on screen, or null for this one. */
  open: string | null;
  onOpen: (id: string | null) => void;
  onAdd: () => void;
  onRename: (item: {id: string; name: string}) => void;
  /** Disconnects from it (false) or connects to it again (true). */
  onConnect: (item: {id: string; name: string}, on: boolean) => void;
  onRemove: (item: {id: string; name: string}) => void;
};

/** A channel's dot: yellow, blue, or grey and breathing while its agents work. */
export function StatusDot({state, size = 8, paused = false}: {state: Dot; size?: number; paused?: boolean}) {
  const {colors} = useTheme();
  if (state === 'working') return <Pulse size={size} paused={paused} />;
  return <CircleDot size={size} color={state === 'waiting' ? colors.waiting : colors.unread} />;
}

/** What a list says of a channel to a screen reader: its name, its dot and its draft. */
export function describe(channel: Channel, draft: boolean): string {
  const state = dot(channel);
  return `${channel.name}${state ? `, ${WORDS[state]}` : ''}${draft ? ', draft' : ''}`;
}

/** Re-draws its caller when a channel gains or loses a draft. */
export function useDrafts() {
  useSyncExternalStore(subscribeDrafts, draftsVersion);
}

/** An environment's online/offline dot: green when connected, red when offline, pulsing grey while connecting. */
function PresenceDot({status, paused = false}: {status: EnvironmentPresence; paused?: boolean}) {
  const {colors} = useTheme();
  if (status === 'connecting') return <Pulse size={7} paused={paused} />;
  return <CircleDot size={7} color={status === 'online' ? colors.pass : colors.danger} />;
}

/** One row of the sidebar: an icon or a face, a name in bold while it waits on the person, a draft's pencil, a dot. */
const Row = memo(function Row({label, icon, provider, state, presence, outdated, bold, draft, selected, open, paused, onPress, channelId, onOpenChannel, onOpenMenu, seat, onOpenDm}: {
  label: string; icon?: IconName; provider?: ProviderId; state: Dot | null; presence?: EnvironmentPresence; outdated?: boolean; bold: boolean; draft?: boolean; selected: boolean; open?: boolean; paused?: boolean;
  onPress?: () => void;
  channelId?: string; onOpenChannel?: (id: string) => void; onOpenMenu?: (id: string, anchor: Rect) => void;
  seat?: Seat; onOpenDm?: (seat: Seat) => void;
}) {
  const {colors} = useTheme(); const styles = useStyles();
  const ref = useRef<View>(null);
  const [hovered, setHovered] = useState(false);
  const [overMore, setOverMore] = useState(false);
  const hover = useMemo(() => hoverProps(setHovered), []);
  useHoverCursor('pointer', overMore);
  const hasMenu = !!(channelId && onOpenMenu);
  const menu = useMemo(() => (hasMenu ? () => { measure(ref).then(anchor => onOpenMenu!(channelId!, anchor)); } : undefined), [hasMenu, channelId, onOpenMenu]);
  // A secondary click opens the menu where the pointer is; ⋯ opens it under the row.
  const menuAt = useMemo(() => (hasMenu ? (at: {x: number; y: number} | null) => {
    (at ? pointed(at) : measure(ref)).then(anchor => onOpenMenu!(channelId!, anchor));
  } : undefined), [hasMenu, channelId, onOpenMenu]);
  const handlePress = useCallback((event: GestureResponderEvent) => {
    if (menuAt && isControlClick(event)) menuAt(pressedAt(event));
    else if (onPress) onPress();
    else if (channelId && onOpenChannel) onOpenChannel(channelId);
    else if (seat && onOpenDm) onOpenDm(seat);
  }, [menuAt, onPress, channelId, onOpenChannel, seat, onOpenDm]);
  const menuShown = hasMenu && (hovered || !!open);
  return <View ref={ref} collapsable={false} {...hover}>
    <Pressable {...noFocusRing} accessibilityRole="button" accessibilityLabel={`${label}${state ? `, ${WORDS[state]}` : ''}${presence ? `, ${presence}` : ''}${outdated ? ', update available' : ''}${draft ? ', draft' : ''}`}
      accessibilityState={{selected}} onPress={handlePress} {...secondaryProps(menuAt)}
      style={[styles.row, cursorStyle('pointer'), hovered && {backgroundColor: colors.fill}, selected && {backgroundColor: colors.menuSelected}]}>
      <View style={styles.icon}>
        {provider ? <Avatar provider={provider} size={20} />
          : <Icon name={icon ?? 'hash'} color={selected || bold || hovered ? colors.text : colors.secondary} size={16} />}
      </View>
      <Text selectable={false} numberOfLines={1} style={[styles.name, (hovered || selected || bold) && {color: colors.text}, bold && styles.bold]}>{label}</Text>
      <View style={[styles.status, menuShown && styles.hidden]}>
        {draft ? <Icon name="pencil" color={colors.secondary} size={14} /> : null}
        {outdated ? <CircleDot size={7} color={colors.unread} /> : null}
        {state ? <StatusDot state={state} paused={paused} /> : presence ? <PresenceDot status={presence} paused={paused} /> : null}
      </View>
    </Pressable>
    {menu ? <View style={[styles.more, !menuShown && styles.hidden]} pointerEvents={menuShown ? 'auto' : 'none'}>
      <Pressable {...noFocusRing} accessibilityRole="button" accessibilityLabel={`Options for ${label}`} accessibilityState={{expanded: !!open}}
        onPress={menu} onHoverIn={() => setOverMore(true)} onHoverOut={() => setOverMore(false)}
        style={({pressed}) => [styles.moreButton, (overMore || open) && {backgroundColor: colors.fill}, pressed && {opacity: 0.7}]}>
        <Icon name="more" color={overMore || open ? colors.text : colors.secondary} size={16} />
      </Pressable>
    </View> : null}
  </View>;
});

/** A bare icon button of the sidebar: its icon in the secondary grey at rest, in the text's colour pointed at or on. */
function SideButton({icon, label, size, box, active, onPress}: {
  icon: IconName; label: string; size: number; box: number; active?: boolean; onPress: () => void;
}) {
  const {colors} = useTheme(); const styles = useStyles();
  return <Hoverable press={0.92} accessibilityRole="button" accessibilityLabel={label} accessibilityState={active === undefined ? undefined : {selected: active}}
    hitSlop={4} onPress={onPress}
    style={({hovered, pressed}) => [styles.sideButton, {width: box, height: box}, (hovered || active) && {backgroundColor: colors.fill}, pressed && {opacity: 0.72}]}>
    {({hovered}) => <Icon name={icon} size={size} stroke={1.8} color={hovered || active ? colors.text : colors.secondary} />}
  </Hoverable>;
}

function SectionHeader({title, children}: {title: string; children?: React.ReactNode}) {
  const styles = useStyles();
  return <View style={styles.section}>
    <Text selectable={false} accessibilityRole="header" numberOfLines={1} style={styles.sectionTitle}>{title}</Text>
    {children}
  </View>;
}

/**
 * Down the left of the window: the Board; the channels, with + for a new one, each with its dot and a pencil where a draft
 * waits, Rename, Clear history and Remove in its menu; the models to DM, each opening its latest chat, with a gear that opens their settings; and at the foot a waiting
 * update, the usage rings of the CLIs, the person and Settings. Under the models, Environments: this computer and the others
 * paired with, with + to add one, Rename, Disconnect or Connect, and Remove in each one's menu. Its right edge resizes it between 200 and 400 points, following
 * the pointer as it is dragged; a double-click there puts it back to 240.
 */
export const Sidebar = memo(function Sidebar({channels, dms, currentId, homeOpen, width, providers, userName, newTip, homeTip, settingsTip, settingsOpen, update, onUpdate,
  onResizeEnd, onHome, onOpen, onOpenDm, onCreate, onRename, onMarkRead, onClear, onRemove, onAskLimits, onOpenProvider, onProfile, onSettings, onDmSettings, onMenu, environments, arriving, loading,
  onReorderChannels, onReorderDms}: {
  channels: Channel[]; dms: Seat[]; currentId: string | null; homeOpen: boolean; width: number; providers: Provider[]; userName: string;
  newTip: string; homeTip: string; settingsTip: string; settingsOpen: boolean;
  /** An update that waits, and what opens it in Settings. */
  update?: UpdateNotice; onUpdate?: () => void;
  onResizeEnd: (width: number) => void;
  /** What another computer does not let this one do is absent: New channel, Rename, Clear history, Remove, the rings, the name. */
  onHome: () => void; onOpen: (id: string) => void; onOpenDm: (seat: Seat) => void; onCreate?: () => void;
  onRename?: (channel: Channel) => void; onMarkRead: (channel: Channel) => void; onClear?: (channel: Channel) => void; onRemove?: (channel: Channel) => void;
  onAskLimits?: (id: ProviderId) => void; onOpenProvider: (id: ProviderId) => void; onProfile?: () => void;
  /** Absent where there is no Settings to open: the website's demo. */
  onSettings?: () => void;
  /** Opens Settings › Direct Messages, where the models listed are chosen. Absent with Settings. */
  onDmSettings?: () => void;
  /** Dragging a row among the channels, or among the models, puts them in that order. Absent where it cannot. */
  onReorderChannels?: (ids: string[]) => void; onReorderDms?: (keys: string[]) => void;
  /** Told when a channel's menu opens and closes. */
  onMenu: (open: boolean) => void;
  /** Absent in the website's demo. */
  environments?: SidebarEnvironments;
  /** How the channels and direct messages of a computer just switched to ease in (`Screens`). */
  arriving?: Animated.WithAnimatedObject<ViewStyle>;
  /** True while switching to a remote environment before its first snapshot arrives. */
  loading?: boolean;
}) {
  const {colors} = useTheme(); const styles = useStyles();
  useDrafts();
  const [menu, setMenu] = useState<{channelId: string; anchor: Rect} | null>(null);
  const openChannelMenu = useCallback((channelId: string, anchor: Rect) => setMenu({channelId, anchor}), []);
  const [environmentMenu, setEnvironmentMenu] = useState<{id: string; anchor: Rect} | null>(null);
  const openEnvironmentMenu = useCallback((id: string, anchor: Rect) => setEnvironmentMenu({id, anchor}), []);
  useEffect(() => { onMenu(!!menu || !!environmentMenu); }, [menu, environmentMenu, onMenu]);
  useEffect(() => () => onMenu(false), [onMenu]);

  const clampedWidth = Math.max(MIN_SIDEBAR_WIDTH, Math.min(MAX_SIDEBAR_WIDTH, width));
  // The width it has: the one it was given, and while its edge is dragged the pointer's, at most once a frame. The
  // chat beside it takes the rest as it goes, so what shows while dragging is what there will be on release.
  const [liveWidth, setLiveWidth] = useState(clampedWidth);
  const [resizing, setResizing] = useState(false);
  const liveRef = useRef(liveWidth);
  liveRef.current = liveWidth;
  const resizingRef = useRef(false);
  const startWidth = useRef(clampedWidth);
  const pendingWidth = useRef<number | null>(null);
  const dragRaf = useRef<number | null>(null);
  const clickedAt = useRef(0);
  const onResizeEndRef = useRef(onResizeEnd);
  onResizeEndRef.current = onResizeEnd;

  useEffect(() => {
    if (!resizingRef.current) setLiveWidth(clampedWidth);
  }, [clampedWidth]);

  const [gripHovered, setGripHovered] = useState(false);
  useHoverCursor('col-resize', gripHovered);
  useEffect(() => () => {
    lockDragCursor(null);
    if (dragRaf.current !== null) cancelAnimationFrame(dragRaf.current);
  }, []);

  const grip = useMemo(() => {
    const clamp = (value: number) => Math.round(Math.max(MIN_SIDEBAR_WIDTH, Math.min(MAX_SIDEBAR_WIDTH, value)));
    const flushWidth = () => {
      dragRaf.current = null;
      const target = pendingWidth.current;
      if (target !== null) setLiveWidth(prev => (prev === target ? prev : target));
    };
    const finish = (moved: boolean) => {
      if (dragRaf.current !== null) {
        cancelAnimationFrame(dragRaf.current);
        dragRaf.current = null;
      }
      lockDragCursor(null);
      resizingRef.current = false;
      setResizing(false);
      const dragged = pendingWidth.current ?? startWidth.current;
      pendingWidth.current = null;
      if (moved) {
        clickedAt.current = 0;
        setLiveWidth(dragged);
        onResizeEndRef.current(dragged);
        return;
      }
      // A double-click on the edge puts the width back.
      const now = Date.now();
      if (now - clickedAt.current < 400) {
        clickedAt.current = 0;
        setLiveWidth(SIDEBAR_WIDTH);
        onResizeEndRef.current(SIDEBAR_WIDTH);
        return;
      }
      clickedAt.current = now;
      setLiveWidth(startWidth.current);
    };
    return PanResponder.create({
      onStartShouldSetPanResponder: () => true,
      onMoveShouldSetPanResponder: () => true,
      onPanResponderTerminationRequest: () => false,
      onPanResponderGrant: () => {
        startWidth.current = liveRef.current;
        pendingWidth.current = liveRef.current;
        resizingRef.current = true;
        setResizing(true);
        lockDragCursor('col-resize');
      },
      onPanResponderMove: (_, gesture) => {
        const next = clamp(startWidth.current + gesture.dx);
        if (next === pendingWidth.current) return;
        pendingWidth.current = next;
        if (dragRaf.current === null) dragRaf.current = requestAnimationFrame(flushWidth);
      },
      onPanResponderRelease: (_, gesture) => finish(Math.abs(gesture.dx) > 2),
      onPanResponderTerminate: (_, gesture) => finish(Math.abs(gesture.dx) > 2),
    });
  }, []);

  const listed = useMemo(() => channels.filter(item => item.kind === 'channel'), [channels]);
  const channelIds = useMemo(() => listed.map(item => item.id), [listed]);
  const dmKeys = useMemo(() => dms.map(seat => `${seat.provider}/${seat.model}`), [dms]);
  const current = useMemo(() => (currentId ? channels.find(item => item.id === currentId) ?? null : null), [channels, currentId]);
  const homeDot = useMemo(() => summary(channels), [channels]);
  const dmDotMap = useMemo(() => modelDots(channels), [channels]);
  const dmLabels = useMemo(() => dms.map(seat =>
    agentModelName({...seat, name: providers.find(item => item.id === seat.provider)?.agent ?? seat.provider}, providers),
  ), [dms, providers]);
  const shown = menu && listed.find(item => item.id === menu.channelId);
  const run = (action: () => void) => () => { setMenu(null); action(); };
  const person = userName.trim() || 'You';
  const ringed = useMemo(() => !!onAskLimits && providers.some(hasRing), [onAskLimits, providers]);
  const editable = !!(onRename || onClear || onRemove);
  const shownEnvironment = environmentMenu && environments?.list.find(item => item.id === environmentMenu.id);
  const runEnvironment = (action: () => void) => () => { setEnvironmentMenu(null); action(); };

  return <View accessibilityLabel="Sidebar" style={[styles.sidebar, {width: liveWidth}]}>
    <ScrollView {...noFocusRing} style={styles.scroll} contentContainerStyle={styles.list} keyboardShouldPersistTaps="handled">
      <Animated.View style={[styles.lists, arriving]}>
      {loading ? <View accessibilityLabel="Loading" style={styles.skeleton}>
        <View style={[styles.skeletonBar, {width: '68%'}]} />
        <View style={[styles.skeletonBar, {width: '54%'}]} />
        <View style={[styles.skeletonBar, {width: '76%'}]} />
        <View style={styles.skeletonGap} />
        <View style={[styles.skeletonBar, {width: '60%'}]} />
        <View style={[styles.skeletonBar, {width: '48%'}]} />
      </View> : <>
      <Tip text={homeTip}>
        <Row label="Board" icon="board" state={homeDot} bold={false} selected={homeOpen} paused={settingsOpen} onPress={onHome} />
      </Tip>
      <SectionHeader title="Channels">
        {onCreate ? <Tip text={newTip}><SideButton icon="plus" label="New channel" size={16} box={26} onPress={onCreate} /></Tip> : null}
      </SectionHeader>
      <DragList keys={channelIds} gap={1} lifted={styles.lifted} onReorder={onReorderChannels}>{index => {
        const item = listed[index];
        return <Row channelId={item.id} label={item.name} icon="hash" state={dot(item)} bold={outstanding(item)}
          draft={item.id !== currentId && hasDraft(item.id)} selected={!homeOpen && item.id === currentId} open={menu?.channelId === item.id}
          paused={settingsOpen} onOpenChannel={onOpen} onOpenMenu={editable || readable(item) ? openChannelMenu : undefined} />;
      }}</DragList>
      <SectionHeader title="Direct Messages">
        {onDmSettings ? <Tip text="Direct Messages settings"><SideButton icon="settings" label="Direct Messages settings" size={15} box={26} onPress={onDmSettings} /></Tip> : null}
      </SectionHeader>
      <DragList keys={dmKeys} gap={1} lifted={styles.lifted} onReorder={onReorderDms}>{index => {
        const seat = dms[index];
        const state = dmDotMap.get(dmKeys[index]) ?? null;
        return <Row seat={seat} label={dmLabels[index]} provider={seat.provider} state={state} bold={state === 'waiting' || state === 'unread'}
          selected={!homeOpen && !!current && chatsWith(current, seat)} paused={settingsOpen} onOpenDm={onOpenDm} />;
      }}</DragList>
      </>}
      </Animated.View>
      {environments ? <View style={styles.places}>
        <SectionHeader title="Environments">
          <Tip text="Add environment"><SideButton icon="plus" label="Add environment" size={16} box={26} onPress={environments.onAdd} /></Tip>
        </SectionHeader>
        <Row label={environments.here} icon="monitor" state={null} bold={false} selected={!environments.open} onPress={() => environments.onOpen(null)} />
        {environments.list.map(item => <Row key={item.id} channelId={item.id} label={item.name} icon="monitor" state={null} presence={item.status} outdated={item.outdated} bold={false}
          selected={environments.open === item.id} open={environmentMenu?.id === item.id} paused={settingsOpen}
          onPress={() => environments.onOpen(item.id)} onOpenMenu={openEnvironmentMenu} />)}
      </View> : null}
    </ScrollView>
    <View style={styles.foot}>
      {update && onUpdate ? <Hoverable accessibilityRole="button" accessibilityLabel={`${UPDATE[update]}. Open the update in Settings`} onPress={onUpdate}
        style={({hovered, pressed}) => [styles.update, hovered && {backgroundColor: colors.menuSelected}, pressed && {opacity: 0.75}]}>
        <CircleDot size={7} color={colors.unread} />
        <Text selectable={false} numberOfLines={1} style={styles.updateText}>{UPDATE[update]}</Text>
      </Hoverable> : null}
      {ringed && onAskLimits ? <View style={styles.rings}><LimitRings providers={providers} small onAsk={onAskLimits} onOpen={onOpenProvider} /></View> : null}
      <View style={styles.personRow}>
        <Hoverable accessibilityRole="button" accessibilityLabel={userName.trim() ? `Your name: ${person}` : 'Set your name'} onPress={onProfile} disabled={!onProfile}
          style={({hovered, pressed}) => [styles.person, hovered && !!onProfile && {backgroundColor: colors.fill}, pressed && {opacity: 0.8}]}>
          <Avatar userName={userName} size={32} />
          <Text selectable={false} numberOfLines={1} style={styles.personName}>{person}</Text>
        </Hoverable>
        {onSettings ? <Tip text={settingsTip}><SideButton icon="settings" label="Settings" size={18} box={32} active={settingsOpen} onPress={onSettings} /></Tip> : null}
      </View>
    </View>
    <View {...grip.panHandlers} {...hoverProps(setGripHovered)} accessibilityLabel="Resize sidebar" style={[styles.grip, cursorStyle('col-resize')]}>
      <View style={[styles.gripLine, (gripHovered || resizing) && {backgroundColor: colors.faint}]} />
    </View>
    {shown && menu ? <Popover anchor={rowMenu(menu.anchor, 190)} width={190} offset={0}
      label={`Options for ${shown.name}`} onClose={() => setMenu(null)} style={styles.menu}>
      {onRename ? <MenuRow label="Rename…" icon="pencil" onPress={run(() => onRename(shown))} /> : null}
      {readable(shown) ? <MenuRow label="Mark as read" icon="check" onPress={run(() => onMarkRead(shown))} /> : null}
      {onClear || onRemove ? <MenuRule /> : null}
      {onClear ? <MenuRow label="Clear history…" icon="eraser" danger onPress={run(() => onClear(shown))} /> : null}
      {onRemove ? <MenuRow label="Remove…" icon="trash" danger onPress={run(() => onRemove(shown))} /> : null}
    </Popover> : null}
    {environments && shownEnvironment && environmentMenu ? <Popover anchor={rowMenu(environmentMenu.anchor, 190)} width={190} offset={0}
      label={`Options for ${shownEnvironment.name}`} onClose={() => setEnvironmentMenu(null)} style={styles.menu}>
      <MenuRow label="Rename…" icon="pencil" onPress={runEnvironment(() => environments.onRename(shownEnvironment))} />
      {shownEnvironment.disconnected
        ? <MenuRow label="Connect" icon="plug" onPress={runEnvironment(() => environments.onConnect(shownEnvironment, true))} />
        : <MenuRow label="Disconnect" icon="unplug" onPress={runEnvironment(() => environments.onConnect(shownEnvironment, false))} />}
      <MenuRule />
      <MenuRow label="Remove…" icon="trash" danger onPress={runEnvironment(() => environments.onRemove(shownEnvironment))} />
    </Popover> : null}
  </View>;
});

const useStyles = themed(colors => StyleSheet.create({
  sidebar: {zIndex: 1, backgroundColor: colors.panel, borderRightWidth: StyleSheet.hairlineWidth, borderColor: colors.hairline},
  scroll: {flex: 1},
  list: {paddingHorizontal: 8, paddingTop: 10, paddingBottom: 12},
  lists: {gap: 1},
  skeleton: {gap: 14, paddingHorizontal: 10, paddingTop: 10, paddingBottom: 6},
  skeletonBar: {height: 12, borderRadius: 6, backgroundColor: colors.fill},
  skeletonGap: {height: 10},
  places: {gap: 1},
  section: {height: 30, flexDirection: 'row', alignItems: 'center', justifyContent: 'space-between', paddingLeft: 10, paddingRight: 3, marginTop: 14},
  sectionTitle: {fontSize: 12.5, fontWeight: '600', color: colors.secondary, flexShrink: 1},
  sideButton: {borderRadius: 7, alignItems: 'center', justifyContent: 'center'},
  row: {height: 32, flexDirection: 'row', alignItems: 'center', gap: 9, paddingHorizontal: 9, borderRadius: 8},
  icon: {width: 20, height: 20, alignItems: 'center', justifyContent: 'center'},
  name: {flex: 1, minWidth: 0, fontSize: 14, color: colors.secondary},
  bold: {fontWeight: '600'},
  // The row being dragged, over the others.
  lifted: {zIndex: 1, borderRadius: 8, backgroundColor: colors.panel, opacity: 0.95},
  status: {flexDirection: 'row', alignItems: 'center', gap: 7},
  hidden: {opacity: 0},
  more: {position: 'absolute', top: 5, right: 5},
  moreButton: {width: 24, height: 22, borderRadius: 5, alignItems: 'center', justifyContent: 'center'},
  // Under the list: a waiting update, then the rings on a row of their own, centred across the sidebar, then the person and Settings. Four
  // rings take 4 × 28 + 3 × 6 = 130 points, and at the narrowest sidebar (200) the person's name keeps 94 points beside
  // the 32-point gear.
  foot: {gap: 4, paddingHorizontal: 8, paddingTop: 8, paddingBottom: 8, borderTopWidth: StyleSheet.hairlineWidth, borderColor: colors.hairline},
  update: {alignSelf: 'center', flexDirection: 'row', alignItems: 'center', gap: 6, height: 24, paddingHorizontal: 9, borderRadius: 12,
    backgroundColor: colors.fill},
  updateText: {fontSize: 12, fontWeight: '500', color: colors.text},
  rings: {height: 34, justifyContent: 'center', overflow: 'visible'},
  personRow: {flexDirection: 'row', alignItems: 'center', gap: 4},
  person: {flex: 1, minWidth: 0, flexDirection: 'row', alignItems: 'center', gap: 10, height: 44, paddingHorizontal: 6, borderRadius: 9},
  personName: {flexShrink: 1, fontSize: 14, fontWeight: '500', color: colors.text},
  grip: {position: 'absolute', top: 0, bottom: 0, right: -4, width: 8, zIndex: 6},
  gripLine: {position: 'absolute', top: 0, bottom: 0, left: 3, width: 2},
  menu: {paddingVertical: 6},
}));
