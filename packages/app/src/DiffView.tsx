import React, {memo, useCallback, useEffect, useMemo, useRef, useState} from 'react';
import {ScrollView, StyleSheet, Text, View, type LayoutChangeEvent, type NativeScrollEvent, type NativeSyntheticEvent, type TextStyle, type ViewStyle} from 'react-native';
import {changesSummary, diffLines, type DiffLine} from './changes';
import {mono} from './colors';
import {noFocusRing, web} from './host';
import type {Task} from './protocol';
import {detectLanguage, tokenizeLine, type Language, type Token, type TokenKind} from './syntax';
import {taskName} from './tasks';
import {themed, useTheme} from './theme';
import {PanelHeaderButton} from './ThreadsPanel';

const LINE_HEIGHT = 19;
const FILE_HEIGHT = 35;
const VIRTUALIZE_DIFF_AT = 150;
const DIFF_OVERSCAN = 30;

type DiffStyles = ReturnType<typeof useStyles>;

function tokenStyleFor(kind: TokenKind, styles: DiffStyles): TextStyle | undefined {
  switch (kind) {
    case 'keyword': return styles.tokKeyword;
    case 'string': return styles.tokString;
    case 'comment': return styles.tokComment;
    case 'number': return styles.tokNumber;
    case 'type': return styles.tokType;
    case 'function': return styles.tokFunction;
    case 'property': return styles.tokProperty;
    case 'operator': return styles.tokOperator;
    case 'tag': return styles.tokTag;
    default: return undefined;
  }
}

/** One line of the diff: a file's name over its changes, a hunk's place, or a line kept, added or taken out, coloured as
 * the file's language. */
const DiffRow = memo(function DiffRow({line, tokens, styles}: {line: DiffLine; tokens: Token[] | null; styles: DiffStyles}) {
  const {colors} = useTheme();
  if (line.kind === 'file') return <Text selectable numberOfLines={1} style={styles.file}>{line.text}</Text>;
  if (line.kind === 'meta') return <Text selectable style={[styles.code, styles.meta]}>{line.text}</Text>;
  if (line.kind === 'hunk') return <Text selectable style={[styles.code, styles.hunk]}>{line.text}</Text>;
  const mark = line.text.slice(0, 1) || ' ';
  const tint = line.kind === 'add' ? styles.added : line.kind === 'remove' ? styles.removed : null;
  const markColor = line.kind === 'add' ? colors.pass : line.kind === 'remove' ? colors.danger : colors.faint;
  return <View style={[styles.row, tint]}>
    <Text selectable={false} style={[styles.code, styles.mark, {color: markColor}]}>{mark}</Text>
    <Text selectable style={[styles.code, styles.noWrap]}>
      {tokens && tokens.length ? tokens.map((token, index) => (token.kind === 'plain' ? token.text
        : <Text key={index} style={tokenStyleFor(token.kind, styles)}>{token.text}</Text>)) : ' '}
    </Text>
  </View>;
});

function rowAtOffset(offsets: Float64Array, y: number): number {
  let lo = 0, hi = Math.max(0, offsets.length - 2);
  while (lo < hi) {
    const mid = (lo + hi + 1) >> 1;
    if (offsets[mid] <= y) lo = mid; else hi = mid - 1;
  }
  return lo;
}

/**
 * What a finished task changed, read-only, in the right panel: each file's lines added and taken out. In a folder that
 * is not a git repository, the files it changed.
 */
export const DiffView = memo(function DiffView({channelId, task, load, onBack, onClose}: {
  channelId: string; task: Task; load: (channelId: string, taskId: string) => Promise<string>; onBack: () => void; onClose: () => void;
}) {
  const styles = useStyles();
  const [diff, setDiff] = useState<{text: string} | {error: string} | null>(null);
  const commit = task.landing?.commit ?? null;
  useEffect(() => {
    let live = true;
    setDiff(null);
    load(channelId, task.id).then(text => { if (live) setDiff({text}); },
      cause => { if (live) setDiff({error: cause instanceof Error ? cause.message : String(cause)}); });
    return () => { live = false; };
  }, [channelId, task.id, commit, load]);
  // Pre-tokenize each code line once per diff load using the single-line tokenizer (no cache thrashing or re-lexing).
  const lines = useMemo(() => {
    if (!diff || !('text' in diff)) return [];
    if (!commit) return diff.text.split('\n').filter(Boolean).map(text => ({line: {kind: 'file' as const, text}, tokens: null as Token[] | null}));
    let lang: Language = 'plain';
    return diffLines(diff.text).map(line => {
      if (line.kind === 'file') {
        lang = detectLanguage(line.path ?? line.text);
        return {line, tokens: null as Token[] | null};
      }
      if (line.kind === 'meta' || line.kind === 'hunk') return {line, tokens: null as Token[] | null};
      return {line, tokens: tokenizeLine(line.text.slice(1), lang)};
    });
  }, [diff, commit]);

  const virtualize = lines.length > VIRTUALIZE_DIFF_AT;
  const offsets = useMemo(() => {
    if (!virtualize) return null;
    const out = new Float64Array(lines.length + 1);
    for (let i = 0; i < lines.length; i++) {
      out[i + 1] = out[i] + (lines[i].line.kind === 'file' ? FILE_HEIGHT : LINE_HEIGHT);
    }
    return out;
  }, [lines, virtualize]);

  const scrollY = useRef(0);
  const viewH = useRef(600);
  const [range, setRange] = useState<[number, number]>([0, VIRTUALIZE_DIFF_AT]);
  const updateRange = useCallback((y: number, h: number) => {
    if (!offsets) return;
    const first = Math.max(0, rowAtOffset(offsets, y) - DIFF_OVERSCAN);
    const last = Math.min(lines.length, rowAtOffset(offsets, y + h) + DIFF_OVERSCAN + 1);
    setRange(prev => (prev[0] === first && prev[1] === last ? prev : [first, last]));
  }, [offsets, lines.length]);
  useEffect(() => {
    scrollY.current = 0;
    if (offsets) updateRange(0, viewH.current);
  }, [offsets, updateRange]);
  const onScroll = useCallback((event: NativeSyntheticEvent<NativeScrollEvent>) => {
    scrollY.current = event.nativeEvent.contentOffset.y;
    updateRange(scrollY.current, viewH.current);
  }, [updateRange]);
  const onLayout = useCallback((event: LayoutChangeEvent) => {
    viewH.current = event.nativeEvent.layout.height;
    updateRange(scrollY.current, viewH.current);
  }, [updateRange]);

  const start = virtualize && offsets ? Math.min(range[0], lines.length) : 0;
  const end = virtualize && offsets ? Math.min(range[1], lines.length) : lines.length;
  const topPad = virtualize && offsets ? offsets[start] : 0;
  const bottomPad = virtualize && offsets ? offsets[lines.length] - offsets[end] : 0;
  const visible = virtualize ? lines.slice(start, end) : lines;

  return <>
    <View style={styles.top}>
      <View style={styles.titleRow}>
        <PanelHeaderButton icon="chevronLeft" label="Back to the thread" size={17} onPress={onBack} />
        <View style={styles.titleCopy}>
          <Text selectable={false} numberOfLines={1} style={styles.title}>{`${taskName(task)} · ${task.title}`}</Text>
          {task.landing ? <Text selectable={false} numberOfLines={1} style={styles.sub}>{changesSummary(task.landing)}</Text> : null}
        </View>
      </View>
      <PanelHeaderButton icon="close" label="Close" onPress={onClose} />
    </View>
    <ScrollView {...noFocusRing} style={styles.scroll} contentContainerStyle={styles.body}
      onScroll={virtualize ? onScroll : undefined} onLayout={virtualize ? onLayout : undefined} scrollEventThrottle={32}>
      {diff && 'error' in diff ? <Text style={styles.error}>{diff.error}</Text> : null}
      <ScrollView horizontal {...noFocusRing} contentContainerStyle={styles.sheet}>
        <View style={styles.lines}>
          {topPad > 0 ? <View style={{height: topPad}} /> : null}
          {visible.map(({line, tokens}, idx) => <DiffRow key={start + idx} line={line} tokens={tokens} styles={styles} />)}
          {bottomPad > 0 ? <View style={{height: bottomPad}} /> : null}
        </View>
      </ScrollView>
    </ScrollView>
  </>;
});

const useStyles = themed(colors => StyleSheet.create({
  top: {height: 52, flexDirection: 'row', alignItems: 'center', justifyContent: 'space-between', paddingLeft: 14, paddingRight: 10,
    borderBottomWidth: StyleSheet.hairlineWidth, borderColor: colors.hairline, gap: 6, zIndex: 2},
  titleRow: {flexDirection: 'row', alignItems: 'center', gap: 8, flex: 1, minWidth: 0, marginLeft: -6},
  titleCopy: {flex: 1, minWidth: 0, gap: 1},
  title: {fontSize: 13.5, lineHeight: 18, fontWeight: '600', color: colors.text},
  sub: {fontSize: 11.5, lineHeight: 16, color: colors.muted},
  scroll: {flex: 1},
  body: {paddingTop: 6, paddingBottom: 24},
  sheet: {minWidth: '100%', ...(web ? ({width: 'max-content'} as unknown as ViewStyle) : {})},
  lines: {minWidth: '100%'},
  file: {fontSize: 12.5, lineHeight: 18, fontWeight: '600', color: colors.text, paddingHorizontal: 14, paddingTop: 12, paddingBottom: 5},
  row: {flexDirection: 'row', paddingRight: 14},
  added: {backgroundColor: colors.passTint},
  removed: {backgroundColor: colors.dangerTint},
  code: {fontFamily: mono, fontSize: 12, lineHeight: LINE_HEIGHT, color: colors.text},
  noWrap: {flexShrink: 0, ...(web ? ({whiteSpace: 'pre'} as unknown as TextStyle) : {})},
  mark: {width: 26, paddingLeft: 12, flexShrink: 0},
  hunk: {color: colors.muted, backgroundColor: colors.code, paddingHorizontal: 14},
  meta: {color: colors.muted, paddingHorizontal: 14},
  error: {fontSize: 12.5, lineHeight: 18, color: colors.danger, paddingHorizontal: 14, paddingTop: 10},
  tokKeyword: {color: colors.synKeyword},
  tokString: {color: colors.synString},
  tokComment: {color: colors.synComment},
  tokNumber: {color: colors.synNumber},
  tokType: {color: colors.synType},
  tokFunction: {color: colors.synFunction},
  tokProperty: {color: colors.synProperty},
  tokOperator: {color: colors.synOperator},
  tokTag: {color: colors.synTag},
}));
