import React, {forwardRef, useEffect, useRef, useState, type ReactNode} from 'react';
import {Animated, Easing, Pressable, StyleSheet, Text, View, type PressableProps, type StyleProp, type ViewStyle} from 'react-native';
import {mono} from './colors';
import {themed, useTheme} from './theme';
import {cursorStyle, desktop, hoverProps, noFocusRing, useHoverCursor, web} from './host';
import {Icon, type IconName} from './Icon';
import {measure, type Rect} from './Menu';
import {Portal} from './Portal';

/** Smoothly animates a numeric value on state changes (hover, press, toggle) across all hosts. */
function useSpringValue(target: number, duration = 110): Animated.Value {
  const value = useRef(new Animated.Value(target)).current;
  useEffect(() => {
    Animated.timing(value, {toValue: target, duration, easing: Easing.out(Easing.cubic), useNativeDriver: false}).start();
  }, [value, target, duration]);
  return value;
}

/** A chevron that nudges slightly right on hover to show a row or card is clickable. */
export function AnimatedChevron({hovered, color, activeColor, size = 13, stroke = 1.8}: {
  hovered: boolean; color: string; activeColor?: string; size?: number; stroke?: number;
}) {
  const shift = useSpringValue(hovered ? 3 : 0, 120);
  return <Animated.View style={{transform: [{translateX: shift}]}}>
    <Icon name="chevronRight" color={hovered && activeColor ? activeColor : color} size={size} stroke={stroke} />
  </Animated.View>;
}

/** A button with a word on it. `primary` is black with white text, as the send button; `quiet` has no fill. */
export function Button({label, onPress, primary, quiet, danger, disabled, icon, style, accessibilityLabel}: {
  label: string; onPress: () => void; primary?: boolean; quiet?: boolean; danger?: boolean; disabled?: boolean;
  icon?: IconName; style?: StyleProp<ViewStyle>; accessibilityLabel?: string;
}) {
  const {colors} = useTheme(); const styles = useStyles();
  const [hovered, setHovered] = useState(false);
  const [pressed, setPressed] = useState(false);
  useHoverCursor('pointer', hovered && !disabled);
  const scale = useSpringValue(disabled ? 1 : pressed ? 0.97 : hovered ? 1.015 : 1, pressed ? 70 : 115);
  const text = primary ? colors.onInk : danger ? colors.danger : colors.text;
  return <Animated.View style={{transform: [{scale}]}}>
    <Pressable {...noFocusRing} accessibilityRole="button" accessibilityLabel={accessibilityLabel ?? label} accessibilityState={{disabled}} disabled={disabled}
      onPress={onPress} onHoverIn={() => setHovered(true)} onHoverOut={() => setHovered(false)}
      onPressIn={() => setPressed(true)} onPressOut={() => setPressed(false)}
      style={[styles.button, cursorStyle(disabled ? 'default' : 'pointer'),
        primary ? styles.primary : quiet ? styles.quiet : styles.secondary,
        hovered && !disabled && (primary ? {opacity: 0.9} : quiet ? {backgroundColor: colors.fill} : {backgroundColor: colors.fill, borderColor: colors.muted}),
        pressed && !disabled && {opacity: 0.8}, disabled && styles.disabled, style]}>
      {icon && <Icon name={icon} color={text} size={14} />}
      <Text selectable={false} numberOfLines={1} style={[styles.label, {color: text}]}>{label}</Text>
    </Pressable>
  </Animated.View>;
}

/** A small square button with only an icon. */
export function IconButton({icon, label, onPress, size = 16, color, active, style}: {
  icon: IconName; label: string; onPress: () => void; size?: number; color?: string; active?: boolean; style?: StyleProp<ViewStyle>;
}) {
  const {colors} = useTheme(); const styles = useStyles();
  const [hovered, setHovered] = useState(false);
  const [pressed, setPressed] = useState(false);
  useHoverCursor('pointer', hovered);
  const scale = useSpringValue(pressed ? 0.92 : hovered ? 1.06 : 1, pressed ? 70 : 110);
  return <Animated.View style={{transform: [{scale}]}}>
    <Pressable {...noFocusRing} accessibilityRole="button" accessibilityLabel={label} accessibilityState={active === undefined ? undefined : {selected: active}} onPress={onPress} hitSlop={6}
      onHoverIn={() => setHovered(true)} onHoverOut={() => setHovered(false)}
      onPressIn={() => setPressed(true)} onPressOut={() => setPressed(false)}
      style={[styles.iconButton, cursorStyle('pointer'), (hovered || active) && {backgroundColor: colors.fill}, pressed && {opacity: 0.72}, style]}>
      <Icon name={icon} color={color ?? (active || hovered ? colors.text : colors.muted)} size={size} />
    </Pressable>
  </Animated.View>;
}

/** An on/off switch with its label at the left. */
export function Toggle({label, value, onChange}: {label: string; value: boolean; onChange: (value: boolean) => void}) {
  const styles = useStyles();
  const [hovered, setHovered] = useState(false);
  useHoverCursor('pointer', hovered);
  const slide = useSpringValue(value ? 15 : 0, 130);
  return <Pressable {...noFocusRing} accessibilityRole="switch" accessibilityLabel={label} accessibilityState={{checked: value}} onPress={() => onChange(!value)}
    onHoverIn={() => setHovered(true)} onHoverOut={() => setHovered(false)}
    style={({pressed}) => [styles.toggleRow, cursorStyle('pointer'), pressed && {opacity: 0.78}]}>
    <Text selectable={false} style={styles.toggleLabel}>{label}</Text>
    <View style={[styles.track, value && styles.trackOn, hovered && {opacity: 0.9}]}>
      <Animated.View style={[styles.knob, {transform: [{translateX: slide}]}]} />
    </View>
  </Pressable>;
}

/** The switch alone, for a row that names it elsewhere; `label` is what a screen reader says. */
export function Switch({label, value, onChange}: {label: string; value: boolean; onChange: (value: boolean) => void}) {
  const styles = useStyles();
  const [hovered, setHovered] = useState(false);
  useHoverCursor('pointer', hovered);
  const slide = useSpringValue(value ? 15 : 0, 130);
  return <Pressable {...noFocusRing} accessibilityRole="switch" accessibilityLabel={label} accessibilityState={{checked: value}} onPress={() => onChange(!value)} hitSlop={4}
    onHoverIn={() => setHovered(true)} onHoverOut={() => setHovered(false)}
    style={({pressed}) => [styles.track, cursorStyle('pointer'), value && styles.trackOn, hovered && {opacity: 0.9}, pressed && {opacity: 0.75}]}>
    <Animated.View style={[styles.knob, {transform: [{translateX: slide}]}]} />
  </Pressable>;
}

/** Text in a monospace box with a Copy button: a command to run in a terminal. */
export function CommandBox({command, onCopy, label}: {command: string; onCopy: () => void; label?: string}) {
  const styles = useStyles();
  const [copied, setCopied] = useState(false);
  const timer = useRef<ReturnType<typeof setTimeout> | undefined>(undefined);
  useEffect(() => () => { if (timer.current !== undefined) clearTimeout(timer.current); }, []);
  const copy = () => {
    onCopy();
    setCopied(true);
    if (timer.current !== undefined) clearTimeout(timer.current);
    timer.current = setTimeout(() => setCopied(false), 1600);
  };
  return <View style={styles.command}>
    <Text selectable {...noFocusRing} style={styles.commandText}>{command}</Text>
    <Button label={copied ? 'Copied' : 'Copy'} icon={copied ? 'check' : 'copy'} quiet onPress={copy} accessibilityLabel={`Copy ${label ?? command}`} style={styles.copy} />
  </View>;
}

const useStyles = themed(colors => StyleSheet.create({
  button: {flexDirection: 'row', alignItems: 'center', justifyContent: 'center', gap: 6, height: 30, paddingHorizontal: 12, borderRadius: 8},
  primary: {backgroundColor: colors.ink},
  secondary: {backgroundColor: colors.raised, borderWidth: StyleSheet.hairlineWidth, borderColor: colors.inputBorder},
  quiet: {backgroundColor: 'transparent'},
  disabled: {opacity: 0.4},
  label: {fontSize: 13, fontWeight: '500'},
  iconButton: {width: 28, height: 28, borderRadius: 7, alignItems: 'center', justifyContent: 'center'},
  toggleRow: {flexDirection: 'row', alignItems: 'center', gap: 10},
  toggleLabel: {flex: 1, fontSize: 13, color: colors.text},
  track: {width: 36, height: 21, borderRadius: 11, backgroundColor: colors.track, padding: 2, flexDirection: 'row', alignItems: 'center', justifyContent: 'flex-start',
    borderWidth: StyleSheet.hairlineWidth, borderColor: colors.inputBorder},
  trackOn: {backgroundColor: colors.pass, borderColor: colors.pass},
  knob: {width: 16, height: 16, borderRadius: 8, backgroundColor: colors.knob,
    shadowColor: colors.shadow, shadowOpacity: 0.22, shadowRadius: 2, shadowOffset: {width: 0, height: 1}},
  command: {flexDirection: 'row', alignItems: 'center', gap: 6, backgroundColor: colors.code, borderRadius: 8, paddingLeft: 10, paddingVertical: 3, paddingRight: 3},
  commandText: {flex: 1, fontFamily: mono, fontSize: 12.5, color: colors.text},
  copy: {height: 26, paddingHorizontal: 8},
  segments: {flexDirection: 'row', backgroundColor: colors.fill, borderRadius: 8, padding: 2},
  segment: {flex: 1, height: 26, paddingHorizontal: 10, alignItems: 'center', justifyContent: 'center', borderRadius: 6},
  segmentOn: {backgroundColor: colors.raised, shadowColor: colors.shadow, shadowOpacity: 0.08, shadowRadius: 2, shadowOffset: {width: 0, height: 1}},
  segmentText: {fontSize: 12.5, color: colors.secondary},
  segmentTextOn: {color: colors.text, fontWeight: '500'},
  tip: {position: 'absolute', width: 220, alignItems: 'center'},
  tipText: {fontSize: 12, color: colors.onInk, backgroundColor: colors.ink, borderRadius: 6, paddingHorizontal: 8, paddingVertical: 4, overflow: 'hidden'},
}));

/**
 * A short row of choices, one of them on: the team editor's access, and the choices in Settings. `label` names the
 * group for a screen reader.
 */
export function Segmented<T extends string | number>({label, value, options, onChange, style}: {
  label: string; value: T; options: {id: T; label: string}[]; onChange: (value: T) => void; style?: StyleProp<ViewStyle>;
}) {
  const {colors} = useTheme(); const styles = useStyles();
  const [hovered, setHovered] = useState<T | null>(null);
  useHoverCursor('pointer', hovered !== null);
  return <View accessibilityRole="radiogroup" accessibilityLabel={label} style={[styles.segments, style]}>
    {options.map(item => <Pressable key={String(item.id)} {...noFocusRing} accessibilityRole="radio" accessibilityLabel={item.label} accessibilityState={{checked: item.id === value}}
      onHoverIn={() => setHovered(item.id)} onHoverOut={() => setHovered(now => (now === item.id ? null : now))}
      onPress={() => onChange(item.id)}
      style={({pressed}) => [styles.segment, cursorStyle('pointer'), item.id === value && styles.segmentOn,
        item.id !== value && hovered === item.id && {backgroundColor: colors.menuSelected}, pressed && {opacity: 0.72}]}>
      <Text selectable={false} numberOfLines={1} style={[styles.segmentText, item.id === value && styles.segmentTextOn]}>{item.label}</Text>
    </Pressable>)}
  </View>;
}

/**
 * Says what a control does, with its shortcut, when the pointer rests on it: the Mac's own tooltip, or a small label
 * under it in a browser.
 */
export function Tip({text, children, style}: {text: string; children: ReactNode; style?: StyleProp<ViewStyle>}) {
  const styles = useStyles();
  const ref = useRef<View>(null);
  const [hovered, setHovered] = useState(false);
  const [anchor, setAnchor] = useState<Rect | null>(null);
  useEffect(() => {
    if (!web || !hovered) { setAnchor(null); return; }
    const timer = setTimeout(() => { measure(ref).then(setAnchor); }, 600);
    return () => clearTimeout(timer);
  }, [hovered]);
  if (desktop) return <View style={style} {...{tooltip: text}}>{children}</View>;
  return <View ref={ref} style={style} collapsable={false} {...hoverProps(setHovered)}>
    {children}
    {anchor && <Portal>
      <View pointerEvents="none" style={[styles.tip, {top: anchor.y + anchor.height + 6, left: Math.max(6, anchor.x + anchor.width / 2 - 110)}]}>
        <Text selectable={false} style={styles.tipText}>{text}</Text>
      </View>
    </Portal>}
  </View>;
}

/** A Pressable whose style also knows whether the pointer is over it, with a pointer cursor on desktop and web. */
export const Hoverable = forwardRef<View, Omit<PressableProps, 'style'> & {style: (state: {hovered: boolean; pressed: boolean}) => StyleProp<ViewStyle>}>(
  function Hoverable({style, ...props}, ref) {
    const [hovered, setHovered] = useState(false);
    useHoverCursor('pointer', hovered && !props.disabled);
    return <Pressable ref={ref} {...noFocusRing} {...props} onHoverIn={event => { setHovered(true); props.onHoverIn?.(event); }} onHoverOut={event => { setHovered(false); props.onHoverOut?.(event); }}
      style={({pressed}) => [cursorStyle(props.disabled ? 'default' : 'pointer'), style({hovered, pressed})]} />;
  },
);
