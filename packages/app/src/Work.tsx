import React, {memo, useCallback, useEffect, useMemo, useRef, useState, useSyncExternalStore} from 'react';
import {StyleSheet, Text, View} from 'react-native';
import {mono} from './colors';
import {Hoverable} from './controls';
import {noFocusRing} from './host';
import {Icon} from './Icon';
import {ImageLightbox} from './ImageLightbox';
import {FileLink, Markdown, namesFile} from './Markdown';
import {listenNote, listenSpeed, listenStream, noteOf, speedOf, streamOf} from './notes';
import type {MessageImage, Step} from './protocol';
import {outputEnd, stepPictures, stepRows, type StepRow} from './runs';
import {stretches, summary} from './stretches';
import {themed, useTheme} from './theme';
import {KeptThumb, STEP_PICTURE, type ImagePreview} from './Thumb';

/** The lines of a command, and of what it printed, that show before the rest is asked for. */
const GIVEN_LINES = 4;
const OUTPUT_LINES = 8;
/** A command of this many letters wraps past `GIVEN_LINES` lines in a narrow panel. */
const GIVEN_LETTERS = 140;
/** The steps of a stretch of tools that show before the rest is asked for. */
const FIRST_ROWS = 5;
/** Steps fetched from the tail of an agent's run when it opens, keeping long runs instant on open. */
const STEP_PAGE = 40;
/** Steps fetched each time earlier ones are asked for: few reads that each draw again, not many. */
const EARLIER_PAGE = 200;
const EMPTY_STEPS: Step[] = [];

/** How much of a command and of what it printed, or of a stretch's steps, shows: none, the start, or all of it. */
type Shown = 'none' | 'some' | 'all';

/** Where an agent's steps come from: tail-paginated SQLite reads, LRU cache, and scoped live stream. */
export type StepsSource = {
  channelId?: string;
  load: (runId: string, handle: string, options?: {limit?: number; beforeId?: number}) => Promise<Step[]>;
  listen: (heard: (step: Step) => void) => () => void;
  cached?: (runId: string, handle: string) => {steps: Step[]; hasMore: boolean} | null;
  cache?: (runId: string, handle: string, steps: Step[], hasMore: boolean) => void;
  /** Asks for the log's live steps for as long as it is on screen. Returns what stops them. */
  watch?: (target: {runId: string; handle: string}) => () => void;
};

function useChannelStore<T>(
  store: {
    listen: (c: string | null | undefined, h: string, fn: () => void) => () => void;
    read: (c: string | null | undefined, h: string) => T;
    fallback: T;
  },
  channelId: string | null | undefined,
  handle: string,
): T {
  const subscribe = useCallback((fn: () => void) => store.listen(channelId, handle, fn), [store, channelId, handle]);
  return useSyncExternalStore(subscribe, () => store.read(channelId, handle), () => store.fallback);
}

const NOTE_STORE = {listen: listenNote, read: noteOf, fallback: ''};
const STREAM_STORE = {listen: listenStream, read: streamOf, fallback: ''};
const SPEED_STORE = {listen: listenSpeed, read: speedOf, fallback: null as number | null};

/** What an agent is doing right now, in its own words: empty while it is not at work, or has not said. */
export const useNote = (channelId: string | null | undefined, handle: string): string => useChannelStore(NOTE_STORE, channelId, handle);

/** Live streaming response text as an agent writes it: empty when idle. */
export const useStream = (channelId: string | null | undefined, handle: string): string => useChannelStore(STREAM_STORE, channelId, handle);

/** Live local-model generation speed (`tok/s`) for one agent, or undefined when idle. */
export const useSpeed = (channelId: string | null | undefined, handle: string): number | undefined =>
  useChannelStore(SPEED_STORE, channelId, handle) ?? undefined;

function mergeSteps(existing: Step[], incoming: Step[]): Step[] {
  if (!incoming.length) return existing;
  if (!existing.length) return incoming;
  const byId = new Map(existing.map(s => [s.id, s]));
  let changed = false;
  for (const step of incoming) {
    if (!byId.has(step.id)) {
      byId.set(step.id, step);
      changed = true;
    }
  }
  return changed ? [...byId.values()].sort((a, b) => a.id - b.id) : existing;
}

/**
 * Loads an agent's tool steps by default from the tail (`STEP_PAGE` at a time), hydrating instantly from the client
 * LRU cache, subscribing to the scoped live stream on the engine socket, and loading earlier pages on demand.
 */
export function useSteps(source: StepsSource, runId: string, handle: string, enabled = true): {
  steps: Step[]; loading: boolean; hasMore: boolean; loadingEarlier: boolean; loadEarlier: () => void;
} {
  const initial = enabled ? (source.cached?.(runId, handle) ?? null) : null;
  const [steps, setSteps] = useState<Step[]>(() => initial?.steps ?? EMPTY_STEPS);
  const [hasMore, setHasMore] = useState<boolean>(() => initial?.hasMore ?? false);
  const [loading, setLoading] = useState<boolean>(() => enabled && !initial);
  const [loadingEarlier, setLoadingEarlier] = useState(false);
  const stateRef = useRef({steps, hasMore});
  stateRef.current = {steps, hasMore};

  useEffect(() => {
    if (!enabled) {
      stateRef.current = {steps: EMPTY_STEPS, hasMore: false};
      setSteps(EMPTY_STEPS);
      setHasMore(false);
      setLoading(false);
      setLoadingEarlier(false);
      return;
    }
    let wanted = true;
    const hit = source.cached?.(runId, handle) ?? null;
    const startSteps = hit?.steps ?? EMPTY_STEPS;
    const startMore = hit?.hasMore ?? false;
    stateRef.current = {steps: startSteps, hasMore: startMore};
    setSteps(startSteps);
    setHasMore(startMore);
    setLoading(!hit);
    setLoadingEarlier(false);

    const unwatch = source.watch?.({runId, handle});
    const queued: Step[] = [];
    let flushTimer: ReturnType<typeof setTimeout> | null = null;
    const apply = (next: Step[], nextHasMore: boolean) => {
      stateRef.current = {steps: next, hasMore: nextHasMore};
      setSteps(next);
      setHasMore(nextHasMore);
      source.cache?.(runId, handle, next, nextHasMore);
    };
    const flush = () => {
      flushTimer = null;
      if (!wanted || !queued.length) return;
      const next = mergeSteps(stateRef.current.steps, queued.splice(0));
      if (next !== stateRef.current.steps) apply(next, stateRef.current.hasMore);
    };
    const off = source.listen(step => {
      if ((source.channelId && step.channelId !== source.channelId) || step.runId !== runId || step.handle !== handle) return;
      queued.push(step);
      flushTimer ??= setTimeout(flush, 32);
    });
    void source.load(runId, handle, {limit: STEP_PAGE + 1}).then(raw => {
      if (!wanted) return;
      const fetchedMore = raw.length > STEP_PAGE;
      const page = fetchedMore ? raw.slice(-STEP_PAGE) : raw;
      const prev = stateRef.current.steps;
      // If more than a full page arrived while this agent wasn't open, reset to the contiguous tail so there is never a gap.
      const gapped = fetchedMore && (prev.at(-1)?.id ?? Infinity) < (page.at(0)?.id ?? -Infinity);
      const merged = mergeSteps(gapped ? page : mergeSteps(prev, page), queued.splice(0));
      apply(merged, gapped ? fetchedMore : (stateRef.current.hasMore || fetchedMore));
      setLoading(false);
    }, () => { if (wanted) setLoading(false); });

    return () => {
      wanted = false;
      off();
      unwatch?.();
      if (flushTimer !== null) clearTimeout(flushTimer);
    };
  }, [source, runId, handle, enabled]);

  const loadEarlier = useCallback(() => {
    const oldest = stateRef.current.steps.at(0)?.id;
    if (loadingEarlier || oldest === undefined) return;
    setLoadingEarlier(true);
    void source.load(runId, handle, {limit: EARLIER_PAGE + 1, beforeId: oldest}).then(raw => {
      const olderMore = raw.length > EARLIER_PAGE;
      const next = mergeSteps(stateRef.current.steps, olderMore ? raw.slice(-EARLIER_PAGE) : raw);
      stateRef.current = {steps: next, hasMore: olderMore};
      setSteps(next);
      setHasMore(olderMore);
      source.cache?.(runId, handle, next, olderMore);
      setLoadingEarlier(false);
    }, () => setLoadingEarlier(false));
  }, [source, runId, handle, loadingEarlier]);

  return {steps, loading, hasMore, loadingEarlier, loadEarlier};
}

/** An agent's steps, in the order it took them: what it wrote on the way, and between, one line for each stretch of
 * tools it used. `inline` draws them in the chat, on the line down from the request's face, rather than in the
 * side panel's log. */
export const Steps = memo(function Steps({steps, inline, onOpenFile}: {steps: Step[]; inline?: boolean; onOpenFile?: (path: string) => void}) {
  /** The words and the pictures of a text, in turn. */
  const parts = useMemo(() => stretches(stepRows(steps)), [steps]);
  return <>{parts.map(part => {
    if (part.type === 'said') return <Did key={part.key} step={part.row.step} inline={inline} onOpenFile={onOpenFile} />;
    // One tool by itself is its own line, which says more than a sum of one.
    const solo = part.rows.length === 1 ? part.rows.at(0) : null;
    if (solo) return <Did key={solo.step.id} step={solo.step} output={solo.output} inner={solo.inner} inline={inline} onOpenFile={onOpenFile} />;
    return <Stretch key={part.key} rows={part.rows} inline={inline} onOpenFile={onOpenFile} />;
  })}</>;
});

function nextShown(now: Shown, canExpandAll: boolean): Shown {
  if (now === 'none') return 'some';
  if (now === 'some' && canExpandAll) return 'all';
  return 'none';
}

function FoldRow({label, accessibilityLabel, count, shown, inline, nested, onPress, children}: {
  label: string; accessibilityLabel?: string; count?: number; shown: Shown;
  inline?: boolean; nested?: boolean; onPress: () => void; children?: React.ReactNode;
}) {
  const {colors} = useTheme();
  const styles = useStyles();
  return <View style={styles.tool}>
    <View style={inline && !nested ? styles.nodeInline : styles.node}><View style={inline ? styles.nodeDotInline : styles.nodeDot} /></View>
    <Hoverable accessibilityRole="button" accessibilityLabel={accessibilityLabel} accessibilityState={{expanded: shown !== 'none'}}
      onPress={onPress} style={({hovered, pressed}) => [styles.fold, hovered && {backgroundColor: colors.fill}, pressed && {opacity: 0.72}]}>
      {({hovered}) => {
        let iconColor = colors.faint;
        if (inline) iconColor = hovered ? colors.text : colors.secondary;
        return <>
          <Text selectable={false} numberOfLines={shown === 'none' ? 2 : undefined} style={[styles.toolText, inline && styles.toolTextInline]}>{label}</Text>
          {count ? <Text selectable={false} style={styles.count}>{count === 1 ? '1 step' : `${count} steps`}</Text> : null}
          <Icon name={shown === 'none' ? 'chevronRight' : 'chevronDown'} color={iconColor} size={inline ? 14 : 11} />
        </>;
      }}
    </Hoverable>
    {children}
  </View>;
}

const Stretch = memo(function Stretch({rows, inline, onOpenFile}: {rows: StepRow[]; inline?: boolean; onOpenFile?: (path: string) => void}) {
  const styles = useStyles();
  const [shown, setShown] = useState<Shown>('none');
  const words = useMemo(() => summary(rows), [rows]);
  const long = rows.length > FIRST_ROWS;
  const showing = shown === 'some' && long ? rows.slice(0, FIRST_ROWS) : rows;
  return <FoldRow label={words} accessibilityLabel={words} shown={shown} inline={inline} onPress={() => setShown(now => nextShown(now, long))}>
    {shown !== 'none' ? <View style={styles.inner}>
      {showing.map(row => <Did key={row.step.id} step={row.step} output={row.output} inner={row.inner} inline={inline} nested onOpenFile={onOpenFile} />)}
      {shown === 'some' && long ? <Hoverable accessibilityRole="button" hitSlop={6} onPress={() => setShown('all')}
        style={({hovered, pressed}) => [styles.more, hovered && {opacity: 0.8}, pressed && {opacity: 0.6}]}>
        <Text selectable={false} style={styles.moreText}>{`Show all ${rows.length}`}</Text>
      </Hoverable> : null}
    </View> : null}
  </FoldRow>;
});

function countRows(rows: StepRow[]): number {
  let total = 0;
  for (const row of rows) total += 1 + (row.inner ? countRows(row.inner) : 0);
  return total;
}

/** Slices the first `most` lines of `text` and counts total lines without allocating a full split array. */
function outputStart(text: string, most: number): {text: string; lines: number; cut: boolean} {
  const lines = text.split('\n');
  if (lines.length <= most) return {text, lines: lines.length, cut: false};
  return {text: lines.slice(0, most).join('\n'), lines: lines.length, cut: true};
}

function detailFileList(step: Step, onOpenFile?: (path: string) => void): string[] | null {
  if (step.kind !== 'tool' || !onOpenFile || !step.detail) return null;
  const lines = step.detail.split('\n').map(l => l.trim()).filter(Boolean);
  return lines.length > 0 && lines.length <= 20 && lines.every(namesFile) ? lines : null;
}

function FoldableStep({step, command, output, inner, pictures, inline, nested, onOpenFile}: {
  step: Step; command: string | null; output?: Step; inner?: StepRow[]; pictures: MessageImage[];
  inline?: boolean; nested?: boolean; onOpenFile?: (path: string) => void;
}) {
  const styles = useStyles();
  const [shown, setShown] = useState<Shown>('none');
  const long = (command ? command.length > GIVEN_LETTERS || outputStart(command, GIVEN_LINES).cut : false)
    || (output ? outputEnd(output.body, OUTPUT_LINES).cut : false);
  return <FoldRow label={step.body} count={inner ? countRows(inner) : 0} shown={shown} inline={inline} nested={nested}
    onPress={() => setShown(now => nextShown(now, long))}>
    {pictures.length ? <Pictures images={pictures} /> : null}
    {shown !== 'none' ? <>
      {command ? <Text selectable {...noFocusRing} numberOfLines={shown === 'some' ? GIVEN_LINES : undefined} style={styles.mono}>{command}</Text> : null}
      {output ? <Mono text={output.body} most={OUTPUT_LINES} end boxed whole={shown === 'all'}
        onWhole={whole => setShown(whole ? 'all' : 'some')} /> : null}
      {inner ? <View style={styles.inner}>
        {inner.map(row => <Did key={row.step.id} step={row.step} output={row.output} inner={row.inner} inline={inline} nested onOpenFile={onOpenFile} />)}
      </View> : null}
    </> : null}
  </FoldRow>;
}

function DetailFilesList({files, onOpenFile}: {files: string[]; onOpenFile: (path: string) => void}) {
  const {colors} = useTheme();
  const styles = useStyles();
  return <View style={styles.detailFiles}>
    {files.map((file, index) => (
      <Hoverable key={index} accessibilityRole="link" accessibilityLabel={`Open ${file}`} onPress={() => onOpenFile(file)}
        style={({hovered, pressed}) => [styles.detailFileRow, hovered && {backgroundColor: colors.fill}, pressed && {opacity: 0.72}]}>
        <Icon name="file" color={colors.link} size={12} />
        <Text selectable={false} numberOfLines={1} style={styles.detailFileText}>{file}</Text>
      </Hoverable>
    ))}
  </View>;
}

function parseBodyFile(step: Step, detailFiles: string[] | null, onOpenFile?: (path: string) => void): {verb: string; path: string} | null {
  if (detailFiles || !onOpenFile) return null;
  const m = /^(Reading|Editing|Writing)\s+(.+)$/.exec(step.body.trim());
  if (!m) return null;
  const [, verb = '', path = ''] = m;
  return namesFile(path) ? {verb, path} : null;
}

function PlainToolStep({step, detailFiles, pictures, inline, nested, onOpenFile}: {
  step: Step; detailFiles: string[] | null; pictures: MessageImage[]; inline?: boolean; nested?: boolean; onOpenFile?: (path: string) => void;
}) {
  const styles = useStyles();
  const bodyFile = parseBodyFile(step, detailFiles, onOpenFile);
  return <View style={styles.tool}>
    <View style={inline && !nested ? styles.nodeInline : styles.node}><View style={inline ? styles.nodeDotInline : styles.nodeDot} /></View>
    {bodyFile && onOpenFile
      ? <Text selectable {...noFocusRing} style={[styles.toolText, inline && styles.toolTextInline]}>{`${bodyFile.verb} `}<FileLink code={bodyFile.path}
        onPress={onOpenFile} style={styles.toolFile} /></Text>
      : <Text selectable {...noFocusRing} style={[styles.toolText, inline && styles.toolTextInline]}>{step.body}</Text>}
    {pictures.length ? <Pictures images={pictures} /> : null}
    {detailFiles && onOpenFile ? <DetailFilesList files={detailFiles} onOpenFile={onOpenFile} /> : null}
  </View>;
}

const Did = memo(function Did({step, output, inner, inline, nested, onOpenFile}: {
  step: Step; output?: Step; inner?: StepRow[]; inline?: boolean; nested?: boolean; onOpenFile?: (path: string) => void;
}) {
  const {colors} = useTheme();
  const styles = useStyles();
  if (step.kind === 'text') {
    return <Markdown body={step.body} style={inline ? styles.saidInline : styles.said} surface={inline ? colors.bg : colors.panel}
      onFilePress={onOpenFile} />;
  }
  if (step.kind === 'output') return <Mono text={step.body} most={OUTPUT_LINES} end boxed />;
  const detailFiles = detailFileList(step, onOpenFile);
  const command = detailFiles ? null : step.detail;
  const pictures = stepPictures(step);
  if (command || output || inner) {
    return <FoldableStep step={step} command={command} output={output} inner={inner} pictures={pictures} inline={inline} nested={nested}
      onOpenFile={onOpenFile} />;
  }
  return <PlainToolStep step={step} detailFiles={detailFiles} pictures={pictures} inline={inline} nested={nested} onOpenFile={onOpenFile} />;
});

/** The pictures a tool looked at, small under its line in a row that wraps: one pressed opens larger. */
const Pictures = memo(function Pictures({images}: {images: MessageImage[]}) {
  const styles = useStyles();
  const [preview, setPreview] = useState<ImagePreview | null>(null);
  return <View style={styles.pictures}>
    {images.map((image, index) => <KeptThumb key={`${image.path}-${index}`} image={image} bounds={STEP_PICTURE} label="View the picture"
      onPreview={setPreview} />)}
    {preview ? <ImageLightbox uri={preview.uri} suggestedName={preview.suggestedName} thumbUri={preview.thumbUri} initialSize={preview.initialSize}
      loadFull={preview.loadFull} onClose={() => setPreview(null)} /> : null}
  </View>;
});

/** What a command printed. A long one shows `most` lines, its last with `end`, and a line that opens the rest: by
 * itself, or as `whole` and `onWhole` have it when the step it belongs to keeps how much shows. */
const Mono = memo(function Mono({text, most, end, boxed, whole: held, onWhole}: {
  text: string; most: number; end?: boolean; boxed?: boolean; whole?: boolean; onWhole?: (whole: boolean) => void;
}) {
  const styles = useStyles();
  const [own, setOwn] = useState(false);
  const whole = held ?? own;
  const clipped = useMemo(() => (end ? outputEnd(text, most) : outputStart(text, most)), [text, most, end]);
  const shown = whole || !clipped.cut ? text : clipped.text;
  const more = clipped.cut ? <Hoverable accessibilityRole="button" hitSlop={6} onPress={() => (onWhole ? onWhole(!whole) : setOwn(!whole))}
    style={({hovered, pressed}) => [styles.more, hovered && {opacity: 0.8}, pressed && {opacity: 0.6}]}>
    <Text selectable={false} style={styles.moreText}>{whole ? 'Show less' : `Show all ${clipped.lines} lines`}</Text>
  </Hoverable> : null;
  return <View style={boxed ? styles.box : styles.monoWrap}>
    {end ? more : null}
    <Text selectable {...noFocusRing} style={[styles.mono, boxed && styles.printed]}>{shown}</Text>
    {end ? null : more}
  </View>;
});

const useStyles = themed(colors => StyleSheet.create({
  tool: {gap: 3, minWidth: 0, maxWidth: '100%'},
  node: {position: 'absolute', left: -20.5, top: 6, width: 8, height: 8, alignItems: 'center', justifyContent: 'center'},
  nodeDot: {width: 7, height: 7, borderRadius: 3.5, borderWidth: 1.5, borderColor: colors.faint, backgroundColor: colors.panel},
  toolText: {fontSize: 13, lineHeight: 19, color: colors.secondary, flexShrink: 1},
  toolFile: {lineHeight: 19},
  // The line of a command, which opens it: as wide as its words, on a ground of its own when pointed at.
  fold: {flexDirection: 'row', alignItems: 'center', gap: 4, alignSelf: 'flex-start', maxWidth: '100%', paddingHorizontal: 6, marginLeft: -6,
    borderRadius: 6},
  pictures: {flexDirection: 'row', flexWrap: 'wrap', alignItems: 'flex-start', gap: 6, marginTop: 3, marginBottom: 2},
  detailFiles: {gap: 2, alignItems: 'flex-start', minWidth: 0, maxWidth: '100%'},
  detailFileRow: {flexDirection: 'row', alignItems: 'center', gap: 5, maxWidth: '100%', paddingHorizontal: 6, paddingVertical: 2, marginLeft: -6,
    borderRadius: 6},
  detailFileText: {fontFamily: mono, fontSize: 12, lineHeight: 17, color: colors.link, flexShrink: 1},
  count: {fontSize: 12, lineHeight: 19, color: colors.faint, flexShrink: 0},
  // What a sub-agent of the CLI's own did: on a line of its own under the step that started it, as the log is.
  inner: {marginTop: 6, marginBottom: 2, paddingLeft: 16, gap: 10, borderLeftWidth: 1, borderColor: colors.hairline, minWidth: 0, maxWidth: '100%'},
  said: {fontSize: 13, lineHeight: 19, color: colors.secondary},
  // In the chat: the steps hang on the chat's line down from the request's face (its centre 24px left of the
  // words), and what the agent writes on the way reads a size under its answer.
  nodeInline: {position: 'absolute', left: -28, top: 6, width: 8, height: 8, alignItems: 'center', justifyContent: 'center'},
  nodeDotInline: {width: 7, height: 7, borderRadius: 3.5, borderWidth: 1.5, borderColor: colors.muted, backgroundColor: colors.bg},
  toolTextInline: {fontSize: 13.5, lineHeight: 19},
  saidInline: {fontSize: 14, lineHeight: 21, color: colors.secondary},
  monoWrap: {minWidth: 0, maxWidth: '100%'},
  mono: {fontFamily: mono, fontSize: 12, lineHeight: 17, color: colors.muted, flexShrink: 1},
  box: {width: '100%', minWidth: 0, backgroundColor: colors.code, borderRadius: 9, paddingHorizontal: 11, paddingVertical: 8, gap: 4, overflow: 'hidden'},
  printed: {color: colors.secondary},
  more: {alignSelf: 'flex-start'},
  moreText: {fontSize: 12, lineHeight: 17, color: colors.muted, fontWeight: '500'},
}));
