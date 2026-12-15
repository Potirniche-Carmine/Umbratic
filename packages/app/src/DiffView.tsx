import React, {memo, useEffect, useMemo, useState} from 'react';
import {ScrollView, StyleSheet, Text, View, type TextStyle, type ViewStyle} from 'react-native';
import {changesSummary, diffLines, type DiffLine} from './changes';
import {mono} from './colors';
import {noFocusRing, web} from './host';
import type {Task} from './protocol';
import {detectLanguage, tokenColor, tokenizeCode, type Language} from './syntax';
import {taskName} from './tasks';
import {themed, useTheme} from './theme';
import {PanelHeaderButton} from './ThreadsPanel';

const LINE_HEIGHT = 19;

/** One line of the diff: a file's name over its changes, a hunk's place, or a line kept, added or taken out, coloured as
 * the file's language. */
const DiffRow = memo(function DiffRow({line, lang}: {line: DiffLine; lang: Language}) {
  const {colors} = useTheme(); const styles = useStyles();
  if (line.kind === 'file') return <Text selectable numberOfLines={1} style={styles.file}>{line.text}</Text>;
  if (line.kind === 'meta') return <Text selectable style={[styles.code, styles.meta]}>{line.text}</Text>;
  if (line.kind === 'hunk') return <Text selectable style={[styles.code, styles.hunk]}>{line.text}</Text>;
  const mark = line.text.slice(0, 1) || ' ';
  const tokens = tokenizeCode(line.text.slice(1), lang)[0] ?? [];
  const tint = line.kind === 'add' ? styles.added : line.kind === 'remove' ? styles.removed : null;
  const markColor = line.kind === 'add' ? colors.pass : line.kind === 'remove' ? colors.danger : colors.faint;
  return <View style={[styles.row, tint]}>
    <Text selectable={false} style={[styles.code, styles.mark, {color: markColor}]}>{mark}</Text>
    <Text selectable style={[styles.code, styles.noWrap]}>
      {tokens.length ? tokens.map((token, index) => (token.kind === 'plain' ? token.text
        : <Text key={index} style={{color: tokenColor(token.kind, colors)}}>{token.text}</Text>)) : ' '}
    </Text>
  </View>;
});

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
  // Each line with the language of the file it is in.
  const lines = useMemo(() => {
    if (!diff || !('text' in diff)) return [];
    if (!commit) return diff.text.split('\n').filter(Boolean).map(text => ({line: {kind: 'file' as const, text}, lang: 'plain' as const}));
    let lang: Language = 'plain';
    return diffLines(diff.text).map(line => {
      if (line.kind === 'file') lang = detectLanguage(line.path ?? line.text);
      return {line, lang};
    });
  }, [diff, commit]);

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
    <ScrollView {...noFocusRing} style={styles.scroll} contentContainerStyle={styles.body}>
      {diff && 'error' in diff ? <Text style={styles.error}>{diff.error}</Text> : null}
      <ScrollView horizontal {...noFocusRing} contentContainerStyle={styles.sheet}>
        <View style={styles.lines}>
          {lines.map(({line, lang}, index) => <DiffRow key={index} line={line} lang={lang} />)}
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
}));
