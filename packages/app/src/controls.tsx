import React, {useEffect, useRef, useState, type ReactNode} from 'react';
import {Pressable, StyleSheet, Text, View, type PressableProps, type StyleProp, type ViewStyle} from 'react-native';
import {mono} from './colors';
import {themed, useTheme} from './theme';
import {hoverProps, macos, web} from './host';
import {Icon, type IconName} from './Icon';
import {measure, type Rect} from './Menu';
import {Portal} from './Portal';

/** A button with a word on it. `primary` is black with white text, as the send button; `quiet` has no fill. */
export function Button({label, onPress, primary, quiet, danger, disabled, icon, style, accessibilityLabel}: {
  label: string; onPress: () => void; primary?: boolean; quiet?: boolean; danger?: boolean; disabled?: boolean;
  icon?: IconName; style?: StyleProp<ViewStyle>; accessibilityLabel?: string;
}) {
  const {colors} = useTheme(); const styles = useStyles();
  const [hovered, setHovered] = useState(false);
  const text = primary ? colors.onInk : danger ? colors.danger : colors.text;
  return <Pressable accessibilityRole="button" accessibilityLabel={accessibilityLabel ?? label} accessibilityState={{disabled}} disabled={disabled}
    onPress={onPress} onHoverIn={() => setHovered(true)} onHoverOut={() => setHovered(false)}
    style={({pressed}) => [styles.button, primary ? styles.primary : quiet ? styles.quiet : styles.secondary,
      hovered && !disabled && (primary ? {opacity: 0.86} : {backgroundColor: colors.fill}), pressed && {opacity: 0.75}, disabled && styles.disabled, style]}>
    {icon && <Icon name={icon} color={text} size={14} />}
    <Text selectable={false} numberOfLines={1} style={[styles.label, {color: text}]}>{label}</Text>
  </Pressable>;
}

/** A small square button with only an icon. */
export function IconButton({icon, label, onPress, size = 16, color, style}: {
  icon: IconName; label: string; onPress: () => void; size?: number; color?: string; style?: StyleProp<ViewStyle>;
}) {
  const {colors} = useTheme(); const styles = useStyles();
  const [hovered, setHovered] = useState(false);
  return <Pressable accessibilityRole="button" accessibilityLabel={label} onPress={onPress}
    onHoverIn={() => setHovered(true)} onHoverOut={() => setHovered(false)}
    style={({pressed}) => [styles.iconButton, hovered && {backgroundColor: colors.fill}, pressed && {opacity: 0.7}, style]}>
    <Icon name={icon} color={color ?? colors.muted} size={size} />
  </Pressable>;
}

/** An on/off switch with its label at the left. */
export function Toggle({label, value, onChange}: {label: string; value: boolean; onChange: (value: boolean) => void}) {
  const styles = useStyles();
  return <Pressable accessibilityRole="switch" accessibilityLabel={label} accessibilityState={{checked: value}} onPress={() => onChange(!value)} style={styles.toggleRow}>
    <Text selectable={false} style={styles.toggleLabel}>{label}</Text>
    <View style={[styles.track, value && styles.trackOn]}><View style={[styles.knob, value && styles.knobOn]} /></View>
  </Pressable>;
}

/** The switch alone, for a row that names it elsewhere; `label` is what a screen reader says. */
export function Switch({label, value, onChange}: {label: string; value: boolean; onChange: (value: boolean) => void}) {
  const styles = useStyles();
  return <Pressable accessibilityRole="switch" accessibilityLabel={label} accessibilityState={{checked: value}} onPress={() => onChange(!value)}
    style={[styles.track, value && styles.trackOn]}>
    <View style={[styles.knob, value && styles.knobOn]} />
  </Pressable>;
}

/** Text in a monospace box with a Copy button: a command to run in a terminal. */
export function CommandBox({command, onCopy, label}: {command: string; onCopy: () => void; label?: string}) {
  const styles = useStyles();
  return <View style={styles.command}>
    <Text selectable style={styles.commandText}>{command}</Text>
    <Button label="Copy" icon="copy" quiet onPress={onCopy} accessibilityLabel={`Copy ${label ?? command}`} style={styles.copy} />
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
  track: {width: 32, height: 19, borderRadius: 10, backgroundColor: colors.track, padding: 2},
  trackOn: {backgroundColor: colors.ink},
  knob: {width: 15, height: 15, borderRadius: 8, backgroundColor: colors.knob},
  knobOn: {transform: [{translateX: 13}], backgroundColor: colors.onInk},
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
  const styles = useStyles();
  return <View accessibilityRole="radiogroup" accessibilityLabel={label} style={[styles.segments, style]}>
    {options.map(item => <Pressable key={String(item.id)} accessibilityRole="radio" accessibilityLabel={item.label} accessibilityState={{checked: item.id === value}}
      onPress={() => onChange(item.id)} style={[styles.segment, item.id === value && styles.segmentOn]}>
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
  if (macos) return <View style={style} {...{tooltip: text}}>{children}</View>;
  return <View ref={ref} style={style} collapsable={false} {...hoverProps(setHovered)}>
    {children}
    {anchor && <Portal>
      <View pointerEvents="none" style={[styles.tip, {top: anchor.y + anchor.height + 6, left: Math.max(6, anchor.x + anchor.width / 2 - 110)}]}>
        <Text selectable={false} style={styles.tipText}>{text}</Text>
      </View>
    </Portal>}
  </View>;
}

/** A Pressable whose style also knows whether the pointer is over it. */
export function Hoverable({style, ...props}: Omit<PressableProps, 'style'> & {style: (state: {hovered: boolean; pressed: boolean}) => StyleProp<ViewStyle>}) {
  const [hovered, setHovered] = useState(false);
  return <Pressable {...props} onHoverIn={event => { setHovered(true); props.onHoverIn?.(event); }} onHoverOut={event => { setHovered(false); props.onHoverOut?.(event); }}
    style={({pressed}) => style({hovered, pressed})} />;
}
