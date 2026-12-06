import React, {useState, type ReactNode, type RefObject} from 'react';
import {Pressable, StyleSheet, Text, View, useWindowDimensions, type GestureResponderEvent, type StyleProp, type ViewStyle} from 'react-native';
import {themed, useTheme} from './theme';
import {useEscape} from './escape';
import {hoverProps, secondaryProps} from './host';
import {Icon, type IconName} from './Icon';
import {appleKeys} from './keys';
import {Portal} from './Portal';
import {shortcutLabel} from './shortcuts';

export type Rect = {x: number; y: number; width: number; height: number};

/** Where a view is in the window, for a popover to open beside it. */
export function measure(ref: RefObject<View | null>): Promise<Rect> {
  return new Promise(resolve => {
    if (!ref.current) { resolve({x: 0, y: 0, width: 0, height: 0}); return; }
    ref.current.measureInWindow((x, y, width, height) => resolve({x, y, width, height}));
  });
}

type PopoverProps = {
  anchor: Rect; width: number; above?: boolean; offset?: number; label: string; passive?: boolean;
  /** A small arrow on the panel's top edge, pointing up at the middle of the anchor, as a title bar menu has. */
  notch?: boolean; onClose: () => void;
  style?: StyleProp<ViewStyle>; children: ReactNode;
};

/** Popover chrome rendered inside an already-open Portal layer. */
export function PopoverSheet({anchor, width, above, offset = 8, label, passive, notch, onClose, style, children}: PopoverProps) {
  const styles = useStyles();
  const screen = useWindowDimensions();
  useEscape(onClose, !passive);
  const left = Math.max(8, Math.min(anchor.x, screen.width - width - 8));
  const place: ViewStyle = above ? {bottom: screen.height - anchor.y + offset, left} : {top: anchor.y + anchor.height + offset, left};
  return <>
    {!passive && <Pressable accessibilityLabel="Close menu" style={StyleSheet.absoluteFill} onPress={onClose} focusable={false} />}
    <View accessibilityRole="menu" accessibilityLabel={label} style={[styles.panel, place, {width}, style]}>
      {notch && !above && <View style={[styles.notch, {left: Math.max(12, Math.min(width - 24, anchor.x + anchor.width / 2 - left - 6))}]} />}
      {children}
    </View>
  </>;
}

/**
 * A panel over the window beside `anchor`, closed by a click outside it or by Escape. `above` opens it upward, as
 * from the composer. A `passive` one (the mention list) leaves clicks and keys to the field that opened it.
 */
export function Popover(props: PopoverProps) {
  return <Portal><PopoverSheet {...props} /></Portal>;
}

/** A Control-click, which a Mac takes as the secondary click. */
export function isControlClick(event: GestureResponderEvent): boolean {
  return !!(event.nativeEvent as typeof event.nativeEvent & {ctrlKey?: boolean}).ctrlKey;
}

/** A row of a menu: an optional icon in the left column, its label, and what sits at its right. */
export function MenuRow({label, icon, selected, danger, right, onPress, onSecondary, accessibilityLabel}: {
  label: string; icon?: IconName | null; selected?: boolean; danger?: boolean; right?: ReactNode | ((hovered: boolean) => ReactNode);
  onPress: () => void; onSecondary?: () => void; accessibilityLabel?: string;
}) {
  const {colors} = useTheme(); const styles = useStyles();
  const [hovered, setHovered] = useState(false);
  return <View {...hoverProps(setHovered)}>
    <Pressable accessibilityRole="menuitem" accessibilityLabel={accessibilityLabel ?? label} accessibilityState={{selected}}
      onPress={event => (onSecondary && isControlClick(event) ? onSecondary() : onPress())}
      onLongPress={onSecondary} {...secondaryProps(onSecondary)}
      style={[styles.row, typeof right === 'function' && {paddingRight: 46}, (selected || hovered) && {backgroundColor: selected ? colors.menuSelected : colors.menuField}]}>
      <View style={styles.rowIcon}>{icon ? <Icon name={icon} color={danger ? colors.danger : colors.secondary} size={15} /> : null}</View>
      <Text numberOfLines={1} selectable={false} style={[styles.rowText, danger && {color: colors.danger}]}>{label}</Text>
      {typeof right === 'function' ? null : right}
    </Pressable>
    {/* Beside the row rather than in it, so a press on it is not also a press on the row. */}
    {typeof right === 'function' && <View style={styles.accessory} pointerEvents="box-none">{right(hovered)}</View>}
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
  accessory: {position: 'absolute', right: 19, top: 0, bottom: 0, justifyContent: 'center'},
  rowIcon: {width: 30, alignItems: 'center', justifyContent: 'center', paddingLeft: 2},
  rowText: {flex: 1, fontSize: 15, color: colors.text},
  accelerator: {fontSize: 13, color: colors.muted, marginLeft: 8},
  rule: {height: StyleSheet.hairlineWidth, backgroundColor: colors.menuBorder, marginHorizontal: 8, marginVertical: 7},
  heading: {fontSize: 12, fontWeight: '500', letterSpacing: 0.6, color: colors.muted, marginLeft: 16, marginTop: 17, marginBottom: 7},
}));
