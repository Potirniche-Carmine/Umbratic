import React, {forwardRef, useCallback, useEffect, useLayoutEffect, useMemo, useRef, useState, type ReactNode} from 'react';
import {Animated, Pressable, StyleSheet, Text, View, type GestureResponderEvent, type LayoutChangeEvent, type MouseEvent, type PressableProps, type StyleProp, type TextStyle, type ViewStyle} from 'react-native';
import Svg, {Circle} from 'react-native-svg';
import {CircleFill} from './Avatar';
import {mono} from './colors';
import {themed, useTheme} from './theme';
import {cursorStyle, desktop, hoverProps, isScrolling, noFocusRing, pressableHover, useHoverCursor, web} from './host';
import {Icon, type IconName} from './Icon';
import {measure, type Rect} from './Menu';
import {DURATION, EASE_OUT, NATIVE_DRIVER, SPRING, spring, useReducedMotion, useSpring} from './motion';
import {Portal} from './Portal';

const AnimatedPressable = Animated.createAnimatedComponent(Pressable);

/** Clears the 50ms press-start wait in react-native-web and React Native so pressed feedback shows on the next frame. */
export const INSTANT_PRESS = (web ? {delayPressIn: 0, delayPressOut: 0} : {unstable_pressDelay: 0}) as PressableProps;

export type HoverableProps = Omit<PressableProps, 'style' | 'children'> & {
  style: (state: {hovered: boolean; pressed: boolean}) => StyleProp<ViewStyle>;
  press?: number;
  children?: ReactNode | ((state: {hovered: boolean; pressed: boolean}) => ReactNode);
};

const PlainHoverable = forwardRef<View, HoverableProps>(function PlainHoverable({style, children, onHoverIn, onHoverOut, onPressIn, onPressOut, ...props}, ref) {
  const [bits, setBits] = useState(0);
  const hovered = (bits & 1) !== 0;
  const pressed = (bits & 2) !== 0;
  useHoverCursor('pointer', hovered && !props.disabled);
  const handlersRef = useRef({onHoverIn, onHoverOut, onPressIn, onPressOut});
  handlersRef.current = {onHoverIn, onHoverOut, onPressIn, onPressOut};
  const hoverHandlers = useMemo(() => pressableHover((over, event) => {
    if (!over) setBits(b => b & ~1); else if (!isScrolling()) setBits(b => b | 1);
    (over ? handlersRef.current.onHoverIn : handlersRef.current.onHoverOut)?.(event as MouseEvent);
  }), []);
  const handlePressIn = useCallback((event: GestureResponderEvent) => {
    setBits(b => b | 2);
    handlersRef.current.onPressIn?.(event);
  }, []);
  const handlePressOut = useCallback((event: GestureResponderEvent) => {
    setBits(b => b & ~2);
    handlersRef.current.onPressOut?.(event);
  }, []);
  return <Pressable ref={ref} {...noFocusRing} {...INSTANT_PRESS} {...props}
    {...hoverHandlers}
    onPressIn={handlePressIn}
    onPressOut={handlePressOut}
    style={[cursorStyle(props.disabled ? 'default' : 'pointer'), style({hovered, pressed})]}>
    {typeof children === 'function' ? children({hovered, pressed}) : children}
  </Pressable>;
});

const SpringHoverable = forwardRef<View, HoverableProps & {press: number}>(function SpringHoverable({style, press, children, onHoverIn, onHoverOut, onPressIn, onPressOut, ...props}, ref) {
  const [bits, setBits] = useState(0);
  const hovered = (bits & 1) !== 0;
  const pressed = (bits & 2) !== 0;
  useHoverCursor('pointer', hovered && !props.disabled);
  const active = pressed && !props.disabled;
  const scale = useSpring(active ? press : 1, active ? SPRING.pressIn : SPRING.pressOut, NATIVE_DRIVER);
  const handlersRef = useRef({onHoverIn, onHoverOut, onPressIn, onPressOut});
  handlersRef.current = {onHoverIn, onHoverOut, onPressIn, onPressOut};
  const hoverHandlers = useMemo(() => pressableHover((over, event) => {
    if (!over) setBits(b => b & ~1); else if (!isScrolling()) setBits(b => b | 1);
    (over ? handlersRef.current.onHoverIn : handlersRef.current.onHoverOut)?.(event as MouseEvent);
  }), []);
  const handlePressIn = useCallback((event: GestureResponderEvent) => {
    setBits(b => b | 2);
    handlersRef.current.onPressIn?.(event);
  }, []);
  const handlePressOut = useCallback((event: GestureResponderEvent) => {
    setBits(b => b & ~2);
    handlersRef.current.onPressOut?.(event);
  }, []);
  return <AnimatedPressable ref={ref} {...noFocusRing} {...INSTANT_PRESS} {...props}
    {...hoverHandlers}
    onPressIn={handlePressIn}
    onPressOut={handlePressOut}
    style={[cursorStyle(props.disabled ? 'default' : 'pointer'), style({hovered, pressed}), {transform: [{scale}]}]}>
    {typeof children === 'function' ? children({hovered, pressed}) : children}
  </AnimatedPressable>;
});

/**
 * A Pressable whose style also knows whether the pointer is over it, with a pointer cursor on desktop and web. With
 * `press`, a button gives under the pointer: it shrinks to that scale the moment it is pressed and springs back when
 * let go. Rows and other wide things only change their fill without allocating an animated value.
 */
export const Hoverable = forwardRef<View, HoverableProps>(function Hoverable(props, ref) {
  return props.press !== undefined
    ? <SpringHoverable ref={ref} {...props} press={props.press} />
    : <PlainHoverable ref={ref} {...props} />;
});

function AnimatedChevronActive({hovered, color, activeColor, size, stroke}: {
  hovered: boolean; color: string; activeColor?: string; size: number; stroke: number;
}) {
  const reduced = useReducedMotion();
  const shift = useSpring(hovered && !reduced ? 2 : 0, SPRING.pressOut, NATIVE_DRIVER);
  return <Animated.View style={reduced ? undefined : {transform: [{translateX: shift}]}}>
    <Icon name="chevronRight" color={hovered && activeColor ? activeColor : color} size={size} stroke={stroke} />
  </Animated.View>;
}

/** A chevron that nudges slightly right on hover to show a row or card is clickable. */
export function AnimatedChevron({hovered, color, activeColor, size = 13, stroke = 1.8}: {
  hovered: boolean; color: string; activeColor?: string; size?: number; stroke?: number;
}) {
  const engaged = useRef(hovered);
  if (hovered) engaged.current = true;
  if (!engaged.current) return <Icon name="chevronRight" color={color} size={size} stroke={stroke} />;
  return <AnimatedChevronActive hovered={hovered} color={color} activeColor={activeColor} size={size} stroke={stroke} />;
}

/** What a press calls to make two presses close together one double-click, which calls `handler`. */
export function useDoublePress(handler: () => void): () => void {
  const last = useRef(0);
  const latest = useRef(handler);
  latest.current = handler;
  return useRef(() => {
    const now = Date.now();
    if (now - last.current < 400) { last.current = 0; latest.current(); } else last.current = now;
  }).current;
}

/**
 * A word that changes in place, as Copy turns to Copied or Refresh to Refreshing…, kept as wide as the widest of
 * `labels` so nothing beside it moves. The others are laid out unseen, at no height, only for their width.
 */
export function SteadyText({text, labels, start, style, boxStyle}: {
  text: string; labels: string[]; style?: StyleProp<TextStyle>; boxStyle?: StyleProp<ViewStyle>;
  /** At the start of that width, as a menu's choice; else in its middle. */
  start?: boolean;
}) {
  return <View style={boxStyle}>
    <View pointerEvents="none" accessibilityElementsHidden importantForAccessibility="no-hide-descendants" style={steady.widths}>
      {labels.map((label, index) => <Text key={index} selectable={false} numberOfLines={1} style={style}>{label}</Text>)}
    </View>
    <Text selectable={false} numberOfLines={1} style={[style, !start && steady.middle]}>{text}</Text>
  </View>;
}

const steady = StyleSheet.create({
  widths: {height: 0, overflow: 'hidden', opacity: 0},
  middle: {textAlign: 'center'},
});

/** A button with a word on it. `primary` is black with white text, as the send button; `quiet` has no fill. */
export function Button({label, labels, onPress, primary, quiet, danger, disabled, icon, style, accessibilityLabel}: {
  label: string; onPress: () => void; primary?: boolean; quiet?: boolean; danger?: boolean; disabled?: boolean;
  icon?: IconName; style?: StyleProp<ViewStyle>; accessibilityLabel?: string;
  /** Every label it shows in turn, for a button that keeps the width of the widest. */
  labels?: string[];
}) {
  const {colors} = useTheme(); const styles = useStyles();
  const text = primary ? colors.onInk : danger ? colors.danger : colors.text;
  return <Hoverable press={0.97} accessibilityRole="button" accessibilityLabel={accessibilityLabel ?? label} accessibilityState={{disabled}} disabled={disabled} onPress={onPress}
    style={({hovered, pressed}) => [styles.button, primary ? styles.primary : quiet ? styles.quiet : styles.secondary,
      hovered && !disabled && (primary ? {opacity: 0.88} : {backgroundColor: colors.fill}),
      pressed && !disabled && {opacity: 0.8}, disabled && styles.disabled, style]}>
    {icon && <Icon name={icon} color={text} size={14} />}
    {labels ? <SteadyText text={label} labels={labels} style={[styles.label, {color: text}]} />
      : <Text selectable={false} numberOfLines={1} style={[styles.label, {color: text}]}>{label}</Text>}
  </Hoverable>;
}

/** A small square button with only an icon. */
export function IconButton({icon, label, onPress, size = 16, color, active, disabled, style}: {
  icon: IconName; label: string; onPress: () => void; size?: number; color?: string; active?: boolean; disabled?: boolean; style?: StyleProp<ViewStyle>;
}) {
  const {colors} = useTheme(); const styles = useStyles();
  const state = active === undefined && !disabled ? undefined : {
    ...(active === undefined ? {} : {selected: active}),
    ...(disabled ? {disabled: true} : {}),
  };
  return <Hoverable press={0.92} accessibilityRole="button" accessibilityLabel={label} accessibilityState={state} disabled={disabled} onPress={onPress} hitSlop={6}
    style={({hovered, pressed}) => [styles.iconButton, !disabled && (hovered || active) && {backgroundColor: colors.fill}, pressed && !disabled && {opacity: 0.72}, style]}>
    {({hovered}) => <Icon name={icon} color={disabled ? colors.faint : color ?? (active || hovered ? colors.text : colors.secondary)} size={size} />}
  </Hoverable>;
}

/** An icon that, when it turns into another, lets the new one grow into its place. */
export function SwapIcon({name, color, size}: {name: IconName; color: string; size: number}) {
  const reduce = useReducedMotion();
  const grown = useRef(new Animated.Value(1)).current;
  const was = useRef(name);
  useLayoutEffect(() => {
    if (was.current === name) return;
    was.current = name;
    if (reduce) return;
    grown.setValue(0.5);
    const growing = spring(grown, 1, SPRING.swap);
    growing.start();
    return () => growing.stop();
  }, [name, grown, reduce]);
  return <Animated.View style={{transform: [{scale: grown}]}}><Icon name={name} color={color} size={size} /></Animated.View>;
}

/** Copies on a press, and is a tick for a moment after it. */
export function CopyButton({label, onCopy, style}: {label: string; onCopy: () => void; style?: StyleProp<ViewStyle>}) {
  const {colors} = useTheme(); const styles = useStyles();
  const [copied, setCopied] = useState(false);
  useEffect(() => {
    if (!copied) return;
    const done = setTimeout(() => setCopied(false), 1600);
    return () => clearTimeout(done);
  }, [copied]);
  return <Tip text={copied ? 'Copied' : label}>
    <Hoverable press={0.9} accessibilityRole="button" accessibilityLabel={copied ? 'Copied' : label} hitSlop={2} onPress={() => { onCopy(); setCopied(true); }}
      style={({hovered, pressed}) => [styles.iconButton, (hovered || pressed) && {backgroundColor: colors.fill}, style]}>
      {({hovered}) => <SwapIcon name={copied ? 'check' : 'copy'} color={copied || hovered ? colors.text : colors.secondary} size={15} />}
    </Hoverable>
  </Tip>;
}

/** A box that is ticked or not, with its label at the right. */
export function Checkbox({label, value, onChange, disabled, accessibilityLabel, style}: {
  label: string; value: boolean; onChange: (value: boolean) => void; disabled?: boolean; accessibilityLabel?: string; style?: StyleProp<ViewStyle>;
}) {
  const {colors} = useTheme(); const styles = useStyles();
  return <Hoverable accessibilityRole="checkbox" accessibilityLabel={accessibilityLabel ?? label} accessibilityState={{checked: value, disabled: !!disabled}}
    disabled={disabled} hitSlop={{top: 1, bottom: 1, left: 0, right: 0}} onPress={() => { if (!disabled) onChange(!value); }}
    style={({hovered, pressed}) => [styles.checkRow, hovered && !disabled && {backgroundColor: colors.fill}, pressed && !disabled && {opacity: 0.72}, disabled && styles.disabled, style]}>
    {({hovered}) => <>
      <View style={[styles.checkBox, value
        ? {backgroundColor: colors.ink, borderColor: colors.ink}
        : {borderColor: hovered && !disabled ? colors.text : colors.secondary}]}>
        {value ? <Icon name="check" color={colors.onInk} size={11} stroke={2.6} /> : null}
      </View>
      <Text selectable={false} numberOfLines={1} style={[styles.checkLabel, (value || (hovered && !disabled)) && {color: colors.text}]}>{label}</Text>
    </>}
  </Hoverable>;
}

/**
 * The knob of a switch, sliding to the side it is on. It is put there by the room at its left and not by a transform:
 * a switch that is on when it is first drawn is then on that side in every host, where the Mac app drew it at the
 * left until it was pressed and Windows Paper doubled non-zero native transforms.
 */
function Knob({on}: {on: boolean}) {
  const {colors} = useTheme(); const styles = useStyles();
  const slide = useSpring(on ? 15 : 0, SPRING.toggle, false);
  return <Animated.View style={[styles.knob, {marginLeft: slide}]}>
    <CircleFill size={16} fill={on ? colors.onInk : colors.knob} />
  </Animated.View>;
}

/** An on/off switch with its label at the left. */
export function Toggle({label, value, disabled, onChange}: {label: string; value: boolean; disabled?: boolean; onChange: (value: boolean) => void}) {
  const styles = useStyles();
  return <Hoverable accessibilityRole="switch" accessibilityLabel={label} accessibilityState={{checked: value, disabled: !!disabled}}
    disabled={disabled} onPress={() => { if (!disabled) onChange(!value); }}
    style={({pressed}) => [styles.toggleRow, disabled && styles.disabled, pressed && !disabled && {opacity: 0.78}]}>
    <Text selectable={false} style={styles.toggleLabel}>{label}</Text>
    <View style={[styles.track, value && styles.trackOn]}><Knob on={value} /></View>
  </Hoverable>;
}

/** The switch alone, for a row that names it elsewhere; `label` is what a screen reader says. */
export function Switch({label, value, disabled, onChange}: {label: string; value: boolean; disabled?: boolean; onChange: (value: boolean) => void}) {
  const styles = useStyles();
  return <Hoverable accessibilityRole="switch" accessibilityLabel={label} accessibilityState={{checked: value, disabled: !!disabled}}
    disabled={disabled} onPress={() => onChange(!value)} hitSlop={4}
    style={({pressed}) => [styles.track, value && styles.trackOn, disabled && {opacity: 0.45}, pressed && !disabled && {opacity: 0.75}]}>
    <Knob on={value} />
  </Hoverable>;
}

const COPY_LABELS = ['Copy', 'Copied'];

/** Text in a monospace box with a Copy button: a command to run in a terminal. */
export function CommandBox({command, onCopy, label, lines}: {command: string; onCopy: () => void; label?: string;
  /** At most this many lines, the middle left out, for text that is copied rather than read. */
  lines?: number;
}) {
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
    <Text selectable {...noFocusRing} numberOfLines={lines} ellipsizeMode={lines ? 'middle' : undefined} style={styles.commandText}>{command}</Text>
    <Button label={copied ? 'Copied' : 'Copy'} labels={COPY_LABELS} icon={copied ? 'check' : 'copy'} quiet onPress={copy} accessibilityLabel={`Copy ${label ?? command}`} style={styles.copy} />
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
  checkRow: {flexDirection: 'row', alignItems: 'center', gap: 7, height: 26, paddingHorizontal: 6, borderRadius: 7},
  checkBox: {width: 15, height: 15, borderRadius: 4, borderWidth: 1.25, alignItems: 'center', justifyContent: 'center'},
  checkLabel: {fontSize: 12.5, color: colors.secondary},
  toggleRow: {flexDirection: 'row', alignItems: 'center', gap: 10},
  toggleLabel: {flex: 1, fontSize: 13, color: colors.text},
  track: {width: 36, height: 21, borderRadius: 11, backgroundColor: colors.track, padding: 2, flexDirection: 'row', alignItems: 'center', justifyContent: 'flex-start',
    borderWidth: StyleSheet.hairlineWidth, borderColor: colors.inputBorder},
  trackOn: {backgroundColor: colors.ink, borderColor: colors.ink},
  knob: {width: 16, height: 16,
    shadowColor: colors.shadow, shadowOpacity: 0.22, shadowRadius: 2, shadowOffset: {width: 0, height: 1}},
  command: {flexDirection: 'row', alignItems: 'center', gap: 6, backgroundColor: colors.code, borderRadius: 8, paddingLeft: 10, paddingVertical: 3, paddingRight: 3},
  commandText: {flex: 1, fontFamily: mono, fontSize: 12.5, color: colors.text},
  copy: {height: 26, paddingHorizontal: 8},
  segments: {flexDirection: 'row', backgroundColor: colors.fill, borderRadius: 8, padding: 2},
  segment: {flex: 1, height: 26, paddingHorizontal: 10, alignItems: 'center', justifyContent: 'center', borderRadius: 6},
  thumb: {position: 'absolute', top: 2, height: 26, borderRadius: 6, backgroundColor: colors.raised,
    shadowColor: colors.shadow, shadowOpacity: 0.08, shadowRadius: 2, shadowOffset: {width: 0, height: 1}},
  segmentText: {fontSize: 12.5, color: colors.secondary},
  segmentTextOn: {color: colors.text},
  tip: {position: 'absolute', width: 220, alignItems: 'center'},
  tipText: {fontSize: 12, color: colors.onInk, backgroundColor: colors.ink, borderRadius: 6, paddingHorizontal: 8, paddingVertical: 4, overflow: 'hidden'},
}));

/**
 * A short row of choices, one of them on: the team editor's access, and the choices in Settings. `label` names the
 * group for a screen reader. The choices are as wide as each other, and what marks the one that is on slides to it.
 *
 * The thumb is positioned with layout `left` (like `Knob` uses `marginLeft`) and placed synchronously inside
 * `onLayout` before it first mounts so macOS, Windows, and web all draw it on the chosen option on frame 0 instead of
 * flashing at option 0.
 */
export function Segmented<T extends string | number>({label, value, options, onChange, disabled, style}: {
  label: string; value: T; options: {id: T; label: string}[]; onChange: (value: T) => void; disabled?: boolean; style?: StyleProp<ViewStyle>;
}) {
  const {colors} = useTheme(); const styles = useStyles();
  const reduced = useReducedMotion();
  const [width, setWidth] = useState(0);
  const each = width ? (width - 4) / options.length : 0;
  const at = Math.max(0, options.findIndex(item => item.id === value));
  const atRef = useRef(at);
  atRef.current = at;
  const countRef = useRef(options.length);
  countRef.current = options.length;
  const left = useRef(new Animated.Value(2)).current;
  const placed = useRef(false);
  const lastAt = useRef(at);
  const lastEach = useRef(0);

  const onLayout = (event: LayoutChangeEvent) => {
    const nextWidth = event.nativeEvent.layout.width;
    if (nextWidth <= 4 || nextWidth === width) return;
    const nextEach = (nextWidth - 4) / Math.max(1, countRef.current);
    const target = 2 + atRef.current * nextEach;
    if (!placed.current) {
      placed.current = true;
      lastAt.current = atRef.current;
      lastEach.current = nextEach;
      left.setValue(target);
    } else if (nextEach !== lastEach.current) {
      lastEach.current = nextEach;
      left.setValue(target);
    }
    setWidth(nextWidth);
  };

  useEffect(() => {
    if (!each) return;
    const toValue = 2 + at * each;
    const moved = at !== lastAt.current;
    const resized = each !== lastEach.current;
    lastAt.current = at;
    lastEach.current = each;
    if (!placed.current || !moved || resized || reduced) {
      placed.current = true;
      left.setValue(toValue);
      return;
    }
    const moving = spring(left, toValue, SPRING.segment, false);
    moving.start();
    return () => moving.stop();
  }, [left, at, each, reduced]);

  return <View accessibilityRole="radiogroup" accessibilityLabel={label} style={[styles.segments, disabled && styles.disabled, style]}
    onLayout={onLayout}>
    {each ? <Animated.View pointerEvents="none" style={[styles.thumb, {width: each, left}]} /> : null}
    {options.map(item => {
      const selected = item.id === value;
      return <Hoverable key={String(item.id)} accessibilityRole="radio" accessibilityLabel={item.label}
        accessibilityState={{checked: selected, disabled: !!disabled}} disabled={disabled}
        hitSlop={{top: 1, bottom: 1, left: 0, right: 0}}
        onPress={() => { if (!disabled && !selected) onChange(item.id); }}
        style={({hovered, pressed}) => [styles.segment, !selected && !disabled && hovered && {backgroundColor: colors.menuSelected}, pressed && !disabled && {opacity: 0.72}]}>
        <Text selectable={false} numberOfLines={1} style={[styles.segmentText, selected && styles.segmentTextOn]}>{item.label}</Text>
      </Hoverable>;
    })}
  </View>;
}

let lastTipClosedAt = 0;

function TipBubble({text, anchor, warm, right}: {text: string; anchor: Rect; warm: boolean; right?: boolean}) {
  const styles = useStyles();
  const reduced = useReducedMotion();
  const instant = warm || reduced;
  const opacity = useRef(new Animated.Value(instant ? 1 : 0)).current;
  useEffect(() => {
    if (instant) { opacity.setValue(1); return; }
    const fade = Animated.timing(opacity, {toValue: 1, duration: DURATION.tip, easing: EASE_OUT, useNativeDriver: NATIVE_DRIVER});
    fade.start();
    return () => fade.stop();
  }, [opacity, instant]);
  const place = right
    ? {top: anchor.y + anchor.height / 2 - 12, left: anchor.x + anchor.width + 6, alignItems: 'flex-start' as const}
    : {top: anchor.y + anchor.height + 6, left: Math.max(6, anchor.x + anchor.width / 2 - 110)};
  return <Animated.View pointerEvents="none" style={[styles.tip, {opacity}, place]}>
    <Text selectable={false} style={styles.tipText}>{text}</Text>
  </Animated.View>;
}

/**
 * Says what a control does, with its shortcut, when the pointer rests on it: the Mac's own tooltip, or a small label
 * under it in a browser, or at its `right`. Moving between tips within 350ms opens the next one immediately.
 */
export function Tip({text, right, children, style}: {text: string; right?: boolean; children: ReactNode; style?: StyleProp<ViewStyle>}) {
  const ref = useRef<View>(null);
  const [hovered, setHovered] = useState(false);
  const [shown, setShown] = useState<{rect: Rect; warm: boolean} | null>(null);
  const openRef = useRef(false);
  useEffect(() => {
    if (!web || !hovered) {
      if (openRef.current) { openRef.current = false; lastTipClosedAt = Date.now(); }
      setShown(null);
      return;
    }
    let cancelled = false;
    const warm = Date.now() - lastTipClosedAt < 300;
    const show = () => {
      measure(ref).then(rect => {
        if (cancelled) return;
        openRef.current = true;
        setShown({rect, warm});
      });
    };
    if (warm) {
      show();
      return () => {
        cancelled = true;
        if (openRef.current) { openRef.current = false; lastTipClosedAt = Date.now(); }
      };
    }
    const timer = setTimeout(show, 400);
    return () => {
      cancelled = true;
      clearTimeout(timer);
      if (openRef.current) { openRef.current = false; lastTipClosedAt = Date.now(); }
    };
  }, [hovered]);
  if (desktop) return <View style={style} {...{tooltip: text}}>{children}</View>;
  return <View ref={ref} style={style} collapsable={false} {...hoverProps(setHovered)}>
    {children}
    {shown && <Portal><TipBubble text={text} anchor={shown.rect} warm={shown.warm} right={right} /></Portal>}
  </View>;
}

/** A circular progress ring: a hairline track with a rounded progress arc starting at 12 o'clock. */
export function ProgressRing({
  size = 32,
  stroke = size * (2.6 / 32),
  fraction,
  color,
  trackColor,
  style,
}: {
  size?: number;
  stroke?: number;
  fraction: number;
  color: string;
  trackColor: string;
  style?: StyleProp<ViewStyle>;
}) {
  const radius = (size - stroke) / 2;
  const around = 2 * Math.PI * radius;
  const arc = around * Math.max(0, Math.min(1, fraction));
  return (
    <Svg width={size} height={size} style={style}>
      <Circle cx={size / 2} cy={size / 2} r={radius} stroke={trackColor} strokeWidth={stroke} fill="none" />
      {arc > 0 && (
        <Circle
          cx={size / 2}
          cy={size / 2}
          r={radius}
          stroke={color}
          strokeWidth={stroke}
          fill="none"
          strokeLinecap="round"
          strokeDasharray={`${arc} ${around}`}
          transform={`rotate(-90 ${size / 2} ${size / 2})`}
        />
      )}
    </Svg>
  );
}
