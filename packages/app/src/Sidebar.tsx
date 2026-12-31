import React, {memo, useCallback, useEffect, useMemo, useRef, useState, useSyncExternalStore} from 'react';
import {Animated, PanResponder, Pressable, ScrollView, StyleSheet, Text, View, type GestureResponderEvent, type ViewStyle} from 'react-native';
import {Avatar, CircleDot} from './Avatar';
import {dot, outstanding, readable, since, type Dot} from './attention';
import {Pulse, useNow} from './Chat';
import {Hoverable, INSTANT_PRESS, Tip} from './controls';
import {chatsWith, modelDots} from './dms';
import {DragList} from './DragList';
import {draftsVersion, hasDraft, subscribeDrafts} from './drafts';
import type {EnvironmentPresence} from './environments';
import {HEADER_HEIGHT} from './Header';
import {cursorStyle, hoverProps, lockDragCursor, noFocusRing, pressableHover, pressedAt, secondaryProps, useHoverCursor} from './host';
import {Icon, type IconName} from './Icon';
import {hasRing, LimitRings} from './LimitRings';
import {isControlClick, measure, MenuRow, MenuRule, pointed, Popover, rowMenu, type Rect} from './Menu';
import {lastAt, projectChats} from './projects';
import type {Channel, Project, Provider, ProviderId, Seat} from './protocol';
import {agentModelName} from './team';
import {themed, useTheme} from './theme';
import type {UpdateNotice} from './updateHost';

const UPDATE = {available: 'Update available', ready: 'Update ready'};

export const SIDEBAR_WIDTH = 240;
export const MIN_SIDEBAR_WIDTH = 200;
export const MAX_SIDEBAR_WIDTH = 400;

const SECTION_CAP = 10;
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

/** A chat's dot: yellow, blue, or grey and breathing while its agents work. */
export function StatusDot({state, size = 8, paused = false}: {state: Dot; size?: number; paused?: boolean}) {
  const {colors} = useTheme();
  if (state === 'working') return <Pulse size={size} paused={paused} />;
  return <CircleDot size={size} color={state === 'waiting' ? colors.waiting : colors.unread} />;
}

/** What a list says of a chat to a screen reader: its name, its dot and its draft. */
export function describe(channel: Channel, draft: boolean): string {
  const state = dot(channel);
  return `${channel.name}${state ? `, ${WORDS[state]}` : ''}${draft ? ', draft' : ''}`;
}

/** Re-draws its caller when a chat gains or loses a draft. */
export function useDrafts() {
  useSyncExternalStore(subscribeDrafts, draftsVersion);
}

/** An environment's online/offline dot: green when connected, red when offline, pulsing grey while connecting. */
function PresenceDot({status, paused = false}: {status: EnvironmentPresence; paused?: boolean}) {
  const {colors} = useTheme();
  if (status === 'connecting') return <Pulse size={7} paused={paused} />;
  return <CircleDot size={7} color={status === 'online' ? colors.pass : colors.danger} />;
}

function visibleChats(list: Channel[], currentId: string | null, expanded: boolean): {items: Channel[]; hidden: number} {
  if (expanded || list.length <= SECTION_CAP) return {items: list, hidden: 0};
  const head = list.slice(0, SECTION_CAP);
  if (currentId && !head.some(item => item.id === currentId)) {
    const open = list.find(item => item.id === currentId);
    if (open) return {items: [...head, open], hidden: list.length - head.length - 1};
  }
  return {items: head, hidden: list.length - head.length};
}

/** One row of the sidebar: an icon or a face, a name in bold while it waits on the person, a draft's pencil, a dot,
 * and how long ago (`age`) replaced by ⋯ on hover. */
const Row = memo(function Row({label, icon, provider, state, presence, outdated, bold, draft, age, selected, open, paused, onPress, channelId, seat, onOpenChannel, onOpenDm, onOpenMenu}: {
  label: string; icon?: IconName; provider?: ProviderId; state: Dot | null; presence?: EnvironmentPresence; outdated?: boolean;
  bold: boolean; draft?: boolean; age?: string; selected: boolean; open?: boolean; paused?: boolean;
  onPress?: () => void;
  channelId?: string; seat?: Seat; onOpenChannel?: (id: string) => void; onOpenDm?: (seat: Seat) => void; onOpenMenu?: (id: string, anchor: Rect) => void;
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
    else if (seat && onOpenDm) onOpenDm(seat);
    else if (channelId && onOpenChannel) onOpenChannel(channelId);
  }, [menuAt, onPress, seat, onOpenDm, channelId, onOpenChannel]);
  const menuShown = hasMenu && (hovered || !!open);
  return <View ref={ref} collapsable={false} {...hover}>
    <Pressable {...noFocusRing} {...INSTANT_PRESS} accessibilityRole="button" accessibilityLabel={`${label}${state ? `, ${WORDS[state]}` : ''}${presence ? `, ${presence}` : ''}${outdated ? ', update available' : ''}${draft ? ', draft' : ''}`}
      accessibilityState={{selected}} onPress={handlePress} {...secondaryProps(menuAt)}
      style={({pressed}) => [styles.row, cursorStyle('pointer'), hovered && {backgroundColor: colors.fill}, selected && {backgroundColor: colors.menuSelected}, pressed && {opacity: 0.78}]}>
      <View style={styles.icon}>
        {provider ? <Avatar provider={provider} size={20} />
          : <Icon name={icon ?? 'chatDots'} color={selected || bold || hovered ? colors.text : colors.secondary} size={16} />}
      </View>
      <Text selectable={false} numberOfLines={1} style={[styles.name, (hovered || selected || bold) && {color: colors.text}, bold && styles.bold]}>{label}</Text>
      <View style={[styles.status, menuShown && styles.hidden]}>
        {draft ? <Icon name="pencil" color={colors.secondary} size={14} /> : null}
        {outdated ? <CircleDot size={7} color={colors.unread} /> : null}
        {state ? <StatusDot state={state} paused={paused} /> : presence ? <PresenceDot status={presence} paused={paused} /> : null}
        {age ? <Text selectable={false} style={styles.age}>{age}</Text> : null}
      </View>
    </Pressable>
    {menu ? <View style={[styles.more, !menuShown && styles.hidden]} pointerEvents={menuShown ? 'auto' : 'none'}>
      <Pressable {...noFocusRing} {...INSTANT_PRESS} hitSlop={{top: 3, bottom: 3, left: 2, right: 2}} accessibilityRole="button" accessibilityLabel={`Options for ${label}`} accessibilityState={{expanded: !!open}}
        onPress={menu} {...pressableHover(setOverMore)}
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

function SectionHeader({title, first, children}: {title: string; first?: boolean; children?: React.ReactNode}) {
  const styles = useStyles();
  return <View style={[styles.section, first && styles.sectionFirst]}>
    <Text selectable={false} accessibilityRole="header" numberOfLines={1} style={styles.sectionTitle}>{title}</Text>
    {children}
  </View>;
}

/**
 * Beside the project rail: a 52-point header naming the open project with its menu, then its Notes and Artifacts, Archived, Chats (newest
 * first, capped at 10 with Show all), Direct Messages (the models chosen in Settings › Direct Messages, drag to
 * reorder, scoped per project), folded Archived team chats; then, always in sight, Environments and the foot with any waiting update, CLI
 * limit rings, the person and Settings. Resizable between 200 and 400 points; double-clicking its right edge resets
 * it to 240.
 */
export const Sidebar = memo(function Sidebar({
  project, channels, dms, currentId, width, providers, userName, newChatTip, settingsTip, settingsOpen, update, onUpdate,
  onResizeEnd, onOpen, onOpenDm, onDmSettings, onReorderDms, onNewChat, onRename, onMarkRead, onArchive, onDelete,
  notesOpen, onNotes, artifactsOpen, onArtifacts, archivedOpen, onArchived, onArchiveAll, onEditProject, onMarkProjectRead, onRemoveProject,
  onAskLimits, onOpenProvider, onProfile, onSettings, onMenu, environments, arriving, loading,
}: {
  project: Project | null;
  channels: Channel[];
  dms: Seat[];
  currentId: string | null;
  width: number;
  providers: Provider[];
  userName: string;
  newChatTip: string;
  settingsTip: string;
  settingsOpen: boolean;
  /** An update that waits, and what opens it in Settings. */
  update?: UpdateNotice; onUpdate?: () => void;
  onResizeEnd: (width: number) => void;
  onOpen: (id: string) => void;
  onOpenDm: (seat: Seat) => void;
  onDmSettings?: () => void;
  onReorderDms?: (keys: string[]) => void;
  onNewChat?: () => void;
  onRename?: (channel: Channel) => void;
  onMarkRead: (channel: Channel) => void;
  onArchive?: (channel: Channel, archived: boolean) => void;
  onDelete?: (channel: Channel) => void;
  /** The project's Notes are on screen, and what opens them. */
  notesOpen?: boolean; onNotes?: (project: Project) => void;
  /** The project's artifacts are on screen, and what opens them. */
  artifactsOpen?: boolean; onArtifacts?: (project: Project) => void;
  /** The Archived page (or an archived chat) is on screen, and what opens it. */
  archivedOpen?: boolean; onArchived?: () => void;
  /** Asks first, then archives the project's chats. Not given when there are none to archive. */
  onArchiveAll?: () => void;
  onEditProject?: (project: Project) => void;
  onMarkProjectRead?: (project: Project) => void;
  onRemoveProject?: (project: Project) => void;
  onAskLimits?: (id: ProviderId) => void; onOpenProvider: (id: ProviderId) => void; onProfile?: () => void;
  /** Absent where there is no Settings to open: the website's demo. */
  onSettings?: () => void;
  /** Told when any sidebar menu opens and closes. */
  onMenu: (open: boolean) => void;
  /** Absent in the website's demo. */
  environments?: SidebarEnvironments;
  /** How the chats of a computer just switched to ease in (`Screens`). */
  arriving?: Animated.WithAnimatedObject<ViewStyle>;
  /** True while switching to a remote environment before its first snapshot arrives. */
  loading?: boolean;
}) {
  const {colors} = useTheme(); const styles = useStyles();
  useDrafts();
  const now = useNow(!settingsOpen);
  const projectHeadRef = useRef<View>(null);
  const [projectMenu, setProjectMenu] = useState<Rect | null>(null);
  const [menu, setMenu] = useState<{channelId: string; anchor: Rect} | null>(null);
  const openChannelMenu = useCallback((channelId: string, anchor: Rect) => setMenu({channelId, anchor}), []);
  const [archivedMenu, setArchivedMenu] = useState<Rect | null>(null);
  const [environmentMenu, setEnvironmentMenu] = useState<{id: string; anchor: Rect} | null>(null);
  const openEnvironmentMenu = useCallback((id: string, anchor: Rect) => setEnvironmentMenu({id, anchor}), []);
  const openArchivedMenu = useCallback((_: string, anchor: Rect) => setArchivedMenu(anchor), []);
  const [showAllChats, setShowAllChats] = useState(false);

  const projectId = project?.id ?? null;
  useEffect(() => {
    setShowAllChats(false);
    setProjectMenu(null);
  }, [projectId]);

  const clampedWidth = Math.max(MIN_SIDEBAR_WIDTH, Math.min(MAX_SIDEBAR_WIDTH, width));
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
      const nowMs = Date.now();
      if (nowMs - clickedAt.current < 400) {
        clickedAt.current = 0;
        setLiveWidth(SIDEBAR_WIDTH);
        onResizeEndRef.current(SIDEBAR_WIDTH);
        return;
      }
      clickedAt.current = nowMs;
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

  const grouped = useMemo(
    () => (project ? projectChats(channels, project.id) : {chats: [], direct: [], archived: []}),
    [channels, project],
  );
  const current = useMemo(
    () => (currentId ? channels.find(item => item.id === currentId) ?? null : null),
    [channels, currentId],
  );
  const shownChats = useMemo(() => visibleChats(grouped.chats, currentId, showAllChats), [grouped.chats, currentId, showAllChats]);
  const dmKeys = useMemo(() => dms.map(seat => `${seat.provider}/${seat.model}`), [dms]);
  const dmLabels = useMemo(
    () => dms.map(seat => agentModelName({...seat, name: providers.find(item => item.id === seat.provider)?.agent ?? seat.provider}, providers)),
    [dms, providers],
  );
  const dmDotMap = useMemo(
    () => (project ? modelDots(channels, project.id) : new Map<string, Dot>()),
    [channels, project],
  );
  const projectReadable = useMemo(
    () => !!project && channels.some(c => c.projectId === project.id && !c.archived && readable(c)),
    [project, channels],
  );
  const hasProjectMenu = !!project && !!(onEditProject || (onMarkProjectRead && projectReadable) || onRemoveProject);

  const shown = menu ? channels.find(item => item.id === menu.channelId) ?? null : null;
  const run = (action: () => void) => () => { setMenu(null); action(); };
  const runProject = (action: () => void) => () => { setProjectMenu(null); action(); };
  const person = userName.trim() || 'You';
  const ringed = useMemo(() => !!onAskLimits && providers.some(hasRing), [onAskLimits, providers]);
  const editable = !!(onRename || onArchive || onDelete);
  const shownEnvironment = environmentMenu && environments?.list.find(item => item.id === environmentMenu.id);
  const runEnvironment = (action: () => void) => () => { setEnvironmentMenu(null); action(); };

  const handleOpenNotes = useCallback(() => { if (project && onNotes) onNotes(project); }, [project, onNotes]);
  const handleOpenArtifacts = useCallback(() => { if (project && onArtifacts) onArtifacts(project); }, [project, onArtifacts]);

  const projectMenuOpen = !!(project && !loading && projectMenu && hasProjectMenu);
  const chatMenuOpen = !!(shown && menu && (shown.archived ? (onArchive || onDelete) : (editable || readable(shown))));
  const environmentMenuOpen = !!(environments && shownEnvironment && environmentMenu);
  const archivedMenuOpen = !!(onArchiveAll && archivedMenu);
  const anyMenuOpen = projectMenuOpen || chatMenuOpen || environmentMenuOpen || archivedMenuOpen;
  useEffect(() => { onMenu(anyMenuOpen); }, [anyMenuOpen, onMenu]);
  useEffect(() => () => onMenu(false), [onMenu]);
  useEffect(() => { if (projectMenu && !projectMenuOpen) setProjectMenu(null); }, [projectMenu, projectMenuOpen]);
  useEffect(() => { if (menu && !chatMenuOpen) setMenu(null); }, [menu, chatMenuOpen]);
  useEffect(() => { if (environmentMenu && !environmentMenuOpen) setEnvironmentMenu(null); }, [environmentMenu, environmentMenuOpen]);

  const renderChat = (item: Channel) => {
    const isDm = item.kind === 'dm';
    const canMenu = item.archived ? !!(onArchive || onDelete) : (editable || readable(item));
    return <Row key={item.id} channelId={item.id} label={item.name}
      icon={isDm ? undefined : 'chatDots'}
      provider={isDm ? item.model?.provider : undefined}
      state={item.archived ? null : dot(item)}
      bold={!item.archived && outstanding(item)}
      draft={!item.archived && item.id !== currentId && hasDraft(item.id)}
      age={since(lastAt(item), now)}
      selected={item.id === currentId}
      open={chatMenuOpen && menu?.channelId === item.id}
      paused={settingsOpen}
      onOpenChannel={onOpen}
      onOpenMenu={canMenu ? openChannelMenu : undefined} />;
  };

  return <View accessibilityLabel="Sidebar" style={[styles.sidebar, {width: liveWidth}]}>
    {project && !loading ? <View ref={projectHeadRef} collapsable={false} style={styles.projectHead}>
      <Hoverable accessibilityRole="button" accessibilityLabel={project.name} accessibilityState={{expanded: projectMenuOpen}}
        disabled={!hasProjectMenu}
        onPress={() => { if (hasProjectMenu) measure(projectHeadRef).then(setProjectMenu); }}
        style={({hovered, pressed}) => [styles.projectHeadButton, hasProjectMenu && hovered && {backgroundColor: colors.fill}, hasProjectMenu && pressed && {opacity: 0.78}]}>
        {({hovered}) => <>
          <Text selectable={false} numberOfLines={1} style={styles.projectTitle}>{project.name}</Text>
          {hasProjectMenu ? <Icon name="chevronDown" size={15} color={hovered || projectMenuOpen ? colors.text : colors.secondary} /> : null}
        </>}
      </Hoverable>
    </View> : null}
    <ScrollView {...noFocusRing} style={styles.scroll} contentContainerStyle={styles.list} keyboardShouldPersistTaps="handled">
      <Animated.View style={[styles.lists, arriving]}>
      {loading ? <View accessibilityLabel="Loading" style={styles.skeleton}>
        <View style={[styles.skeletonBar, {width: '68%'}]} />
        <View style={[styles.skeletonBar, {width: '54%'}]} />
        <View style={[styles.skeletonBar, {width: '76%'}]} />
        <View style={styles.skeletonGap} />
        <View style={[styles.skeletonBar, {width: '60%'}]} />
        <View style={[styles.skeletonBar, {width: '48%'}]} />
      </View> : project ? <>
      {onNotes ? <Row label="Notes" icon="notes" state={null} bold={false} selected={!!notesOpen} onPress={handleOpenNotes} /> : null}
      {onArtifacts ? <Row label="Artifacts" icon="shapes" state={null} bold={false} selected={!!artifactsOpen} onPress={handleOpenArtifacts} /> : null}
      {onArchived ? <Row label="Archived" icon="archive" state={null} bold={false} selected={!!archivedOpen} open={archivedMenuOpen} onPress={onArchived}
        channelId="archived" onOpenMenu={onArchiveAll ? openArchivedMenu : undefined} /> : null}
      <SectionHeader title="Chats" first={!onNotes && !onArtifacts && !onArchived}>
        {onNewChat ? <Tip text={newChatTip}><SideButton icon="plus" label="New chat" size={16} box={26} onPress={onNewChat} /></Tip> : null}
      </SectionHeader>
      {shownChats.items.map(renderChat)}
      {shownChats.hidden > 0 ? <Hoverable accessibilityRole="button" accessibilityLabel="Show all chats" onPress={() => setShowAllChats(true)}
        style={({hovered, pressed}) => [styles.showAll, hovered && {backgroundColor: colors.fill}, pressed && {opacity: 0.72}]}>
        <Text selectable={false} style={styles.showAllText}>Show all</Text>
      </Hoverable> : null}
      <SectionHeader title="Direct Messages">
        {onDmSettings ? <Tip text="Direct Messages settings"><SideButton icon="settings" label="Direct Messages settings" size={15} box={26} onPress={onDmSettings} /></Tip> : null}
      </SectionHeader>
      <DragList keys={dmKeys} gap={1} lifted={styles.lifted} onReorder={onReorderDms}>{index => {
        const seat = dms[index];
        const state = dmDotMap.get(dmKeys[index]) ?? null;
        return <Row seat={seat} label={dmLabels[index]} provider={seat.provider} state={state} bold={state === 'waiting' || state === 'unread'}
          selected={!!current && chatsWith(current, seat, project.id)} paused={settingsOpen} onOpenDm={onOpenDm} />;
      }}</DragList>
      </> : null}
      </Animated.View>
    </ScrollView>
    {environments ? <View style={styles.places}>
      <SectionHeader title="Environments" first>
        <Tip text="Add environment"><SideButton icon="plus" label="Add environment" size={16} box={26} onPress={environments.onAdd} /></Tip>
      </SectionHeader>
      <ScrollView {...noFocusRing} style={styles.placesList} contentContainerStyle={styles.lists}>
        <Row label={environments.here} icon="monitor" state={null} bold={false} selected={!environments.open} onPress={() => environments.onOpen(null)} />
        {environments.list.map(item => <Row key={item.id} channelId={item.id} label={item.name} icon="monitor" state={null} presence={item.status} outdated={item.outdated} bold={false}
          selected={environments.open === item.id} open={environmentMenuOpen && environmentMenu?.id === item.id} paused={settingsOpen}
          onPress={() => environments.onOpen(item.id)} onOpenMenu={openEnvironmentMenu} />)}
      </ScrollView>
    </View> : null}
    <View style={styles.foot}>
      {update && onUpdate ? <Hoverable accessibilityRole="button" accessibilityLabel={`${UPDATE[update]}. Open the update in Settings`} hitSlop={{top: 2, bottom: 2, left: 0, right: 0}} onPress={onUpdate}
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
    {projectMenuOpen && project && projectMenu ? <Popover anchor={{...projectMenu, x: projectMenu.x + 8}} width={190} offset={4}
      label={`Options for ${project.name}`} onClose={() => setProjectMenu(null)} style={styles.menu}>
      {onEditProject ? <MenuRow label="Edit project…" icon="pencil" onPress={runProject(() => onEditProject(project))} /> : null}
      {onMarkProjectRead && projectReadable ? <MenuRow label="Mark as read" icon="check" onPress={runProject(() => onMarkProjectRead(project))} /> : null}
      {onRemoveProject && (onEditProject || (onMarkProjectRead && projectReadable)) ? <MenuRule /> : null}
      {onRemoveProject ? <MenuRow label="Remove…" icon="trash" danger onPress={runProject(() => onRemoveProject(project))} /> : null}
    </Popover> : null}
    {chatMenuOpen && shown && menu ? <Popover anchor={rowMenu(menu.anchor, 190)} width={190} offset={0}
      label={`Options for ${shown.name}`} onClose={() => setMenu(null)} style={styles.menu}>
      {shown.archived ? <>
        {onArchive ? <MenuRow label="Unarchive" icon="unarchive" onPress={run(() => onArchive(shown, false))} /> : null}
        {onArchive && onDelete ? <MenuRule /> : null}
        {onDelete ? <MenuRow label="Delete…" icon="trash" danger onPress={run(() => onDelete(shown))} /> : null}
      </> : <>
        {onRename ? <MenuRow label="Rename…" icon="pencil" onPress={run(() => onRename(shown))} /> : null}
        {readable(shown) ? <MenuRow label="Mark as read" icon="check" onPress={run(() => onMarkRead(shown))} /> : null}
        {onArchive ? <MenuRow label="Archive" icon="archive" onPress={run(() => onArchive(shown, true))} /> : null}
        {onDelete && (onRename || readable(shown) || onArchive) ? <MenuRule /> : null}
        {onDelete ? <MenuRow label="Delete…" icon="trash" danger onPress={run(() => onDelete(shown))} /> : null}
      </>}
    </Popover> : null}
    {archivedMenuOpen && onArchiveAll ? <Popover anchor={rowMenu(archivedMenu, 190)} width={190} offset={0}
      label="Options for Archived" onClose={() => setArchivedMenu(null)} style={styles.menu}>
      <MenuRow label="Archive all chats…" icon="archive" onPress={() => { setArchivedMenu(null); onArchiveAll(); }} />
    </Popover> : null}
    {environmentMenuOpen && environments && shownEnvironment && environmentMenu ? <Popover anchor={rowMenu(environmentMenu.anchor, 190)} width={190} offset={0}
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
  projectHead: {height: HEADER_HEIGHT, justifyContent: 'center', paddingHorizontal: 8, borderBottomWidth: StyleSheet.hairlineWidth, borderColor: colors.hairline},
  projectHeadButton: {height: 34, flexDirection: 'row', alignItems: 'center', justifyContent: 'space-between', gap: 6, paddingHorizontal: 10, borderRadius: 8},
  projectTitle: {flex: 1, minWidth: 0, fontSize: 15, fontWeight: '600', color: colors.text},
  scroll: {flex: 1},
  list: {paddingHorizontal: 8, paddingTop: 10, paddingBottom: 12},
  lists: {gap: 1},
  skeleton: {gap: 14, paddingHorizontal: 10, paddingTop: 10, paddingBottom: 6},
  skeletonBar: {height: 12, borderRadius: 6, backgroundColor: colors.fill},
  skeletonGap: {height: 10},
  // Under the list of chats, which scrolls by itself: about five computers show, then these scroll too.
  places: {paddingHorizontal: 8, paddingBottom: 8, borderTopWidth: StyleSheet.hairlineWidth, borderColor: colors.hairline},
  placesList: {flexGrow: 0, maxHeight: 180},
  section: {height: 30, flexDirection: 'row', alignItems: 'center', justifyContent: 'space-between', paddingLeft: 10, paddingRight: 3, marginTop: 14},
  sectionFirst: {marginTop: 2},
  sectionTitle: {fontSize: 12.5, fontWeight: '600', color: colors.secondary, flexShrink: 1},
  sideButton: {borderRadius: 7, alignItems: 'center', justifyContent: 'center'},
  row: {height: 32, flexDirection: 'row', alignItems: 'center', gap: 9, paddingHorizontal: 9, borderRadius: 8},
  icon: {width: 20, height: 20, alignItems: 'center', justifyContent: 'center'},
  name: {flex: 1, minWidth: 0, fontSize: 14, color: colors.secondary},
  bold: {fontWeight: '600'},
  // The row being dragged, over the others.
  lifted: {zIndex: 1, borderRadius: 8, backgroundColor: colors.panel, opacity: 0.95},
  status: {flexDirection: 'row', alignItems: 'center', gap: 6},
  age: {fontSize: 11.5, color: colors.muted},
  hidden: {opacity: 0},
  more: {position: 'absolute', top: 5, right: 5},
  moreButton: {width: 24, height: 22, borderRadius: 5, alignItems: 'center', justifyContent: 'center'},
  showAll: {height: 28, justifyContent: 'center', paddingHorizontal: 10, borderRadius: 7, marginTop: 2},
  showAllText: {fontSize: 12.5, color: colors.muted},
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
