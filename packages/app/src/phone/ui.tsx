/** The few pieces every phone screen is made of: its bar, a button that is a glyph, a row of a list, and a dot. */
import React, {memo, type ReactNode} from 'react';
import {Pressable, StyleSheet, Text, View, type StyleProp, type ViewStyle} from 'react-native';
import type {Dot} from '../attention';
import {Icon, type IconName} from '../Icon';
import {themed, useTheme} from '../theme';
import {useBack} from './Stack';

/** Room for a finger: Apple's 44 points. */
export const TARGET = 44;
/** How high a screen's title bar is. */
export const BAR = TARGET + 8;

/** A screen's bar: back (or what `left` holds), the title, and what `right` holds. With `onSubtitle` its second line
 * is a button. */
export function Bar({title, back, left, right, subtitle, onSubtitle, subtitleLabel}: {
  title?: string; back?: boolean; left?: ReactNode; right?: ReactNode; subtitle?: string | null; onSubtitle?: () => void; subtitleLabel?: string;
}) {
  const {colors} = useTheme(); const styles = useStyles();
  const goBack = useBack();
  return <View style={styles.bar}>
    <View style={styles.side}>
      {back ? <GlyphButton name="chevronLeft" label="Back" size={24} onPress={goBack} /> : left}
    </View>
    <View style={styles.middle} accessibilityRole="header">
      {title ? <Text numberOfLines={1} maxFontSizeMultiplier={1.4} style={styles.title}>{title}</Text> : null}
      {subtitle && onSubtitle ? <Pressable accessibilityRole="button" accessibilityLabel={subtitleLabel ?? subtitle} onPress={onSubtitle} hitSlop={8}
        style={({pressed}) => [styles.subtitleButton, pressed && styles.pressed]}>
        <Text numberOfLines={1} maxFontSizeMultiplier={1.4} style={styles.subtitle}>{subtitle}</Text>
        <Icon name="chevronDown" size={12} color={colors.muted} />
      </Pressable>
        : subtitle ? <Text numberOfLines={1} maxFontSizeMultiplier={1.4} style={styles.subtitle}>{subtitle}</Text> : null}
    </View>
    <View style={[styles.side, styles.right]}>{right}</View>
  </View>;
}

export function GlyphButton({name, label, onPress, size = 20, color, disabled}: {
  name: IconName; label: string; onPress: () => void; size?: number; color?: string; disabled?: boolean;
}) {
  const {colors} = useTheme(); const styles = useStyles();
  return <Pressable accessibilityRole="button" accessibilityLabel={label} disabled={disabled} onPress={onPress} hitSlop={4}
    style={({pressed}) => [styles.glyph, pressed && styles.pressed, disabled && styles.disabled]}>
    <Icon name={name} size={size} color={color ?? colors.text} />
  </Pressable>;
}

/** A row of a list, the whole of it a button. */
export function Row({onPress, onLongPress, children, label, style}: {
  onPress: () => void; onLongPress?: () => void; children: ReactNode; label?: string; style?: StyleProp<ViewStyle>;
}) {
  const styles = useStyles();
  return <Pressable accessibilityRole="button" accessibilityLabel={label} onPress={onPress} onLongPress={onLongPress}
    style={({pressed}) => [styles.row, pressed && styles.rowPressed, style]}>
    {children}
  </Pressable>;
}

/** A list's heading, with what `action` holds at its end. */
export function Heading({text, action}: {text: string; action?: ReactNode}) {
  const styles = useStyles();
  const heading = <Text accessibilityRole="header" maxFontSizeMultiplier={1.6} style={[styles.heading, !!action && styles.headingText]}>{text}</Text>;
  if (!action) return heading;
  return <View style={styles.headingRow}>{heading}{action}</View>;
}

/** The dot of a channel, a chat or the Board: yellow waits on the person, blue is unread, grey is at work. */
export const DotMark = memo(function DotMark({dot, size = 9}: {dot: Dot | null; size?: number}) {
  const {colors} = useTheme();
  if (!dot) return <View style={{width: size, height: size}} />;
  const color = dot === 'waiting' ? colors.waiting : dot === 'unread' ? colors.unread : colors.working;
  const label = dot === 'waiting' ? 'Waits for you' : dot === 'unread' ? 'Unread' : 'Working';
  return <View accessibilityLabel={label} style={{width: size, height: size, borderRadius: size / 2, backgroundColor: color}} />;
});

/** A wide button: the main thing a screen asks, or with `plain` the one beside it. */
export function WideButton({label, onPress, plain, danger}: {label: string; onPress: () => void; plain?: boolean; danger?: boolean}) {
  const {colors} = useTheme(); const styles = useStyles();
  return <Pressable accessibilityRole="button" onPress={onPress}
    style={({pressed}) => [styles.wide, plain ? styles.widePlain : {backgroundColor: colors.ink}, pressed && styles.pressed]}>
    <Text maxFontSizeMultiplier={1.6} style={[styles.wideLabel, {color: danger ? colors.danger : plain ? colors.text : colors.onInk}]}>{label}</Text>
  </Pressable>;
}

const useStyles = themed(colors => StyleSheet.create({
  bar: {height: BAR, flexDirection: 'row', alignItems: 'center', paddingHorizontal: 6, borderBottomWidth: StyleSheet.hairlineWidth, borderBottomColor: colors.hairline, backgroundColor: colors.bg},
  side: {minWidth: 88, flexDirection: 'row', alignItems: 'center'},
  right: {justifyContent: 'flex-end'},
  middle: {flex: 1, alignItems: 'center', justifyContent: 'center', minWidth: 0},
  title: {fontSize: 17, fontWeight: '600', color: colors.text},
  subtitle: {fontSize: 12, color: colors.muted, marginTop: 1},
  subtitleButton: {flexDirection: 'row', alignItems: 'center', gap: 3, maxWidth: '100%'},
  glyph: {width: TARGET, height: TARGET, alignItems: 'center', justifyContent: 'center', borderRadius: TARGET / 2},
  pressed: {opacity: 0.55},
  disabled: {opacity: 0.35},
  row: {minHeight: 56, flexDirection: 'row', alignItems: 'center', gap: 12, paddingHorizontal: 16, paddingVertical: 8},
  rowPressed: {backgroundColor: colors.fill},
  heading: {fontSize: 13, fontWeight: '600', color: colors.muted, paddingHorizontal: 16, paddingTop: 22, paddingBottom: 6},
  headingRow: {flexDirection: 'row', alignItems: 'flex-end', paddingRight: 6},
  headingText: {flex: 1, paddingBottom: 12},
  wide: {minHeight: 50, borderRadius: 14, alignItems: 'center', justifyContent: 'center', paddingHorizontal: 20, paddingVertical: 12},
  widePlain: {backgroundColor: colors.fill},
  wideLabel: {fontSize: 17, fontWeight: '600'},
}));
