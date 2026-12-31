import React, {memo, useCallback, useEffect, useMemo, useRef, useState, type ReactNode, type RefObject} from 'react';
import {Pressable, StyleSheet, Text, View, type GestureResponderEvent, type LayoutChangeEvent, type StyleProp, type ViewStyle} from 'react-native';
import {aimsAt, placeMenu, placeSubmenu, type Point, type Side, type Size} from './aim';
import {Appear} from './motion';
import {themed, useTheme} from './theme';
import {useEscape} from './escape';
import {hoverProps, onWindowBlur, pointerAt, secondaryProps, useCursorOver, useSuspendDragRegion, web} from './host';
import {Icon, type IconName} from './Icon';
import {measure, Portal, useViewport, type Rect} from './Portal';

export {measure, pointed, rowMenu, type Rect} from './Portal';

/**
 * All of the window behind what is open over it: a press there closes that immediately (including fast clicks,
 * drags, and secondary clicks), the title-bar drag band steps aside synchronously so controls near the top edge
 * stay clickable, and the pointer is an arrow while it is open, whatever text lies under it.
 */
export function Backdrop({label, onPress, onPressEvent, style}: {
  label: string; onPress: () => void; onPressEvent?: (event: GestureResponderEvent) => void; style?: StyleProp<ViewStyle>;
}) {
  useSuspendDragRegion(true);
  const over = useCursorOver('panel');
  const dismissed = useRef(false);
  const dismiss = (event?: GestureResponderEvent) => {
    if (dismissed.current) return;
    dismissed.current = true;
    if (onPressEvent && event) onPressEvent(event);
    else onPress();
  };
  const immediatePress = web ? ({delayPressIn: 0} as object) : {unstable_pressDelay: 0};
  return <View {...over} style={StyleSheet.absoluteFill}>
    <Pressable accessibilityLabel={label} focusable={false} style={[StyleSheet.absoluteFill, style]}
      {...immediatePress} onPressIn={dismiss} onPress={dismiss} {...secondaryProps(() => dismiss())} />
  </View>;
}

export type PopoverProps = {
  anchor: Rect; width: number; above?: boolean; left?: boolean; offset?: number; label: string; passive?: boolean;
  /** A small arrow on the panel's top edge, pointing up at the middle of the anchor, as a title bar menu has. */
  notch?: boolean;
  /** Opens immediately without an entrance animation (for frequent keyboard shortcuts). */
  instant?: boolean;
  onClose: () => void;
  /** Optional handler receiving the press event when the backdrop is clicked (for nested menus). */
  onBackdropPress?: (event: GestureResponderEvent) => void;
  style?: StyleProp<ViewStyle>; children: ReactNode;
};

/** Popover chrome rendered inside an already-open Portal layer. */
export function PopoverSheet({anchor, width, above, left: placeLeft, offset = 8, label, passive, notch, instant, onClose, onBackdropPress, style, children}: PopoverProps) {
  const styles = useStyles();
  const viewport = useViewport();
  useEscape(onClose, !passive);
  useEffect(() => (passive ? undefined : onWindowBlur(onClose)), [passive, onClose]);
  const {x: ax, y: ay} = anchor;
  const clampedWidth = Math.min(width, Math.max(180, viewport.width - 16));
  const left = placeLeft
    ? Math.max(8, Math.min(ax - offset - clampedWidth, Math.max(8, viewport.width - clampedWidth - 8)))
    : Math.max(8, Math.min(ax, Math.max(8, viewport.width - clampedWidth - 8)));
  const [height, setHeight] = useState(0);
  const onLayout = useCallback((event: LayoutChangeEvent) => setHeight(Math.ceil(event.nativeEvent.layout.height)), []);
  const {above: upward, ...placed} = placeMenu({y: ay, height: anchor.height}, height, viewport.height, !!above, offset);
  const place: ViewStyle = placeLeft
    ? {bottom: Math.max(8, Math.min(viewport.height - (ay + anchor.height), Math.max(8, viewport.height - 64))), left}
    : {...placed, left};
  const originX = Math.max(12, Math.min(clampedWidth - 12, Math.round(ax + anchor.width / 2 - left)));
  const origin = placeLeft ? '100% 100%' : `${originX}px ${upward ? '100%' : '0%'}`;
  return <>
    {!passive && <Backdrop label="Close menu" onPress={onClose} onPressEvent={onBackdropPress} />}
    <Appear pointerEvents={passive ? 'none' : 'auto'} origin={origin} offsetY={placeLeft ? 0 : upward ? 4 : -4} instant={instant} onLayout={onLayout} accessibilityRole="menu" accessibilityLabel={label} style={[styles.panel, place, {width: clampedWidth}, style]}>
      {notch && !upward && !placeLeft && <View style={[styles.notch, {left: Math.max(12, Math.min(clampedWidth - 24, ax + anchor.width / 2 - left - 6))}]} />}
      {children}
    </Appear>
  </>;
}

/**
 * A panel over the window beside `anchor`, closed by a click outside it or by Escape. `above` opens it upward, as
 * from the composer; `left` opens it to the left of `anchor` with its bottom aligned to `anchor`. A `passive` one
 * (the card of a usage limit) leaves clicks and keys to what is under it.
 */
export function Popover(props: PopoverProps) {
  return <Portal><PopoverSheet {...props} /></Portal>;
}

/** A Control-click, which a Mac takes as the secondary click. */
export function isControlClick(event: GestureResponderEvent): boolean {
  return !!(event.nativeEvent as typeof event.nativeEvent & {ctrlKey?: boolean}).ctrlKey;
}

/** A row of a menu: an optional icon in the left column, its label, and what sits at its right. */
export const MenuRow = memo(function MenuRow({label, icon, selected, danger, right, onPress, onSecondary, accessibilityLabel}: {
  label: string; icon?: IconName | null; selected?: boolean; danger?: boolean; right?: ReactNode | ((hovered: boolean) => ReactNode);
  onPress: () => void; onSecondary?: () => void; accessibilityLabel?: string;
}) {
  const {colors} = useTheme(); const styles = useStyles();
  const [hovered, setHovered] = useState(false);
  const hover = useMemo(() => hoverProps(setHovered), []);
  return <View {...hover}>
    <Pressable accessibilityRole="menuitem" accessibilityLabel={accessibilityLabel ?? label} accessibilityState={{selected}}
      onPress={event => (onSecondary && isControlClick(event) ? onSecondary() : onPress())}
      onLongPress={onSecondary} {...secondaryProps(onSecondary)}
      style={[styles.row, typeof right === 'function' && {paddingRight: 58}, (selected || hovered) && {backgroundColor: selected ? colors.menuSelected : colors.menuField}]}>
      <View style={styles.rowIcon}>{icon ? <Icon name={icon} color={danger ? colors.danger : colors.secondary} size={15} /> : null}</View>
      <Text numberOfLines={1} selectable={false} style={[styles.rowText, danger && {color: colors.danger}]}>{label}</Text>
      {typeof right === 'function' ? null : right}
    </Pressable>
    {/* Beside the row rather than in it, so a press on it is not also a press on the row. */}
    {typeof right === 'function' && <View style={styles.accessory} pointerEvents="box-none">{right(hovered)}</View>}
  </View>;
});

export function MenuRule() {
  const styles = useStyles();
  return <View style={styles.rule} />;
}

/** How long the pointer stays on a row it crossed on its way to a submenu before that row takes over. */
const AIM_DELAY = 250;

/** The submenu that is open: whose row it belongs to, and where it is in the top layer. */
export type OpenSubmenu = {id: string; side: Side; left: number; top: number; size: Size};

/** A row's submenu: the row it opens beside, or null for a row that has none and closes the one open. */
type SubmenuRow = RefObject<View | null> | null;

/**
 * The submenu that opens beside a menu's row: pointing at a row, or clicking it, opens that row's submenu level
 * with it. While the pointer heads for the open submenu across other rows (`aimsAt`), a row it lands on takes over
 * only if the pointer is still on it a moment later; a click on any row takes over at once. The pointer is sampled
 * as it enters each row, which is all a desktop host tells. `sizeOf` tells how big a row's submenu is.
 */
export function useSubmenuAim(sizeOf: (id: string) => Size) {
  const viewport = useViewport();
  const [shown, setShown] = useState<{id: string; row: Rect} | null>(null);
  const open: OpenSubmenu | null = shown ? {id: shown.id, size: sizeOf(shown.id), ...placeSubmenu(shown.row, sizeOf(shown.id), viewport)} : null;
  const latest = useRef({open, height: viewport.height});
  latest.current = {open, height: viewport.height};
  const [aim] = useState(() => {
    // The row whose submenu is open or being measured, the row under the pointer, and where the pointer entered a row last.
    let wanted: string | null = null;
    let under: string | null = null;
    let last: Point | null = null;
    let timer: ReturnType<typeof setTimeout> | null = null;
    let asked = 0;
    let live = true;
    const wait = () => { if (timer !== null) { clearTimeout(timer); timer = null; } };
    const close = () => {
      wait();
      wanted = null; asked += 1;
      setShown(null);
    };
    const activate = (id: string, row: SubmenuRow) => {
      wait();
      if (!row) { if (wanted !== null) close(); return; }
      if (wanted === id) return;
      wanted = id;
      const ask = ++asked;
      // Only the latest row asked for opens, and nothing once the menu is gone; a row gone meanwhile closes it.
      measure(row).then(rect => {
        if (!live || ask !== asked) return;
        if (rect.width > 0) setShown({id, row: rect});
        else close();
      });
    };
    const enter = (id: string, row: SubmenuRow, event: unknown) => {
      const from = last; const to = pointerAt(event, latest.current.height);
      last = to; under = id;
      wait();
      if (wanted === (row ? id : null)) return;
      // Heading for the open submenu, or no telling where the pointer is: the row waits. Otherwise it takes over now.
      const target = latest.current.open;
      const aiming = !!target && (!to || (!!from
        && aimsAt(from, to, {x: target.left, y: target.top, width: target.size.width, height: target.size.height}, target.side)));
      if (!aiming) { activate(id, row); return; }
      timer = setTimeout(() => { timer = null; if (under === id) activate(id, row); }, AIM_DELAY);
    };
    return {
      close,
      /** What a row's `hoverProps` call: `row` is the view its submenu opens beside, or null when it has none. */
      pointer: (id: string, row: SubmenuRow) => (over: boolean, event?: unknown) => {
        if (over) enter(id, row, event);
        else if (under === id) under = null;
      },
      /** A click on a row, which opens its submenu at once whatever the pointer was doing. */
      press: (id: string, row: SubmenuRow) => { under = id; activate(id, row); },
      /** The pointer reached the submenu: what it crossed on the way stays shut, and a row it goes back to opens at once. */
      reached: () => { wait(); last = null; under = null; },
      mount: () => { live = true; return () => { live = false; wait(); }; },
    };
  });
  useEffect(aim.mount, [aim]);
  return {open, pointer: aim.pointer, press: aim.press, reached: aim.reached, close: aim.close};
}

export type SubmenuAim = ReturnType<typeof useSubmenuAim>;

/** The panel of the open submenu, where `useSubmenuAim` put it: it grows in as it first opens, then moves at once from row to row. */
export function SubmenuPanel({open, label, onReach, children}: {open: OpenSubmenu; label: string; onReach: () => void; children: ReactNode}) {
  const styles = useStyles();
  const hover = useMemo(() => hoverProps(over => { if (over) onReach(); }), [onReach]);
  return <Appear {...hover} origin={open.side === 'right' ? '0% 0%' : '100% 0%'} accessibilityRole="menu" accessibilityLabel={label}
    style={[styles.panel, {left: open.left, top: open.top, width: open.size.width}]}>
    {children}
  </Appear>;
}

const useStyles = themed(colors => StyleSheet.create({
  panel: {position: 'absolute', backgroundColor: colors.menu, borderRadius: 12, borderWidth: StyleSheet.hairlineWidth, borderColor: colors.menuBorder,
    shadowColor: colors.shadow, shadowOpacity: 0.18, shadowRadius: 24, shadowOffset: {width: 0, height: 10}, paddingVertical: 8},
  notch: {position: 'absolute', top: -6.5, width: 12, height: 12, backgroundColor: colors.menu, transform: [{rotate: '45deg'}],
    borderTopWidth: StyleSheet.hairlineWidth, borderLeftWidth: StyleSheet.hairlineWidth, borderColor: colors.menuBorder, borderTopLeftRadius: 2},
  row: {height: 29, marginHorizontal: 8, borderRadius: 6, flexDirection: 'row', alignItems: 'center', paddingRight: 11},
  accessory: {position: 'absolute', right: 14, top: 0, bottom: 0, justifyContent: 'center'},
  rowIcon: {width: 30, alignItems: 'center', justifyContent: 'center', paddingLeft: 2},
  rowText: {flex: 1, fontSize: 15, color: colors.text},
  rule: {height: StyleSheet.hairlineWidth, backgroundColor: colors.menuBorder, marginHorizontal: 8, marginVertical: 7},
}));
