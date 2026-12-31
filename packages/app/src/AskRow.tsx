import React, {memo, useEffect, useState} from 'react';
import {ScrollView, StyleSheet, Text, View, type LayoutChangeEvent, type NativeScrollEvent, type NativeSyntheticEvent} from 'react-native';
import {AppIcon} from './AppIcon';
import {askDetail, askHead, askIsClipped, askLine, askLines, moreBelow} from './asking';
import {mono} from './colors';
import {Hoverable, Tip} from './controls';
import {ios, noFocusRing} from './host';
import {Icon} from './Icon';
import type {Asking} from './protocol';
import {themed, useTheme} from './theme';

const GAP = 6;

/** For a ScrollView of a permission's detail: its handlers, and whether some of it is still below what shows. */
export function useMoreBelow() {
  const [at, setAt] = useState({offset: 0, view: 0, content: 0});
  return {
    more: moreBelow(at.offset, at.view, at.content),
    scroll: {
      scrollEventThrottle: 16,
      onLayout: (event: LayoutChangeEvent) => {
        const view = event.nativeEvent.layout.height;
        setAt(before => ({...before, view, offset: 0}));
      },
      onContentSizeChange: (_: number, content: number) => setAt(before => ({...before, content})),
      onScroll: (event: NativeSyntheticEvent<NativeScrollEvent>) => {
        const offset = event.nativeEvent.contentOffset.y;
        setAt(before => ({...before, offset}));
      },
    },
  };
}

function AskButton({label, primary, accessibilityLabel, onPress}: {
  label: string; primary?: boolean; accessibilityLabel: string; onPress: () => void;
}) {
  const {colors} = useTheme();
  const styles = useStyles();
  return <Hoverable press={0.96} accessibilityRole="button" accessibilityLabel={accessibilityLabel}
    hitSlop={{top: 1, bottom: 1, left: 0, right: 0}} onPress={onPress}
    style={({hovered}) => [styles.chip, styles.press, primary ? {backgroundColor: colors.ink, borderColor: colors.ink} : null,
      hovered && (primary ? {opacity: 0.88} : {backgroundColor: colors.fill})]}>
    <Text selectable={false} numberOfLines={1} style={[styles.label, {color: primary ? colors.onInk : colors.text}]}>{label}</Text>
  </Hoverable>;
}

function AskAnswers({asking, line, onAnswer}: {asking: Asking; line: string; onAnswer: (id: string, allow: boolean, always?: boolean) => void}) {
  return <>
    <AskButton label="Don't allow" accessibilityLabel={`Don't allow: ${line}`} onPress={() => onAnswer(asking.id, false)} />
    {asking.always && !ios ? <Tip text={asking.always}>
      <AskButton label="Always allow" accessibilityLabel={`Always allow ${asking.always}`} onPress={() => onAnswer(asking.id, true, true)} />
    </Tip> : null}
    <AskButton label="Allow" primary accessibilityLabel={`Allow: ${line}`} onPress={() => onAnswer(asking.id, true)} />
  </>;
}

function AskDetail({detail, below}: {detail: string; below: ReturnType<typeof useMoreBelow>}) {
  const styles = useStyles();
  return <>
    <ScrollView {...below.scroll} persistentScrollbar style={styles.detailScroll} contentContainerStyle={styles.detailInside}>
      <Text selectable {...noFocusRing} style={styles.detailText}>{detail}</Text>
    </ScrollView>
    {below.more ? <Text selectable={false} style={[styles.count, styles.more]}>Scroll for more</Text> : null}
  </>;
}

/**
 * What an agent's CLI asks before it uses a tool, over the message box where the git buttons sit while nothing runs:
 * the question in a line up to the row's full width, then Don't allow, Always allow where that can be kept, and Allow. When the command is clipped or spans
 * multiple lines, clicking the chip expands it into a scrollable monospace card so the entire command can be read
 * before allowing it. An app to open has a card of its own from the start, with its icon and name. The agent's turn waits for the answer.
 */
export const AskRow = memo(function AskRow({asking, onAnswer}: {asking: Asking; onAnswer: (id: string, allow: boolean, always?: boolean) => void}) {
  const {colors} = useTheme();
  const styles = useStyles();
  const [expanded, setExpanded] = useState(false);
  const [widths, setWidths] = useState({row: 0, buttons: 0, chip: 0});
  useEffect(() => { setExpanded(false); }, [asking.id]);

  const setWidth = (key: 'row' | 'buttons' | 'chip') => (e: LayoutChangeEvent) => {
    const w = Math.round(e.nativeEvent.layout.width);
    if (w > 0) setWidths(prev => (prev[key] === w ? prev : {...prev, [key]: w}));
  };
  const head = askHead(asking);
  // What follows a colon is written small; under its label it stands alone, so it starts as a sentence does.
  const detail = askDetail(asking);
  const line = askLine(asking);
  const lines = askLines(asking);
  const below = useMoreBelow();
  const maxChip = widths.row > 0 && widths.buttons > 0 ? Math.max(0, widths.row - widths.buttons - GAP) : 0;
  const expandable = askIsClipped(asking, widths.chip, maxChip);
  const answers = <AskAnswers asking={asking} line={line} onAnswer={onAnswer} />;

  if (asking.app || (expanded && detail)) {
    const app = asking.app;
    return <View accessibilityRole="alert" style={styles.card}>
      <View style={styles.cardHead}>
        {app ? <Hoverable accessibilityRole="button" accessibilityLabel={`${expanded ? 'Hide' : 'Show'} full command: ${line}`}
          accessibilityState={{expanded}} onPress={() => setExpanded(!expanded)}
          style={({hovered, pressed}) => [styles.app, hovered && {backgroundColor: colors.fill}, pressed && {opacity: 0.72}]}>
          <AppIcon app={app} size={32} />
          <View style={styles.appText}>
            <Text selectable={false} numberOfLines={2} style={styles.appTitle}>{head}</Text>
            {app.command && !expanded ? <Text selectable={false} numberOfLines={1} ellipsizeMode="tail"
              style={styles.appCommand}>{app.command}</Text> : null}
          </View>
          <View style={styles.arrow}><Icon name={expanded ? 'chevronDown' : 'chevronRight'} color={colors.secondary} size={13} stroke={1.9} /></View>
        </Hoverable> : <Hoverable accessibilityRole="button" accessibilityLabel={`Hide full command: ${head}`}
          accessibilityState={{expanded: true}} onPress={() => setExpanded(false)}
          style={({hovered, pressed}) => [styles.cardToggle, hovered && {backgroundColor: colors.fill}, pressed && {opacity: 0.72}]}>
          <Icon name="chevronDown" color={colors.secondary} size={13} stroke={1.9} />
          <Text selectable={false} numberOfLines={1} ellipsizeMode="tail" style={styles.cardTitle}>{head}</Text>
          {lines ? <Text selectable={false} numberOfLines={1} style={styles.count}>{lines}</Text> : null}
        </Hoverable>}
        <View style={styles.buttons}>{answers}</View>
      </View>
      {expanded && detail ? <AskDetail detail={detail} below={below} /> : null}
    </View>;
  }

  return <View accessibilityRole="alert" style={styles.row} onLayout={setWidth('row')}>
    <View style={styles.shrinks} onLayout={setWidth('chip')}>
      <Tip text={expandable ? 'Click to see full command' : line}>
        {expandable ? (
          <Hoverable accessibilityRole="button" accessibilityLabel={`Show full command: ${line}`}
            accessibilityState={{expanded: false}} hitSlop={{top: 1, bottom: 1, left: 0, right: 0}} onPress={() => setExpanded(true)}
            style={({hovered, pressed}) => [styles.chip, styles.question, styles.questionButton,
              hovered && {backgroundColor: colors.fill}, pressed && {opacity: 0.72}]}>
            <Text selectable={false} numberOfLines={1} ellipsizeMode="tail" style={styles.asks}>{line}</Text>
            {lines ? <Text selectable={false} numberOfLines={1} style={styles.count}>{lines}</Text> : null}
            <Icon name="chevronRight" color={colors.secondary} size={13} stroke={1.9} />
          </Hoverable>
        ) : (
          <View style={[styles.chip, styles.question]}>
            <Text selectable={false} numberOfLines={1} ellipsizeMode="tail" style={styles.asks}>{line}</Text>
          </View>
        )}
      </Tip>
    </View>
    <View style={styles.buttons} onLayout={setWidth('buttons')}>{answers}</View>
  </View>;
});

const useStyles = themed(colors => StyleSheet.create({
  row: {flex: 1, flexDirection: 'row', alignItems: 'center', gap: GAP, minWidth: 0, maxWidth: '100%'},
  // A long question gives way to its buttons, which always show.
  shrinks: {flexShrink: 1, minWidth: 0},
  buttons: {flexShrink: 0, flexDirection: 'row', alignItems: 'center', gap: GAP},
  // Header chips' size and hairline, on the raised surface the queued line has.
  chip: {flexShrink: 0, borderRadius: 7, backgroundColor: colors.raised, borderWidth: StyleSheet.hairlineWidth, borderColor: colors.inputBorder},
  question: {flexShrink: 1, minWidth: 0, height: 26, justifyContent: 'center', paddingHorizontal: 8},
  questionButton: {flexDirection: 'row', alignItems: 'center', gap: 5, paddingRight: 6},
  asks: {flexShrink: 1, minWidth: 0, fontSize: 12.5, color: colors.text},
  // Never cut off: it says there is more than the line shows.
  count: {flexShrink: 0, fontSize: 12, color: colors.secondary},
  more: {textAlign: 'center'},
  press: {height: 26, justifyContent: 'center', paddingHorizontal: 9, borderRadius: 7},
  label: {fontSize: 12.5, fontWeight: '500'},
  // Expanded card matches QuestionCard's surface and sits directly over the message box.
  card: {flex: 1, marginHorizontal: -6, gap: 8, padding: 10, borderRadius: 12,
    backgroundColor: colors.raised, borderWidth: StyleSheet.hairlineWidth, borderColor: colors.inputBorder},
  cardHead: {flexDirection: 'row', alignItems: 'center', gap: 8},
  cardToggle: {flex: 1, minWidth: 0, flexDirection: 'row', alignItems: 'center', gap: 5, height: 26, paddingHorizontal: 6, borderRadius: 7},
  cardTitle: {flexShrink: 1, minWidth: 0, fontSize: 12.5, fontWeight: '500', color: colors.text},
  app: {flex: 1, minWidth: 0, flexDirection: 'row', alignItems: 'center', gap: 10, padding: 4, paddingRight: 8, borderRadius: 8},
  arrow: {flexShrink: 0},
  appText: {flexShrink: 1, minWidth: 0, gap: 1},
  appTitle: {fontSize: 13.5, fontWeight: '500', color: colors.text},
  appCommand: {fontFamily: mono, fontSize: 11.5, color: colors.secondary},
  detailScroll: {maxHeight: 220, borderRadius: 8, backgroundColor: colors.code},
  detailInside: {paddingHorizontal: 10, paddingVertical: 8},
  detailText: {fontFamily: mono, fontSize: 12.5, lineHeight: 18, color: colors.text},
}));
