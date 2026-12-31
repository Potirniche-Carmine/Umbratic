import React, {memo, useCallback, useEffect, useMemo, useRef, useState} from 'react';
import {ScrollView, StyleSheet, Text, View, type LayoutChangeEvent, type NativeScrollEvent, type NativeSyntheticEvent} from 'react-native';
import {changesSummary, diffLines, type DiffLine} from './changes';
import {mono} from './colors';
import {noFocusRing, web} from './host';
import type {Task} from './protocol';
import {detectLanguage, tokenColor, tokenizeLine, type Language, type Token} from './syntax';
import {taskName} from './tasks';
import {themed, useTheme} from './theme';
import {PanelHeaderButton} from './ThreadsPanel';

const LINE_HEIGHT = 19;
const FILE_HEIGHT = 35;
const VIRTUALIZE_DIFF_AT = 150;
const DIFF_OVERSCAN = 30;
const WEB_SHEET: Record<string, string> = web ? {width: 'max-content'} : {};
const WEB_NOWRAP: Record<string, string> = web ? {whiteSpace: 'pre'} : {};

type DiffStyles = ReturnType<typeof useStyles>;

/** One line of the diff: a file's name over its changes, a hunk's place, or a line kept, added or taken out, coloured as
 * the file's language. */
const DiffRow = memo(function DiffRow({line, tokens, styles}: {line: DiffLine; tokens: Token[] | null; styles: DiffStyles}) {
  const {colors} = useTheme();
  if (line.kind === 'file') return <Text selectable numberOfLines={1} style={styles.file}>{line.text}</Text>;
  if (line.kind === 'meta') return <Text selectable style={[styles.code, styles.meta]}>{line.text}</Text>;
  if (line.kind === 'hunk') return <Text selectable style={[styles.code, styles.hunk]}>{line.text}</Text>;
  const mark = line.text.slice(0, 1) || ' ';
  let tint = null;
  let markColor = colors.faint;
  if (line.kind === 'add') {
    tint = styles.added;
    markColor = colors.pass;
  } else if (line.kind === 'remove') {
    tint = styles.removed;
    markColor = colors.danger;
  }
  return <View style={[styles.row, tint]}>
    <Text selectable={false} style={[styles.code, styles.mark, {color: markColor}]}>{mark}</Text>
    <Text selectable style={[styles.code, styles.noWrap]}>
      {tokens?.length ? tokens.map((token, index) => (token.kind === 'plain' ? token.text
        : <Text key={index} style={{color: tokenColor(token.kind, colors)}}>{token.text}</Text>)) : ' '}
    </Text>
  </View>;
});

function rowAtOffset(offsets: Float64Array, y: number): number {
  let lo = 0;
  let hi = Math.max(0, offsets.length - 2);
  while (lo < hi) {
    const mid = (lo + hi + 1) >> 1;
    if ((offsets[mid] ?? 0) <= y) lo = mid; else hi = mid - 1;
  }
  return lo;
}

type DiffState = {kind: 'loading'} | {kind: 'ready'; text: string} | {kind: 'error'; error: string};

function tokenizeDiff(diff: DiffState, commit: string | null) {
  if (diff.kind !== 'ready') return [];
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
}

function useDiffVirtualization(lines: {line: DiffLine; tokens: Token[] | null}[]) {
  const virtualize = lines.length > VIRTUALIZE_DIFF_AT;
  const offsets = useMemo(() => {
    if (!virtualize) return null;
    const out = new Float64Array(lines.length + 1);
    for (const [i, item] of lines.entries()) out[i + 1] = (out[i] ?? 0) + (item.line.kind === 'file' ? FILE_HEIGHT : LINE_HEIGHT);
    return out;
  }, [lines, virtualize]);
  const scrollY = useRef(0);
  const viewH = useRef(600);
  const [range, setRange] = useState<[number, number]>([0, VIRTUALIZE_DIFF_AT]);
  const updateRange = useCallback((y: number, h: number) => {
    if (!offsets) return;
    const first = Math.max(0, rowAtOffset(offsets, y) - DIFF_OVERSCAN);
    // A line under a list item that is indented carries the item on.
    const last = Math.min(lines.length, rowAtOffset(offsets, y + h) + DIFF_OVERSCAN + 1);
    setRange(prev => (prev[0] === first && prev[1] === last ? prev : [first, last]));
  }, [offsets, lines.length]);
  useEffect(() => {
    scrollY.current = 0;
    if (offsets) updateRange(0, viewH.current);
  }, [offsets, updateRange]);
  const onScroll = useCallback((e: NativeSyntheticEvent<NativeScrollEvent>) => {
    scrollY.current = e.nativeEvent.contentOffset.y;
    updateRange(scrollY.current, viewH.current);
  }, [updateRange]);
  const onLayout = useCallback((e: LayoutChangeEvent) => {
    viewH.current = e.nativeEvent.layout.height;
    updateRange(scrollY.current, viewH.current);
  }, [updateRange]);
  const activeOffsets = virtualize ? offsets : null;
  const start = activeOffsets ? Math.min(range[0], lines.length) : 0;
  const end = activeOffsets ? Math.min(range[1], lines.length) : lines.length;
  return {
    virtualize, start, visible: virtualize ? lines.slice(start, end) : lines,
    topPad: activeOffsets ? (activeOffsets[start] ?? 0) : 0,
    bottomPad: activeOffsets ? (activeOffsets[lines.length] ?? 0) - (activeOffsets[end] ?? 0) : 0,
    onScroll, onLayout,
  };
}

/**
 * What a finished task changed, read-only, in the right panel: each file's lines added and taken out. In a folder that
 * is not a git repository, the files it changed.
 */
export const DiffView = memo(function DiffView({channelId, task, load, onBack, onClose}: {
  channelId: string; task: Task; load: (channelId: string, taskId: string) => Promise<string>; onBack: () => void; onClose: () => void;
}) {
  const styles = useStyles();
  const [diff, setDiff] = useState<DiffState>({kind: 'loading'});
  const commit = task.landing?.commit ?? null;
  useEffect(() => {
    let live = true;
    setDiff({kind: 'loading'});
    void load(channelId, task.id).then(
      text => { if (live) setDiff({kind: 'ready', text}); },
      cause => { if (live) setDiff({kind: 'error', error: cause instanceof Error ? cause.message : String(cause)}); },
    );
    return () => { live = false; };
  }, [channelId, task.id, commit, load]);
  const lines = useMemo(() => tokenizeDiff(diff, commit), [diff, commit]);
  const v = useDiffVirtualization(lines);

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
      onScroll={v.virtualize ? v.onScroll : undefined} onLayout={v.virtualize ? v.onLayout : undefined} scrollEventThrottle={32}>
      {diff.kind === 'error' ? <Text style={styles.error}>{diff.error}</Text> : null}
      <ScrollView horizontal {...noFocusRing} contentContainerStyle={[styles.sheet, WEB_SHEET]}>
        <View style={styles.lines}>
          {v.topPad > 0 ? <View style={{height: v.topPad}} /> : null}
          {v.visible.map(({line, tokens}, idx) => <DiffRow key={v.start + idx} line={line} tokens={tokens} styles={styles} />)}
          {v.bottomPad > 0 ? <View style={{height: v.bottomPad}} /> : null}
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
  sheet: {minWidth: '100%'},
  lines: {minWidth: '100%'},
  file: {fontSize: 12.5, lineHeight: 18, fontWeight: '600', color: colors.text, paddingHorizontal: 14, paddingTop: 12, paddingBottom: 5},
  row: {flexDirection: 'row', paddingRight: 14},
  added: {backgroundColor: colors.passTint},
  removed: {backgroundColor: colors.dangerTint},
  code: {fontFamily: mono, fontSize: 12, lineHeight: LINE_HEIGHT, color: colors.text},
  noWrap: {flexShrink: 0, ...WEB_NOWRAP},
  mark: {width: 26, paddingLeft: 12, flexShrink: 0},
  hunk: {color: colors.muted, backgroundColor: colors.code, paddingHorizontal: 14},
  meta: {color: colors.muted, paddingHorizontal: 14},
  error: {fontSize: 12.5, lineHeight: 18, color: colors.danger, paddingHorizontal: 14, paddingTop: 10},
}));
