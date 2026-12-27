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
/** How much of a command and of what it printed, or of a stretch's steps, shows: none, the start, or all of it. */
type Shown = 'none' | 'some' | 'all';
/** Steps fetched from the tail of an agent's run when it opens, keeping long runs instant on open. */
const STEP_PAGE = 40;
/** Steps fetched each time earlier ones are asked for: few reads that each draw again, not many. */
const EARLIER_PAGE = 200;
const EMPTY_STEPS: Step[] = [];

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

/** What an agent is doing right now, in its own words: empty while it is not at work, or has not said. */
export function useNote(channelId: string | null | undefined, handle: string): string {
  const subscribe = useCallback((listener: () => void) => listenNote(channelId, handle, listener), [channelId, handle]);
  return useSyncExternalStore(subscribe, () => noteOf(channelId, handle), () => '');
}

/** Live streaming response text as an agent writes it: empty when idle or not streaming. */
export function useStream(channelId: string | null | undefined, handle: string): string {
  const subscribe = useCallback((listener: () => void) => listenStream(channelId, handle, listener), [channelId, handle]);
  return useSyncExternalStore(subscribe, () => streamOf(channelId, handle), () => '');
}

/** Live local-model generation speed (`tok/s`) for one agent, or undefined when idle. */
export function useSpeed(channelId: string | null | undefined, handle: string): number | undefined {
  const subscribe = useCallback((listener: () => void) => listenSpeed(channelId, handle, listener), [channelId, handle]);
  return useSyncExternalStore(subscribe, () => speedOf(channelId, handle), () => undefined);
}

function mergeSteps(existing: Step[], incoming: Step[]): Step[] {
  if (!incoming.length) return existing;
  if (!existing.length) return incoming;
  // Fast path: incoming live batch is strictly newer than existing tail (O(k) append without Map/sort).
  const lastId = existing[existing.length - 1].id;
  let allAfter = true;
  let prev = lastId;
  for (let i = 0; i < incoming.length; i++) {
    if (incoming[i].id <= prev) { allAfter = false; break; }
    prev = incoming[i].id;
  }
  if (allAfter) return existing.concat(incoming);
  // Fast path: incoming older page is strictly older than existing head.
  if (incoming[incoming.length - 1].id < existing[0].id) {
    let sorted = true;
    for (let i = 1; i < incoming.length; i++) {
      if (incoming[i].id <= incoming[i - 1].id) { sorted = false; break; }
    }
    if (sorted) return incoming.concat(existing);
  }
  const byId = new Map<number, Step>();
  for (let i = 0; i < existing.length; i++) byId.set(existing[i].id, existing[i]);
  let changed = false;
  for (let i = 0; i < incoming.length; i++) {
    const step = incoming[i];
    if (!byId.has(step.id)) {
      byId.set(step.id, step);
      changed = true;
    }
  }
  if (!changed) return existing;
  return Array.from(byId.values()).sort((a, b) => a.id - b.id);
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
  const stepsRef = useRef(steps);
  stepsRef.current = steps;
  const hasMoreRef = useRef(hasMore);
  hasMoreRef.current = hasMore;

  useEffect(() => {
    if (!enabled) {
      stepsRef.current = EMPTY_STEPS;
      hasMoreRef.current = false;
      setSteps(EMPTY_STEPS);
      setHasMore(false);
      setLoading(false);
      setLoadingEarlier(false);
      return;
    }
    let wanted = true;
    const hit = source.cached?.(runId, handle) ?? null;
    if (hit) {
      stepsRef.current = hit.steps;
      hasMoreRef.current = hit.hasMore;
      setSteps(hit.steps);
      setHasMore(hit.hasMore);
      setLoading(false);
    } else {
      stepsRef.current = EMPTY_STEPS;
      hasMoreRef.current = false;
      setSteps(EMPTY_STEPS);
      setHasMore(false);
      setLoading(true);
    }
    setLoadingEarlier(false);

    const unwatch = source.watch?.({runId, handle});

    const queued: Step[] = [];
    let flushTimer: ReturnType<typeof setTimeout> | null = null;
    const apply = (next: Step[], nextHasMore: boolean) => {
      stepsRef.current = next;
      hasMoreRef.current = nextHasMore;
      setSteps(next);
      setHasMore(nextHasMore);
      source.cache?.(runId, handle, next, nextHasMore);
    };
    const flush = () => {
      flushTimer = null;
      if (!wanted || !queued.length) return;
      const batch = queued.splice(0, queued.length);
      const next = mergeSteps(stepsRef.current, batch);
      if (next !== stepsRef.current) apply(next, hasMoreRef.current);
    };
    const off = source.listen(step => {
      if ((source.channelId && step.channelId !== source.channelId) || step.runId !== runId || step.handle !== handle) return;
      queued.push(step);
      if (flushTimer === null) flushTimer = setTimeout(flush, 32);
    });

    source.load(runId, handle, {limit: STEP_PAGE + 1}).then(raw => {
      if (!wanted) return;
      const fetchedHasMore = raw.length > STEP_PAGE;
      const page = fetchedHasMore ? raw.slice(raw.length - STEP_PAGE) : raw;
      const existing = stepsRef.current;
      // If more than a full page arrived while this agent wasn't open, reset to the contiguous tail so there is never a gap.
      const gapped = existing.length > 0 && page.length > 0 && fetchedHasMore && existing[existing.length - 1].id < page[0].id;
      const base = gapped ? page : mergeSteps(existing, page);
      const liveBatch = queued.splice(0, queued.length);
      const merged = mergeSteps(base, liveBatch);
      const nextHasMore = gapped ? fetchedHasMore : (hasMoreRef.current || fetchedHasMore);
      apply(merged, nextHasMore);
      setLoading(false);
    }, () => {
      if (wanted) setLoading(false);
    });

    return () => {
      wanted = false;
      off();
      unwatch?.();
      if (flushTimer !== null) clearTimeout(flushTimer);
    };
  }, [source, runId, handle, enabled]);

  const loadEarlier = useCallback(() => {
    const oldest = stepsRef.current[0]?.id;
    if (loadingEarlier || oldest === undefined) return;
    setLoadingEarlier(true);
    source.load(runId, handle, {limit: EARLIER_PAGE + 1, beforeId: oldest}).then(raw => {
      const olderHasMore = raw.length > EARLIER_PAGE;
      const page = olderHasMore ? raw.slice(raw.length - EARLIER_PAGE) : raw;
      const next = mergeSteps(stepsRef.current, page);
      stepsRef.current = next;
      hasMoreRef.current = olderHasMore;
      setSteps(next);
      setHasMore(olderHasMore);
      source.cache?.(runId, handle, next, olderHasMore);
      setLoadingEarlier(false);
    }, () => {
      setLoadingEarlier(false);
    });
  }, [source, runId, handle, loadingEarlier]);

  return {steps, loading, hasMore, loadingEarlier, loadEarlier};
}

/** Whether two lists of rows draw the same: the same steps with the same output and inner steps. The rows are built
 * again each time a step comes in, so the stretches and steps that did not change compare by what they hold. */
function sameRows(a: StepRow[] | undefined, b: StepRow[] | undefined): boolean {
  if (a === b) return true;
  if (!a || !b || a.length !== b.length) return false;
  for (let i = 0; i < a.length; i++) {
    if (a[i].step !== b[i].step || a[i].output !== b[i].output || !sameRows(a[i].inner, b[i].inner)) return false;
  }
  return true;
}

/** An agent's steps, in the order it took them: what it wrote on the way, and between, one line for each stretch of
 * tools it used. `inline` draws them in the chat, on the line down from the request's face, rather than in the
 * side panel's log. */
export const Steps = memo(function Steps({steps, inline, onOpenFile}: {steps: Step[]; inline?: boolean; onOpenFile?: (path: string) => void}) {
  const parts = useMemo(() => stretches(stepRows(steps)), [steps]);
  return <>{parts.map(part => (part.type === 'said'
    ? <Did key={part.key} step={part.row.step} inline={inline} onOpenFile={onOpenFile} />
    // One tool by itself is its own line, which says more than a sum of one.
    : part.rows.length === 1
      ? <Did key={part.rows[0].step.id} step={part.rows[0].step} output={part.rows[0].output} inner={part.rows[0].inner} inline={inline} onOpenFile={onOpenFile} />
      : <Stretch key={part.key} rows={part.rows} inline={inline} onOpenFile={onOpenFile} />))}</>;
});

/**
 * A stretch of tools the agent used between two things it wrote: one line that sums them up ("Read 9 files, ran 3
 * commands"). Pressed, it shows the first of their steps, and pressed again, all of them; a stretch still going on
 * grows under the same line.
 */
type StretchProps = {rows: StepRow[]; inline?: boolean; onOpenFile?: (path: string) => void};
const Stretch = memo(function Stretch({rows, inline, onOpenFile}: StretchProps) {
  const {colors} = useTheme(); const styles = useStyles();
  const [shown, setShown] = useState<Shown>('none');
  const words = useMemo(() => summary(rows), [rows]);
  const long = rows.length > FIRST_ROWS;
  const showing = shown === 'some' && long ? rows.slice(0, FIRST_ROWS) : rows;
  return <View style={styles.tool}>
    <View style={inline ? styles.nodeInline : styles.node}><View style={inline ? styles.nodeDotInline : styles.nodeDot} /></View>
    <Hoverable accessibilityRole="button" accessibilityLabel={words} accessibilityState={{expanded: shown !== 'none'}}
      onPress={() => setShown(now => (now === 'none' ? 'some' : now === 'some' && long ? 'all' : 'none'))}
      style={({hovered, pressed}) => [styles.fold, hovered && {backgroundColor: colors.fill}, pressed && {opacity: 0.72}]}>
      {({hovered}) => <>
        <Text selectable={false} numberOfLines={shown === 'none' ? 2 : undefined} style={[styles.toolText, inline && styles.toolTextInline]}>{words}</Text>
        {inline
          ? <Icon name={shown === 'none' ? 'chevronRight' : 'chevronDown'} color={hovered ? colors.text : colors.secondary} size={14} />
          : <Icon name={shown === 'none' ? 'chevronRight' : 'chevronDown'} color={colors.faint} size={11} />}
      </>}
    </Hoverable>
    {shown !== 'none' ? <View style={styles.inner}>
      {showing.map(row => <Did key={row.step.id} step={row.step} output={row.output} inner={row.inner} inline={inline} nested onOpenFile={onOpenFile} />)}
      {shown === 'some' && long
        ? <Hoverable accessibilityRole="button" hitSlop={6} onPress={() => setShown('all')}
          style={({hovered, pressed}) => [styles.more, hovered && {opacity: 0.8}, pressed && {opacity: 0.6}]}>
          <Text selectable={false} style={styles.moreText}>{`Show all ${rows.length}`}</Text>
        </Hoverable>
        : null}
    </View> : null}
  </View>;
}, (a: StretchProps, b: StretchProps) => a.inline === b.inline && a.onOpenFile === b.onOpenFile && sameRows(a.rows, b.rows));

/** How many steps are under a step, all the way down. */
function count(rows: StepRow[]): number {
  let total = 0;
  for (const row of rows) total += 1 + (row.inner ? count(row.inner) : 0);
  return total;
}

/**
 * One step of a turn: a tool with what it was given, what a command printed, or something the agent wrote. A tool's
 * node sits on the line down its log. A command is one line until it is pressed: then it shows with the start of
 * itself and the end of what it printed, pressed again, with all of both, and once more, as one line. A step that
 * started a sub-agent of the CLI's own is one line with how many steps that sub-agent took, which shows them on a line
 * of their own.
 */
type DidProps = {step: Step; output?: Step; inner?: StepRow[]; inline?: boolean; nested?: boolean; onOpenFile?: (path: string) => void};
const Did = memo(function Did({step, output, inner, inline, nested, onOpenFile}: DidProps) {
  const {colors} = useTheme(); const styles = useStyles();
  // A sub-agent's steps hang on their own line, as the log has it, in the chat too.
  const node = inline && !nested ? styles.nodeInline : styles.node;
  const dot = inline ? styles.nodeDotInline : styles.nodeDot;
  const [shown, setShown] = useState<Shown>('none');
  const detailFiles = useMemo(() => {
    if (step.kind !== 'tool' || !onOpenFile || !step.detail) return null;
    const lines = step.detail.split('\n').map(line => line.trim()).filter(Boolean);
    return lines.length > 0 && lines.length <= 20 && lines.every(namesFile) ? lines : null;
  }, [step.kind, onOpenFile, step.detail]);
  const command = detailFiles ? null : step.detail;
  const toggleCommand = useCallback(() => {
    setShown(now => {
      if (now === 'none') return 'some';
      if (now === 'some') {
        const long = (!!command && (command.length > GIVEN_LETTERS || outputStart(command, GIVEN_LINES).cut))
          || (!!output && outputEnd(output.body, OUTPUT_LINES).cut);
        if (long) return 'all';
      }
      return 'none';
    });
  }, [command, output]);
  if (step.kind === 'text') return <Markdown body={step.body} style={inline ? styles.saidInline : styles.said} surface={inline ? colors.bg : colors.panel} onFilePress={onOpenFile} />;
  if (step.kind === 'output') return <Mono text={step.body} most={OUTPUT_LINES} end boxed />;
  const pictures = stepPictures(step);
  if (command || output || inner) {
    const steps = inner ? count(inner) : 0;
    return <View style={styles.tool}>
      <View style={node}><View style={dot} /></View>
      <Hoverable accessibilityRole="button" accessibilityState={{expanded: shown !== 'none'}}
        onPress={toggleCommand}
        style={({hovered, pressed}) => [styles.fold, hovered && {backgroundColor: colors.fill}, pressed && {opacity: 0.72}]}>
        {({hovered}) => <>
          <Text selectable={false} numberOfLines={shown === 'none' ? 2 : undefined} style={[styles.toolText, inline && styles.toolTextInline]}>{step.body}</Text>
          {steps ? <Text selectable={false} style={styles.count}>{steps === 1 ? '1 step' : `${steps} steps`}</Text> : null}
          {inline
            ? <Icon name={shown === 'none' ? 'chevronRight' : 'chevronDown'} color={hovered ? colors.text : colors.secondary} size={14} />
            : <Icon name={shown === 'none' ? 'chevronRight' : 'chevronDown'} color={colors.faint} size={11} />}
        </>}
      </Hoverable>
      {pictures.length ? <Pictures images={pictures} /> : null}
      {shown !== 'none' && command
        ? <Text selectable {...noFocusRing} numberOfLines={shown === 'some' ? GIVEN_LINES : undefined} style={styles.mono}>{command}</Text>
        : null}
      {shown !== 'none' && output
        ? <Mono text={output.body} most={OUTPUT_LINES} end boxed whole={shown === 'all'} onWhole={whole => setShown(whole ? 'all' : 'some')} />
        : null}
      {shown !== 'none' && inner
        ? <View style={styles.inner}>
          {inner.map(row => <Did key={row.step.id} step={row.step} output={row.output} inner={row.inner} inline={inline} nested onOpenFile={onOpenFile} />)}
        </View>
        : null}
    </View>;
  }
  const bodyMatch = !detailFiles && onOpenFile ? /^(Reading|Editing|Writing)\s+(.+)$/.exec(step.body.trim()) : null;
  const bodyFile = bodyMatch && namesFile(bodyMatch[2]) ? {verb: bodyMatch[1], path: bodyMatch[2]} : null;
  return <View style={styles.tool}>
    <View style={node}><View style={dot} /></View>
    {bodyFile && onOpenFile
      ? <Text selectable {...noFocusRing} style={[styles.toolText, inline && styles.toolTextInline]}>
        {`${bodyFile.verb} `}
        <FileLink code={bodyFile.path} onPress={onOpenFile} style={styles.toolFile} />
      </Text>
      : <Text selectable {...noFocusRing} style={[styles.toolText, inline && styles.toolTextInline]}>{step.body}</Text>}
    {pictures.length ? <Pictures images={pictures} /> : null}
    {detailFiles && onOpenFile ? <View style={styles.detailFiles}>
      {detailFiles.map((file, index) => (
        <Hoverable key={index} accessibilityRole="link" accessibilityLabel={`Open ${file}`}
          onPress={() => onOpenFile(file)}
          style={({hovered, pressed}) => [styles.detailFileRow, hovered && {backgroundColor: colors.fill}, pressed && {opacity: 0.72}]}>
          <Icon name="file" color={colors.link} size={12} />
          <Text selectable={false} numberOfLines={1} style={styles.detailFileText}>{file}</Text>
        </Hoverable>
      ))}
    </View> : null}
  </View>;
}, (a: DidProps, b: DidProps) => a.step === b.step && a.output === b.output && a.inline === b.inline && a.nested === b.nested
  && a.onOpenFile === b.onOpenFile && sameRows(a.inner, b.inner));

/** The pictures a tool looked at, small under its line in a row that wraps: one pressed opens larger. */
const Pictures = memo(function Pictures({images}: {images: MessageImage[]}) {
  const styles = useStyles();
  const [preview, setPreview] = useState<ImagePreview | null>(null);
  const close = useCallback(() => setPreview(null), []);
  return <View style={styles.pictures}>
    {images.map((image, index) => <KeptThumb key={`${image.path}-${index}`} image={image} bounds={STEP_PICTURE} label="View the picture" onPreview={setPreview} />)}
    {preview ? <ImageLightbox uri={preview.uri} suggestedName={preview.suggestedName} thumbUri={preview.thumbUri} initialSize={preview.initialSize} loadFull={preview.loadFull} onClose={close} /> : null}
  </View>;
});

/** Slices the first `most` lines of `text` and counts total lines without allocating a full split array. */
function outputStart(text: string, most: number): {text: string; lines: number; cut: boolean} {
  let newlines = 0;
  let cutPos = -1;
  let scan = 0;
  while (scan < text.length) {
    const next = text.indexOf('\n', scan);
    if (next < 0) break;
    newlines++;
    if (newlines === most && cutPos < 0) cutPos = next;
    scan = next + 1;
  }
  const lines = newlines + 1;
  return cutPos >= 0 ? {text: text.slice(0, cutPos), lines, cut: true} : {text, lines, cut: false};
}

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
  fold: {flexDirection: 'row', alignItems: 'center', gap: 4, alignSelf: 'flex-start', maxWidth: '100%', paddingHorizontal: 6, marginLeft: -6, borderRadius: 6},
  pictures: {flexDirection: 'row', flexWrap: 'wrap', alignItems: 'flex-start', gap: 6, marginTop: 3, marginBottom: 2},
  detailFiles: {gap: 2, alignItems: 'flex-start', minWidth: 0, maxWidth: '100%'},
  detailFileRow: {flexDirection: 'row', alignItems: 'center', gap: 5, maxWidth: '100%', paddingHorizontal: 6, paddingVertical: 2, marginLeft: -6, borderRadius: 6},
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
