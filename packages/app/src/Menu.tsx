import React, {memo, useEffect, useMemo, useRef, useState, type ReactNode} from 'react';
import {Pressable, StyleSheet, Text, View, type GestureResponderEvent, type StyleProp, type ViewStyle} from 'react-native';
import {Appear} from './motion';
import {themed, useTheme} from './theme';
import {useEscape} from './escape';
import {hoverProps, onWindowBlur, secondaryProps, useCursorOver, useSuspendDragRegion, web} from './host';
import {Icon, type IconName} from './Icon';
import {Portal, useViewport, type Rect} from './Portal';

export {measure, type Rect} from './Portal';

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
  const place: ViewStyle = placeLeft
    ? {bottom: Math.max(8, Math.min(viewport.height - (ay + anchor.height), Math.max(8, viewport.height - 64))), left}
    : above
      ? {bottom: Math.max(8, Math.min(viewport.height - ay + offset, Math.max(8, viewport.height - 64))), left}
      : {top: Math.max(8, Math.min(ay + anchor.height + offset, Math.max(8, viewport.height - 64))), left};
  const originX = Math.max(12, Math.min(clampedWidth - 12, Math.round(ax + anchor.width / 2 - left)));
  const origin = placeLeft ? '100% 100%' : `${originX}px ${above ? '100%' : '0%'}`;
  return <>
    {!passive && <Backdrop label="Close menu" onPress={onClose} onPressEvent={onBackdropPress} />}
    <Appear pointerEvents={passive ? 'none' : 'auto'} origin={origin} offsetY={placeLeft ? 0 : above ? 4 : -4} instant={instant} accessibilityRole="menu" accessibilityLabel={label} style={[styles.panel, place, {width: clampedWidth}, style]}>
      {notch && !above && !placeLeft && <View style={[styles.notch, {left: Math.max(12, Math.min(clampedWidth - 24, ax + anchor.width / 2 - left - 6))}]} />}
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
