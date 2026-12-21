import React, {memo, useEffect, useState} from 'react';
import {ScrollView, StyleSheet, Text, View} from 'react-native';
import {askDetail, askHead, askIsClipped, askLine} from './asking';
import {mono} from './colors';
import {Hoverable, Tip} from './controls';
import {noFocusRing} from './host';
import {Icon} from './Icon';
import type {Asking} from './protocol';
import {themed, useTheme} from './theme';

const GAP = 6;

/**
 * What an agent's CLI asks before it uses a tool, over the message box where the git buttons sit while nothing runs:
 * the question in a line up to the row's full width, then Don't allow and Allow. When the command is clipped or spans
 * multiple lines, clicking the chip expands it into a scrollable monospace card so the entire command can be read
 * before allowing it. The agent's turn waits for the answer.
 */
export const AskRow = memo(function AskRow({asking, onAnswer}: {asking: Asking; onAnswer: (id: string, allow: boolean) => void}) {
  const {colors} = useTheme(); const styles = useStyles();
  const [expanded, setExpanded] = useState(false);
  const [rowWidth, setRowWidth] = useState(0);
  const [buttonsWidth, setButtonsWidth] = useState(0);
  const [chipWidth, setChipWidth] = useState(0);
  useEffect(() => { setExpanded(false); }, [asking.id]);

  const head = askHead(asking);
  const detail = askDetail(asking);
  const line = askLine(asking);
  const maxChipWidth = rowWidth > 0 && buttonsWidth > 0 ? Math.max(0, rowWidth - buttonsWidth - GAP) : 0;
  const expandable = askIsClipped(asking, chipWidth, maxChipWidth);

  const button = (label: string, allow: boolean) => <View style={[styles.chip, allow && {backgroundColor: colors.ink, borderColor: colors.ink}]}>
    <Hoverable accessibilityRole="button" accessibilityLabel={`${label}: ${line}`} onPress={() => onAnswer(asking.id, allow)}
      style={({hovered, pressed}) => [styles.press, hovered && (allow ? {opacity: 0.88} : {backgroundColor: colors.fill}), pressed && {opacity: 0.72}]}>
      <Text selectable={false} numberOfLines={1} style={[styles.label, {color: allow ? colors.onInk : colors.text}]}>{label}</Text>
    </Hoverable>
  </View>;

  if (expanded && detail) {
    return <View accessibilityRole="alert" style={styles.card}>
      <View style={styles.cardHead}>
        <Hoverable accessibilityRole="button" accessibilityLabel={`Hide full command: ${head}`}
          accessibilityState={{expanded: true}} onPress={() => setExpanded(false)}
          style={({hovered, pressed}) => [styles.cardToggle, hovered && {backgroundColor: colors.fill}, pressed && {opacity: 0.72}]}>
          <Icon name="chevronDown" color={colors.secondary} size={13} stroke={1.9} />
          <Text selectable={false} numberOfLines={1} ellipsizeMode="tail" style={styles.cardTitle}>{head}</Text>
        </Hoverable>
        <View style={styles.buttons}>
          {button("Don't allow", false)}
          {button('Allow', true)}
        </View>
      </View>
      <ScrollView style={styles.detailScroll} contentContainerStyle={styles.detailInside}>
        <Text selectable {...noFocusRing} style={styles.detailText}>{detail}</Text>
      </ScrollView>
    </View>;
  }

  return <View accessibilityRole="alert" style={styles.row} onLayout={event => {
    const next = Math.round(event.nativeEvent.layout.width);
    if (next > 0 && next !== rowWidth) setRowWidth(next);
  }}>
    <View style={styles.shrinks} onLayout={event => {
      const next = Math.round(event.nativeEvent.layout.width);
      if (next > 0 && next !== chipWidth) setChipWidth(next);
    }}>
      <Tip text={expandable ? 'Click to see full command' : line}>
        {expandable ? (
          <Hoverable accessibilityRole="button" accessibilityLabel={`Show full command: ${line}`}
            accessibilityState={{expanded: false}} onPress={() => setExpanded(true)}
            style={({hovered, pressed}) => [styles.chip, styles.question, styles.questionButton,
              hovered && {backgroundColor: colors.fill}, pressed && {opacity: 0.72}]}>
            <Text selectable={false} numberOfLines={1} ellipsizeMode="tail" style={styles.asks}>{line}</Text>
            <Icon name="chevronRight" color={colors.secondary} size={13} stroke={1.9} />
          </Hoverable>
        ) : (
          <View style={[styles.chip, styles.question]}>
            <Text selectable={false} numberOfLines={1} ellipsizeMode="tail" style={styles.asks}>{line}</Text>
          </View>
        )}
      </Tip>
    </View>
    <View style={styles.buttons} onLayout={event => {
      const next = Math.round(event.nativeEvent.layout.width);
      if (next > 0 && next !== buttonsWidth) setButtonsWidth(next);
    }}>
      {button("Don't allow", false)}
      {button('Allow', true)}
    </View>
  </View>;
});

const useStyles = themed(colors => StyleSheet.create({
  row: {flex: 1, flexDirection: 'row', alignItems: 'center', gap: GAP, minWidth: 0, maxWidth: '100%'},
  // A long question gives way to its buttons, which always show.
  shrinks: {flexShrink: 1, minWidth: 0},
  buttons: {flexShrink: 0, flexDirection: 'row', alignItems: 'center', gap: GAP},
  // The git buttons' size and hairline: they take each other's place.
  chip: {flexShrink: 0, borderRadius: 7, backgroundColor: colors.raised, borderWidth: StyleSheet.hairlineWidth, borderColor: colors.inputBorder},
  question: {flexShrink: 1, minWidth: 0, height: 26, justifyContent: 'center', paddingHorizontal: 8},
  questionButton: {flexDirection: 'row', alignItems: 'center', gap: 5, paddingRight: 6},
  asks: {flexShrink: 1, minWidth: 0, fontSize: 12.5, color: colors.text},
  press: {height: 26, justifyContent: 'center', paddingHorizontal: 9, borderRadius: 7},
  label: {fontSize: 12.5, fontWeight: '500'},
  // Expanded card matches QuestionCard's surface and sits directly over the message box.
  card: {flex: 1, marginHorizontal: -6, gap: 8, padding: 10, borderRadius: 12,
    backgroundColor: colors.raised, borderWidth: StyleSheet.hairlineWidth, borderColor: colors.inputBorder},
  cardHead: {flexDirection: 'row', alignItems: 'center', gap: 8},
  cardToggle: {flex: 1, minWidth: 0, flexDirection: 'row', alignItems: 'center', gap: 5, height: 26, paddingHorizontal: 6, borderRadius: 7},
  cardTitle: {flexShrink: 1, minWidth: 0, fontSize: 12.5, fontWeight: '500', color: colors.text},
  detailScroll: {maxHeight: 220, borderRadius: 8, backgroundColor: colors.code},
  detailInside: {paddingHorizontal: 10, paddingVertical: 8},
  detailText: {fontFamily: mono, fontSize: 12.5, lineHeight: 18, color: colors.text},
}));
