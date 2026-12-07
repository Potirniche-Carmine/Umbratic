import React, {memo, useEffect, useMemo, useRef, useState, type ReactNode, type RefObject} from 'react';
import {Pressable, StyleSheet, Text, View, type GestureResponderEvent, type StyleProp, type ViewStyle} from 'react-native';
import {Appear} from './motion';
import {themed, useTheme} from './theme';
import {useEscape} from './escape';
import {cursorStyle, hoverProps, noFocusRing, secondaryProps, useCursorOver, useHoverCursor, useSuspendDragRegion} from './host';
import {Icon, type IconName} from './Icon';
import {appleKeys} from './keys';
import {Portal, useViewport} from './Portal';
import {shortcutLabel} from './shortcuts';

export type Rect = {x: number; y: number; width: number; height: number};

/** Where a view is in the window, for a popover to open beside it. */
export function measure(ref: RefObject<View | null>): Promise<Rect> {
  return new Promise(resolve => {
    const node = ref.current as (View & {measureInWindow?: (cb: (x: number, y: number, w: number, h: number) => void) => void}) | null;
    if (!node || typeof node.measureInWindow !== 'function') { resolve({x: 0, y: 0, width: 0, height: 0}); return; }
    node.measureInWindow((x, y, width, height) => resolve({
      x: Number.isFinite(x) ? x : 0,
      y: Number.isFinite(y) ? y : 0,
      width: Number.isFinite(width) ? width : 0,
      height: Number.isFinite(height) ? height : 0,
    }));
  });
}

/**
 * All of the window behind what is open over it: a click there closes that, the title-bar drag band steps aside so
 * controls near the top edge stay clickable, and the pointer is an arrow while it is open, whatever text lies under it.
 */
export function Backdrop({label, onPress, style}: {label: string; onPress: () => void; style?: StyleProp<ViewStyle>}) {
  useSuspendDragRegion(true);
  const over = useCursorOver('panel');
  return <View {...over} style={StyleSheet.absoluteFill}>
    <Pressable accessibilityLabel={label} focusable={false} style={[StyleSheet.absoluteFill, style]} onPress={onPress} />
  </View>;
}

export type PopoverProps = {
  anchor: Rect; width: number; above?: boolean; offset?: number; label: string; passive?: boolean;
  /** A small arrow on the panel's top edge, pointing up at the middle of the anchor, as a title bar menu has. */
  notch?: boolean;
  /** Opens immediately without an entrance animation (for frequent keyboard shortcuts). */
  instant?: boolean;
  onClose: () => void;
  style?: StyleProp<ViewStyle>; children: ReactNode;
};

/** Popover chrome rendered inside an already-open Portal layer. */
export function PopoverSheet({anchor, width, above, offset = 8, label, passive, notch, instant, onClose, style, children}: PopoverProps) {
  const styles = useStyles();
  const viewport = useViewport();
  useEscape(onClose, !passive);
  const ax = anchor.x - viewport.offsetX;
  const ay = anchor.y - viewport.offsetY;
  const clampedWidth = Math.min(width, Math.max(180, viewport.width - 16));
  const left = Math.max(8, Math.min(ax, Math.max(8, viewport.width - clampedWidth - 8)));
  const place: ViewStyle = above
    ? {bottom: Math.max(8, Math.min(viewport.height - ay + offset, Math.max(8, viewport.height - 64))), left}
    : {top: Math.max(8, Math.min(ay + anchor.height + offset, Math.max(8, viewport.height - 64))), left};
  const originX = Math.max(12, Math.min(clampedWidth - 12, Math.round(ax + anchor.width / 2 - left)));
  const origin = `${originX}px ${above ? '100%' : '0%'}`;
  return <>
    {!passive && <Backdrop label="Close menu" onPress={onClose} />}
    <Appear origin={origin} offsetY={above ? 4 : -4} instant={instant} accessibilityRole="menu" accessibilityLabel={label} style={[styles.panel, place, {width: clampedWidth}, style]}>
      {notch && !above && <View style={[styles.notch, {left: Math.max(12, Math.min(clampedWidth - 24, ax + anchor.width / 2 - left - 6))}]} />}
      {children}
    </Appear>
  </>;
}

/**
 * A panel over the window beside `anchor`, closed by a click outside it or by Escape. `above` opens it upward, as
 * from the composer. A `passive` one (the card of a usage limit) leaves clicks and keys to what is under it.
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

/**
 * What sits at the right of a row that has options of its own: the three dots, there while the row is pointed at,
 * and after them the row's `status` (a check, a dot) in a place of its own, so nothing moves when the dots come and
 * go. The dots open a small menu beside them with `children`, as does `open` set by a secondary click on the row.
 */
export function RowOptions({name, hovered, open, onOpen, onClose, status, children}: {
  name: string; hovered: boolean; open: boolean; onOpen: () => void; onClose: () => void; status?: ReactNode; children: ReactNode;
}) {
  const {colors} = useTheme(); const styles = useStyles();
  const more = useRef<View>(null);
  const [over, setOver] = useState(false);
  const [anchor, setAnchor] = useState<Rect | null>(null);
  const shown = hovered || open;
  useHoverCursor('pointer', over && shown);
  useEffect(() => {
    if (!open) { setAnchor(null); return; }
    let wanted = true;
    measure(more).then(rect => { if (wanted) setAnchor(rect); });
    return () => { wanted = false; };
  }, [open]);
  return <View style={styles.options} pointerEvents="box-none">
    <View ref={more} collapsable={false} pointerEvents={shown ? 'auto' : 'none'} style={{opacity: shown ? 1 : 0}}>
      <Pressable {...noFocusRing} accessibilityRole="button" accessibilityLabel={`Options for ${name}`} accessibilityState={{expanded: open}} hitSlop={4}
        onPress={onOpen} onHoverIn={() => setOver(true)} onHoverOut={() => setOver(false)}
        style={({pressed}) => [styles.more, cursorStyle('pointer'), (over || open) && {backgroundColor: colors.menuSelected}, pressed && {opacity: 0.7}]}>
        <Icon name="more" color={colors.secondary} size={15} />
      </Pressable>
    </View>
    <View style={styles.status} pointerEvents="none">{status}</View>
    {open && anchor && <Popover anchor={anchor} width={172} offset={4} label={`Options for ${name}`} onClose={onClose} style={styles.sub}>{children}</Popover>}
  </View>;
}

/** A menu row's shortcut, at its right, as a Mac menu shows it. */
export function Accelerator({chord}: {chord: string | null}) {
  const styles = useStyles();
  return chord ? <Text selectable={false} style={styles.accelerator}>{shortcutLabel(chord, appleKeys())}</Text> : null;
}

export function MenuRule() {
  const styles = useStyles();
  return <View style={styles.rule} />;
}

export function MenuHeading({children}: {children: string}) {
  const styles = useStyles();
  return <Text selectable={false} style={styles.heading}>{children}</Text>;
}

const useStyles = themed(colors => StyleSheet.create({
  panel: {position: 'absolute', backgroundColor: colors.menu, borderRadius: 12, borderWidth: StyleSheet.hairlineWidth, borderColor: colors.menuBorder,
    shadowColor: colors.shadow, shadowOpacity: 0.18, shadowRadius: 24, shadowOffset: {width: 0, height: 10}, paddingVertical: 8},
  notch: {position: 'absolute', top: -6.5, width: 12, height: 12, backgroundColor: colors.menu, transform: [{rotate: '45deg'}],
    borderTopWidth: StyleSheet.hairlineWidth, borderLeftWidth: StyleSheet.hairlineWidth, borderColor: colors.menuBorder, borderTopLeftRadius: 2},
  row: {height: 29, marginHorizontal: 8, borderRadius: 6, flexDirection: 'row', alignItems: 'center', paddingRight: 11},
  accessory: {position: 'absolute', right: 14, top: 0, bottom: 0, justifyContent: 'center'},
  options: {flexDirection: 'row', alignItems: 'center', gap: 4},
  more: {width: 22, height: 20, borderRadius: 5, alignItems: 'center', justifyContent: 'center'},
  status: {width: 18, height: 20, alignItems: 'center', justifyContent: 'center'},
  sub: {paddingVertical: 5, borderRadius: 10},
  rowIcon: {width: 30, alignItems: 'center', justifyContent: 'center', paddingLeft: 2},
  rowText: {flex: 1, fontSize: 15, color: colors.text},
  accelerator: {fontSize: 13, color: colors.muted, marginLeft: 8},
  rule: {height: StyleSheet.hairlineWidth, backgroundColor: colors.menuBorder, marginHorizontal: 8, marginVertical: 7},
  heading: {fontSize: 12.5, fontWeight: '500', color: colors.muted, marginLeft: 18, marginTop: 14, marginBottom: 6},
}));
