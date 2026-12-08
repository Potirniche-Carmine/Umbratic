import React, {memo, useEffect, useMemo, useRef, useState, useSyncExternalStore} from 'react';
import {Animated, PanResponder, Pressable, ScrollView, StyleSheet, Text, View} from 'react-native';
import {CircleDot} from './Avatar';
import {dot, outstanding, readable, type Dot} from './attention';
import {Pulse} from './Chat';
import {IconButton, Tip, useDoublePress} from './controls';
import {draftsVersion, hasDraft, subscribeDrafts} from './drafts';
import {cursorStyle, hoverProps, lockDragCursor, noFocusRing, secondaryProps, useHoverCursor} from './host';
import {Icon} from './Icon';
import {LimitRings} from './LimitRings';
import {measure, MenuRow, MenuRule, Popover, type Rect} from './Menu';
import type {Folder, Provider, ProviderId, Workstream} from './protocol';
import {themed, useTheme} from './theme';

export const SIDEBAR_WIDTH = 240;
export const MIN_SIDEBAR_WIDTH = 200;
export const MAX_SIDEBAR_WIDTH = 400;

const WORDS: Record<Dot, string> = {waiting: 'needs you', unread: 'unread', working: 'working'};

/** A workstream's dot: yellow, blue, or grey and breathing while its team works. */
export function StatusDot({state, size = 8}: {state: Dot; size?: number}) {
  const {colors} = useTheme();
  if (state === 'working') return <Pulse size={size} />;
  return <CircleDot size={size} color={state === 'waiting' ? colors.waiting : colors.unread} />;
}

/** What a list says of a workstream to a screen reader: its name, its dot and its draft. */
export function describe(workstream: Workstream, draft: boolean): string {
  const state = dot(workstream);
  return `${workstream.name}${state ? `, ${WORDS[state]}` : ''}${draft ? ', draft' : ''}`;
}

/** Re-draws its caller when a workstream gains or loses a draft. */
export function useDrafts() {
  useSyncExternalStore(subscribeDrafts, draftsVersion);
}

const dragPoint = (
  event: {nativeEvent: {pageX?: number; pageY?: number}},
  gesture: {moveX: number; moveY: number; x0: number; y0: number; dx: number; dy: number},
) => ({
  x: gesture.moveX || event.nativeEvent.pageX || (gesture.x0 + gesture.dx),
  y: gesture.moveY || event.nativeEvent.pageY || (gesture.y0 + gesture.dy),
});

const Row = memo(function Row({workstream, selected, visible, draft, open, onOpen, onMenu, onDragMove, onDragEnd}: {
  workstream: Workstream; selected: boolean; visible: boolean; draft: boolean; open: boolean;
  onOpen: (id: string) => void; onMenu: (workstream: Workstream, anchor: Rect) => void;
  onDragMove?: (workstream: Workstream, point: {x: number; y: number}) => void;
  onDragEnd?: (workstream: Workstream, point: {x: number; y: number} | null) => void;
}) {
  const {colors} = useTheme(); const styles = useStyles();
  const ref = useRef<View>(null);
  const [hovered, setHovered] = useState(false);
  const [overMore, setOverMore] = useState(false);
  const hover = useMemo(() => hoverProps(setHovered), []);
  useHoverCursor('pointer', overMore);
  const state = dot(workstream);
  const bold = outstanding(workstream);
  const wsRef = useRef(workstream);
  wsRef.current = workstream;
  const onDragMoveRef = useRef(onDragMove);
  onDragMoveRef.current = onDragMove;
  const onDragEndRef = useRef(onDragEnd);
  onDragEndRef.current = onDragEnd;
  const draggedRef = useRef(false);
  const drag = useMemo(() => PanResponder.create({
    onStartShouldSetPanResponder: () => false,
    onMoveShouldSetPanResponder: (_, g) => !!onDragMoveRef.current && Math.abs(g.dx) > 10 && Math.abs(g.dx) > Math.abs(g.dy) * 1.1,
    onPanResponderTerminationRequest: () => false,
    onPanResponderGrant: (event, g) => {
      draggedRef.current = true;
      onDragMoveRef.current?.(wsRef.current, dragPoint(event, g));
    },
    onPanResponderMove: (event, g) => {
      onDragMoveRef.current?.(wsRef.current, dragPoint(event, g));
    },
    onPanResponderRelease: (event, g) => {
      onDragEndRef.current?.(wsRef.current, dragPoint(event, g));
      setTimeout(() => { draggedRef.current = false; }, 0);
    },
    onPanResponderTerminate: () => {
      onDragEndRef.current?.(wsRef.current, null);
      setTimeout(() => { draggedRef.current = false; }, 0);
    },
  }), []);
  const menu = () => { measure(ref).then(anchor => onMenu(workstream, anchor)); };
  const press = () => { if (!draggedRef.current) onOpen(workstream.id); };
  return <View ref={ref} collapsable={false} {...hover} {...drag.panHandlers}>
    <Pressable {...noFocusRing} accessibilityRole="button" accessibilityLabel={describe(workstream, draft)} accessibilityState={{selected}}
      onPress={press} {...secondaryProps(menu)}
      style={[
        styles.row,
        cursorStyle('pointer'),
        (hovered || visible) && {backgroundColor: colors.fill},
        selected && {backgroundColor: colors.menuSelected},
      ]}>
      <View style={styles.icon}>
        <Icon name="chatDots" color={selected || bold ? colors.text : hovered || visible ? colors.secondary : colors.muted} size={16} />
      </View>
      <View style={styles.nameWrap}>
        <Text selectable={false} numberOfLines={1} style={[styles.name, (selected || visible) && styles.selectedName, (hovered || selected || visible || bold) && {color: colors.text}, bold && styles.bold]}>{workstream.name}</Text>
      </View>
      <View style={[styles.status, (hovered || open) && styles.hidden]}>
        {draft ? <Icon name="pencil" color={colors.muted} size={13} /> : null}
        {state ? <StatusDot state={state} /> : null}
      </View>
    </Pressable>
    <View style={[styles.more, !(hovered || open) && styles.hidden]} pointerEvents={hovered || open ? 'auto' : 'none'}>
      <Pressable {...noFocusRing} accessibilityRole="button" accessibilityLabel={`Options for ${workstream.name}`} accessibilityState={{expanded: open}}
        onPress={menu} onHoverIn={() => setOverMore(true)} onHoverOut={() => setOverMore(false)}
        style={({pressed}) => [styles.moreButton, (overMore || open) && {backgroundColor: colors.fill}, pressed && {opacity: 0.7}]}>
        <Icon name="more" color={colors.secondary} size={15} />
      </Pressable>
    </View>
  </View>;
});

/**
 * Beside the rail: the open folder's name, which a double-click renames, with + for a new workstream; its workstreams,
 * each with its dot, bold while it waits on the person or has a reply they have not read, and a pencil where a draft
 * waits; and at the foot the usage rings of the open workstream's CLIs. A row's three dots or a secondary click open
 * Rename, Mark as read and Remove. Its right edge resizes it between 200 and 400 points; a double-click there puts it
 * back to 240.
 */
export const Sidebar = memo(function Sidebar({folder, workstreams, currentId, secondaryId, activeId, width, providers, newTip,
  onResizeEnd, onOpen, onOpenSide, onCreate, onRenameFolder, onRename, onMarkRead, onRemove, onAskLimits, onOpenProvider, onMenu, onDragMove, onDragEnd}: {
  folder: Folder; workstreams: Workstream[]; currentId: string | null; secondaryId?: string | null; activeId?: string | null; width: number; providers: Provider[];
  newTip: string;
  onResizeEnd: (width: number) => void;
  onOpen: (id: string) => void; onOpenSide?: (id: string) => void; onCreate: () => void; onRenameFolder: () => void;
  onRename: (workstream: Workstream) => void; onMarkRead: (workstream: Workstream) => void; onRemove: (workstream: Workstream) => void;
  onAskLimits: (id: ProviderId) => void; onOpenProvider: (id: ProviderId) => void;
  /** Told when a workstream's menu opens and closes. */
  onMenu: (open: boolean) => void;
  onDragMove?: (workstream: Workstream, point: {x: number; y: number}) => void;
  onDragEnd?: (workstream: Workstream, point: {x: number; y: number} | null) => void;
}) {
  const {colors} = useTheme(); const styles = useStyles();
  useDrafts();
  const [menu, setMenu] = useState<{workstream: Workstream; anchor: Rect} | null>(null);
  useEffect(() => { onMenu(!!menu); }, [menu, onMenu]);
  useEffect(() => () => onMenu(false), [onMenu]);
  const rename = useDoublePress(onRenameFolder);

  const clampedWidth = Math.max(MIN_SIDEBAR_WIDTH, Math.min(MAX_SIDEBAR_WIDTH, width));
  // Drive live drag width through an Animated.Value updated at most once per animation frame so dragging the edge
  // never re-renders the sidebar or its workstream rows.
  const widthAnim = useRef(new Animated.Value(clampedWidth)).current;
  const resizingRef = useRef(false);
  const currentWidth = useRef(clampedWidth);
  const startWidth = useRef(clampedWidth);
  const pendingWidth = useRef<number | null>(null);
  const dragRaf = useRef<number | null>(null);
  const clickedAt = useRef(0);
  const onResizeEndRef = useRef(onResizeEnd);
  onResizeEndRef.current = onResizeEnd;

  useEffect(() => {
    if (!resizingRef.current) {
      currentWidth.current = clampedWidth;
      widthAnim.setValue(clampedWidth);
    }
  }, [clampedWidth, widthAnim]);

  const [resizing, setResizing] = useState(false);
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
      if (target !== null && target !== currentWidth.current) {
        currentWidth.current = target;
        widthAnim.setValue(target);
      }
    };
    const finish = (moved: boolean) => {
      if (dragRaf.current !== null) {
        cancelAnimationFrame(dragRaf.current);
        dragRaf.current = null;
      }
      lockDragCursor(null);
      resizingRef.current = false;
      setResizing(false);
      if (moved) {
        clickedAt.current = 0;
        const finalWidth = pendingWidth.current ?? currentWidth.current;
        pendingWidth.current = null;
        currentWidth.current = finalWidth;
        widthAnim.setValue(finalWidth);
        onResizeEndRef.current(finalWidth);
        return;
      }
      pendingWidth.current = null;
      // A double-click on the edge puts the width back.
      const now = Date.now();
      if (now - clickedAt.current < 400) {
        clickedAt.current = 0;
        currentWidth.current = SIDEBAR_WIDTH;
        widthAnim.setValue(SIDEBAR_WIDTH);
        onResizeEndRef.current(SIDEBAR_WIDTH);
        return;
      }
      clickedAt.current = now;
      currentWidth.current = startWidth.current;
      widthAnim.setValue(startWidth.current);
    };
    return PanResponder.create({
      onStartShouldSetPanResponder: () => true,
      onMoveShouldSetPanResponder: () => true,
      onPanResponderTerminationRequest: () => false,
      onPanResponderGrant: () => {
        startWidth.current = currentWidth.current;
        pendingWidth.current = currentWidth.current;
        resizingRef.current = true;
        setResizing(true);
        lockDragCursor('col-resize');
      },
      onPanResponderMove: (_, gesture) => {
        const next = clamp(startWidth.current + gesture.dx);
        if (next === pendingWidth.current) return;
        pendingWidth.current = next;
        if (dragRaf.current === null) {
          dragRaf.current = requestAnimationFrame(flushWidth);
        }
      },
      onPanResponderRelease: (_, gesture) => finish(Math.abs(gesture.dx) > 2),
      onPanResponderTerminate: (_, gesture) => finish(Math.abs(gesture.dx) > 2),
    });
  }, [widthAnim]);

  const openMenu = useMemo(() => (workstream: Workstream, anchor: Rect) => setMenu({workstream, anchor}), []);
  const shown = menu && workstreams.find(item => item.id === menu.workstream.id);
  const run = (action: () => void) => () => { setMenu(null); action(); };

  return <Animated.View accessibilityLabel="Workstreams" style={[styles.sidebar, {width: widthAnim}]}>
    <View style={styles.head}>
      <Pressable {...noFocusRing} accessibilityRole="header" accessibilityLabel={folder.name} accessibilityHint="Double-click to rename" onPress={rename} style={styles.folder}>
        <Text selectable={false} numberOfLines={1} style={styles.folderName}>{folder.name}</Text>
      </Pressable>
      <Tip text={newTip}><IconButton icon="plus" label="New workstream" size={17} onPress={onCreate} /></Tip>
    </View>
    <ScrollView {...noFocusRing} style={styles.scroll} contentContainerStyle={styles.list} keyboardShouldPersistTaps="handled">
      {workstreams.map(item => {
        const focusedId = activeId ?? currentId;
        const isSelected = item.id === focusedId;
        const isVisible = !isSelected && (item.id === currentId || item.id === secondaryId);
        const isOpenInPane = item.id === currentId || item.id === secondaryId;
        return <Row key={item.id} workstream={item} selected={isSelected} visible={isVisible} draft={!isOpenInPane && hasDraft(item.id)}
          open={menu?.workstream.id === item.id} onOpen={onOpen} onMenu={openMenu} onDragMove={onDragMove} onDragEnd={onDragEnd} />;
      })}
    </ScrollView>
    {providers.some(provider => provider.signedIn || provider.wasConnected) ? <View style={styles.foot}>
      <LimitRings providers={providers} onAsk={onAskLimits} onOpen={onOpenProvider} />
    </View> : null}
    <View {...grip.panHandlers} {...hoverProps(setGripHovered)} accessibilityLabel="Resize workstreams" style={[styles.grip, cursorStyle('col-resize')]}>
      <View style={[styles.gripLine, (gripHovered || resizing) && {backgroundColor: colors.faint}]} />
    </View>
    {shown && menu ? <Popover anchor={{x: menu.anchor.x + menu.anchor.width - 190, y: menu.anchor.y, width: 190, height: menu.anchor.height}} width={190} offset={0}
      label={`Options for ${shown.name}`} onClose={() => setMenu(null)} style={styles.menu}>
      {onOpenSide && shown.id !== currentId && shown.id !== secondaryId ? (
        <MenuRow label="Open to the side" icon="splitView" onPress={run(() => onOpenSide(shown.id))} />
      ) : null}
      <MenuRow label="Rename…" icon="pencil" onPress={run(() => onRename(shown))} />
      {readable(shown) ? <MenuRow label="Mark as read" icon="check" onPress={run(() => onMarkRead(shown))} /> : null}
      <MenuRule />
      <MenuRow label="Remove…" icon="trash" danger onPress={run(() => onRemove(shown))} />
    </Popover> : null}
  </Animated.View>;
});

const useStyles = themed(colors => StyleSheet.create({
  sidebar: {zIndex: 1, backgroundColor: colors.panel, borderRightWidth: StyleSheet.hairlineWidth, borderColor: colors.hairline},
  head: {height: 44, flexDirection: 'row', alignItems: 'center', gap: 2, paddingLeft: 14, paddingRight: 8},
  folder: {flex: 1, minWidth: 0, height: 28, justifyContent: 'center'},
  folderName: {fontSize: 14, fontWeight: '600', color: colors.text},
  scroll: {flex: 1},
  list: {paddingHorizontal: 8, paddingBottom: 12, gap: 2},
  row: {height: 34, flexDirection: 'row', alignItems: 'center', gap: 8, paddingHorizontal: 10, borderRadius: 8},
  icon: {width: 16, height: 16},
  nameWrap: {flex: 1, minWidth: 0, flexDirection: 'row', alignItems: 'center'},
  name: {flexShrink: 1, minWidth: 0, fontSize: 13.5, color: colors.secondary},
  selectedName: {fontWeight: '500'},
  bold: {fontWeight: '600'},
  status: {flexDirection: 'row', alignItems: 'center', gap: 7},
  hidden: {opacity: 0},
  more: {position: 'absolute', top: 6, right: 5},
  moreButton: {width: 24, height: 22, borderRadius: 5, alignItems: 'center', justifyContent: 'center'},
  foot: {flexDirection: 'row', justifyContent: 'center', paddingTop: 10, paddingHorizontal: 14, paddingBottom: 14},
  grip: {position: 'absolute', top: 0, bottom: 0, right: -4, width: 8, zIndex: 6},
  gripLine: {position: 'absolute', top: 0, bottom: 0, left: 3, width: 2},
  menu: {paddingVertical: 6},
}));
