import React, {memo} from 'react';
import {StyleSheet, Text, View} from 'react-native';
import {askLine} from './asking';
import {Hoverable, Tip} from './controls';
import type {Asking} from './protocol';
import {themed, useTheme} from './theme';

/**
 * What an agent's CLI asks before it uses a tool, over the message box where the git buttons sit while nothing runs:
 * the question in a line, whole when pointed at, then Don't allow and Allow. The agent's turn waits for the answer.
 */
export const AskRow = memo(function AskRow({asking, onAnswer}: {asking: Asking; onAnswer: (id: string, allow: boolean) => void}) {
  const {colors} = useTheme(); const styles = useStyles();
  const line = askLine(asking);
  const button = (label: string, allow: boolean) => <View style={[styles.chip, allow && {backgroundColor: colors.ink, borderColor: colors.ink}]}>
    <Hoverable accessibilityRole="button" accessibilityLabel={`${label}: ${line}`} onPress={() => onAnswer(asking.id, allow)}
      style={({hovered, pressed}) => [styles.press, hovered && (allow ? {opacity: 0.88} : {backgroundColor: colors.fill}), pressed && {opacity: 0.72}]}>
      <Text selectable={false} numberOfLines={1} style={[styles.label, {color: allow ? colors.onInk : colors.text}]}>{label}</Text>
    </Hoverable>
  </View>;
  return <View accessibilityRole="alert" style={styles.row}>
    <Tip text={line} style={styles.shrinks}>
      <View style={[styles.chip, styles.question]}>
        <Text selectable={false} numberOfLines={1} style={styles.asks}>{line}</Text>
      </View>
    </Tip>
    {button("Don't allow", false)}
    {button('Allow', true)}
  </View>;
});

const useStyles = themed(colors => StyleSheet.create({
  row: {flexDirection: 'row', alignItems: 'center', gap: 6, flexShrink: 1, minWidth: 0, maxWidth: '100%'},
  // A long question gives way to its buttons, which always show.
  shrinks: {flexShrink: 1, minWidth: 0},
  // The git buttons' size and hairline: they take each other's place.
  chip: {flexShrink: 0, borderRadius: 7, backgroundColor: colors.raised, borderWidth: StyleSheet.hairlineWidth, borderColor: colors.inputBorder},
  question: {flexShrink: 1, minWidth: 0, height: 26, justifyContent: 'center', paddingHorizontal: 8},
  asks: {fontSize: 12.5, color: colors.text},
  press: {height: 26, justifyContent: 'center', paddingHorizontal: 9, borderRadius: 7},
  label: {fontSize: 12.5, fontWeight: '500'},
}));
