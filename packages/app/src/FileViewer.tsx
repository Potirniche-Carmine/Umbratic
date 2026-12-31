import React, {memo, useCallback, useEffect, useLayoutEffect, useMemo, useRef, useState} from 'react';
import {Animated, ScrollView, StyleSheet, Text, View, type LayoutChangeEvent, type NativeScrollEvent, type NativeSyntheticEvent, type ViewStyle} from 'react-native';
import {mono} from './colors';
import {Button, CopyButton, Hoverable, IconButton, Segmented, SwapIcon, Tip} from './controls';
import {useEscape} from './escape';
import {isVideo, previewKind, parseDelimited, svgDataUrl} from './documents';
import {canShowPage, HtmlPreview, MarkdownPreview, PdfPages, PictureView, SectionsView, TableView, VideoView} from './DocumentViews';
import {canOpenDocument, copyText, noFocusRing, openDocument, openLink, web} from './host';
import {Icon} from './Icon';
import {Backdrop} from './Menu';
import {Appear, DURATION, EASE_OUT, FadeBackdrop, NATIVE_DRIVER, SPRING} from './motion';
import {Portal, useViewport, type Rect} from './Portal';
import type {FileView, PageImage} from './protocol';
import {detectLanguage, LANGUAGE_LABELS, parseFileRef, tokenizeCode, type Token} from './syntax';
import {themed, useTheme} from './theme';

const LINE_HEIGHT = 20;
const HEADER_HEIGHT = 56;
const VIRTUALIZE_AT = 120;
const SYNC_TOKENIZE_LINES = 80;
const TOKENIZE_CHUNK_LINES = 100;
const TOKENIZE_INITIAL_DELAY_MS = 180;
const TOKENIZE_STEP_DELAY_MS = 40;
const TOKEN_CACHE_MAX = 12;
const OVERSCAN = 8;
const BODY_PAD = 10;
const GUTTER_GAP = 12;
const ROW_PAD_RIGHT = 16;
const CHAR_WIDTH_FALLBACK = 13 * 0.6;
const PROBE_TEXT = '0'.repeat(80);
// Browsers put tab stops every 8 characters; native text puts them closer.
const TAB_CELLS = web ? 8 : 4;

const tokenizedCache = new Map<string, Token[][]>();

function touchCache(key: string, value?: Token[][]) {
  const hit = value ?? tokenizedCache.get(key);
  if (!hit) return;
  tokenizedCache.delete(key);
  tokenizedCache.set(key, hit);
  if (tokenizedCache.size > TOKEN_CACHE_MAX) tokenizedCache.delete(tokenizedCache.keys().next().value ?? '');
  return hit;
}

const WIDE = [0x1100, 0x115f, 0x2e80, 0x303e, 0x3041, 0x33ff, 0x3400, 0x4dbf, 0x4e00, 0x9fff, 0xa000, 0xa4cf,
  0xac00, 0xd7a3, 0xf900, 0xfaff, 0xfe30, 0xfe4f, 0xff00, 0xff60, 0xffe0, 0xffe6, 0x1f300, 0x1faff, 0x20000, 0x3fffd];

function isWide(code: number): boolean {
  for (let i = 0; i < WIDE.length; i += 2) {
    const lo = WIDE.at(i), hi = WIDE.at(i + 1);
    if (lo !== undefined && hi !== undefined && code >= lo && code <= hi) return true;
  }
  return false;
}

// Monospace cells a line takes: a tab runs to the next tab stop, and East Asian wide characters and emoji take two, so
// the height and width worked out from it are not short.
function lineCellsText(text: string): number {
  let cells = 0;
  for (let i = 0; i < text.length; i++) {
    const code = text.codePointAt(i) ?? 0;
    if (code >= 32 && code < 127) { cells++; continue; }
    if (code === 9) { cells += TAB_CELLS - (cells % TAB_CELLS); continue; }
    if (code > 0xffff) i++;
    if ((code >= 0x300 && code < 0x370) || code === 0x200d || (code >= 0xfe00 && code <= 0xfe0f)) continue;
    cells += code >= 0x1100 && isWide(code) ? 2 : 1;
  }
  return cells;
}

const EMPTY_TOKENS: Token[] = [];
const at = (a: Float64Array | Int32Array, i: number) => a.at(i) ?? 0;

// Index of the row that holds y, given the rows' tops (offsets[n] is the total height).
function rowAt(offsets: Float64Array, y: number): number {
  let lo = 0, hi = Math.max(0, offsets.length - 2);
  while (lo < hi) {
    const mid = (lo + hi + 1) >> 1;
    if (at(offsets, mid) <= y) lo = mid; else hi = mid - 1;
  }
  return lo;
}

type FileViewerProps = {
  /** The channel whose folder the file is in. */
  channelId: string;
  reference: string;
  load: (channelId: string, path: string) => Promise<FileView>;
  loadPage: (channelId: string, path: string, page: number, width: number) => Promise<PageImage>;
  loadPart: (channelId: string, path: string, offset: number) => Promise<string>;
  /** Whether the file is on this computer, where its own app can open it. */
  here: boolean;
  onOpenFile?: (path: string) => void;
  directFile?: FileView;
  /** Where the file is on claude.ai, opened by a button in place of its path. */
  link?: string;
  /** What was pressed to open it, which it grows out of and goes back to. */
  from?: Rect;
  onClose: () => void;
};

const MODES: {id: 'preview' | 'source'; label: string}[] = [{id: 'preview', label: 'Preview'}, {id: 'source', label: 'Source'}];

type FileViewerStyles = ReturnType<typeof useStyles>;

const isTarget = (line: number, start?: number, end?: number) => !!start && line >= start && line <= (end ?? start);

function StateBox({text, danger}: {text: string; danger?: boolean}) {
  const {colors} = useTheme(); const styles = useStyles();
  return <View style={styles.stateBox}>
    {danger ? <Icon name="circleAlert" color={colors.danger} size={18} /> : null}
    <Text selectable={!!danger} {...(danger ? noFocusRing : {})} style={[styles.stateText, danger && {color: colors.danger}]}>{text}</Text>
  </View>;
}

const CodeRow = memo(function CodeRow({lineNo, tokens, highlighted, gutterWidth, wrap, styles, onMeasure}: {
  lineNo: number; tokens: Token[]; highlighted: boolean; gutterWidth: number; wrap: boolean; styles: FileViewerStyles;
  onMeasure?: (lineNo: number, event: LayoutChangeEvent) => void;
}) {
  return <View style={[styles.row, highlighted && styles.rowHighlighted]} onLayout={onMeasure && (event => onMeasure(lineNo, event))}>
    {highlighted ? <View style={styles.highlightBar} /> : null}
    <View style={[styles.gutter, {width: gutterWidth}]}>
      <Text selectable={false} style={[styles.lineNumber, highlighted && styles.lineNumberHighlighted]}>{lineNo}</Text>
    </View>
    <Text selectable {...noFocusRing} style={[styles.codeLine, wrap ? styles.codeLineWrap : styles.codeLineNoWrap]}>
      {tokens.length ? tokens.map((token, idx) => (
        token.kind === 'plain'
          ? token.text
          : <Text key={idx} style={styles[token.kind]}>{token.text}</Text>
      )) : ' '}
    </Text>
  </View>;
});

// Word-wrapped code for long files, drawing only the rows near the view. Rows wrap to different heights, so each row
// counts as its measured height once it has been on screen and as an estimate from its length until then; the spacers
// above and below come from those heights, so the scroll height is about right from the start and only moves by what
// an estimate missed.
function WrappedCode({tokenized, cells, charWidth, size, gutterWidth, targetStart, targetEnd, styles}: {
  tokenized: Token[][]; cells: Int32Array; charWidth: number; size: Size; gutterWidth: number;
  targetStart?: number; targetEnd?: number; styles: FileViewerStyles;
}) {
  const scroll = useRef<ScrollView>(null);
  const [sheetWidth, setSheetWidth] = useState(0);
  const [top, setTop] = useState(0);
  // A height is kept with the width it was measured at, so after a resize it is ignored rather than trusted.
  const [measured, setMeasured] = useState(() => ({height: new Float64Array(cells.length), width: new Float64Array(cells.length)}));
  const rowWidth = sheetWidth || size.width;
  const cols = Math.max(1, Math.floor((rowWidth - gutterWidth - GUTTER_GAP - ROW_PAD_RIGHT) / (charWidth || CHAR_WIDTH_FALLBACK)));
  // Rebuilt when the width changes or a batch of rows measured differently from what was assumed.
  const offsets = useMemo(() => {
    const out = new Float64Array(cells.length + 1);
    for (let i = 0; i < cells.length; i++) {
      const h = at(measured.height, i);
      const known = h > 0 && Math.abs(at(measured.width, i) - rowWidth) < 0.5;
      out[i + 1] = at(out, i) + (known ? h : LINE_HEIGHT * Math.max(1, Math.ceil(at(cells, i) / cols)));
    }
    return out;
  }, [cells, cols, measured, rowWidth]);
  const live = useRef({offsets, top, y: 0, frame: 0});
  live.current.offsets = offsets;
  live.current.top = top;
  useEffect(() => () => cancelAnimationFrame(live.current.frame), []);

  const onRowLayout = useCallback((lineNo: number, event: LayoutChangeEvent) => {
    const {width, height} = event.nativeEvent.layout;
    const i = lineNo - 1, state = live.current;
    if (i >= measured.height.length) return;
    measured.height[i] = height;
    measured.width[i] = width;
    // A row as tall as assumed changes nothing; the others are applied together once a frame, so a burst of row
    // layouts costs one render.
    if (Math.abs(at(state.offsets, i + 1) - at(state.offsets, i) - height) < 0.5 || state.frame) return;
    state.frame = requestAnimationFrame(() => { state.frame = 0; setMeasured(m => ({...m})); });
  }, [measured]);

  // Rows change state only when the top row has moved by a few, not on every scroll event.
  const onScroll = (event: NativeSyntheticEvent<NativeScrollEvent>) => {
    const state = live.current;
    state.y = event.nativeEvent.contentOffset.y;
    const row = rowAt(state.offsets, state.y - BODY_PAD);
    if (Math.abs(row - state.top) >= 4) { state.top = row; setTop(row); }
  };

  // When heights above the view change (rows drawn for the first time, or a resize), keep the line being read in place.
  // Browsers already do this for a scrolled element, so only native apps move the scroll here.
  const shown = useRef<Float64Array | null>(null);
  useLayoutEffect(() => {
    const prev = shown.current, state = live.current;
    shown.current = offsets;
    if (web || !prev || prev === offsets || prev.length !== offsets.length || state.y <= BODY_PAD) return;
    const anchor = rowAt(prev, state.y - BODY_PAD);
    const delta = at(offsets, anchor) - at(prev, anchor);
    if (Math.abs(delta) < 0.5) return;
    state.y += delta;
    scroll.current?.scrollTo({y: state.y, animated: false});
    const row = rowAt(offsets, state.y - BODY_PAD);
    if (row !== state.top) { state.top = row; setTop(row); }
  }, [offsets]);

  // Jump to the target line once the width and the font's character width are known, so the estimate is right.
  const jumped = useRef(false);
  useEffect(() => {
    if (jumped.current || !targetStart || !sheetWidth || !charWidth) return;
    jumped.current = true;
    const state = live.current;
    const row = Math.max(0, Math.min(state.offsets.length - 2, targetStart - 5));
    state.y = at(state.offsets, row);
    state.top = row;
    setTop(row);
    requestAnimationFrame(() => scroll.current?.scrollTo({y: state.y, animated: false}));
  }, [targetStart, sheetWidth, charWidth]);

  const count = cells.length;
  const first = Math.min(top, Math.max(0, count - 1));
  const start = Math.max(0, first - OVERSCAN);
  const end = Math.min(count, rowAt(offsets, at(offsets, first) + size.height) + 1 + OVERSCAN);
  const rows = [];
  for (let index = start; index < end; index++) {
    const lineNo = index + 1;
    rows.push(<CodeRow key={lineNo} lineNo={lineNo} tokens={tokenized.at(index) ?? EMPTY_TOKENS} highlighted={isTarget(lineNo, targetStart, targetEnd)} gutterWidth={gutterWidth} wrap styles={styles} onMeasure={at(cells, index) > cols ? onRowLayout : undefined} />);
  }
  return <ScrollView ref={scroll} onScroll={onScroll} scrollEventThrottle={16} horizontal={false} showsHorizontalScrollIndicator={false} {...noFocusRing}
    style={styles.fill} contentContainerStyle={styles.bodyContent}>
    <View style={styles.codeSheet} onLayout={event => {
      const width = event.nativeEvent.layout.width;
      setSheetWidth(prev => (Math.abs(prev - width) < 0.5 ? prev : width));
    }}>
      {start > 0 ? <View style={{height: at(offsets, start)}} /> : null}
      {rows}
      {end < count ? <View style={{height: at(offsets, count) - at(offsets, end)}} /> : null}
    </View>
  </ScrollView>;
}

type Size = {width: number; height: number};

function focusRange(total: number, pad: number, start?: number, end?: number): [number, number] {
  const s = start && start > SYNC_TOKENIZE_LINES - pad ? Math.max(0, start - pad) : 0;
  return [s, Math.min(total, Math.max(s + SYNC_TOKENIZE_LINES, (end ?? 0) + pad))];
}

function paintLines(dst: Token[][], rawLines: string[], [from, to]: [number, number], lang: ReturnType<typeof detectLanguage>) {
  tokenizeCode(rawLines.slice(from, to).join('\n'), lang).forEach((tok, i) => { if (from + i < dst.length) dst[from + i] = tok; });
}

function useProgressiveTokens(file: FileView, targetStart?: number, targetEnd?: number, scrollYRef?: React.RefObject<number>) {
  const lang = detectLanguage(file.name);
  const rawLines = useMemo(() => file.content.split('\n'), [file]);
  const cells = useMemo(() => Int32Array.from(rawLines, lineCellsText), [rawLines]);
  const maxCells = cells.reduce((max, value) => (value > max ? value : max), 0);
  const tokenCacheKey = `${file.path}\0${file.size}\0${file.content.length}\0${lang}`;

  const initialTokenized = useMemo<Token[][]>(() => {
    const cached = touchCache(tokenCacheKey);
    if (cached) return cached;
    if (rawLines.length <= SYNC_TOKENIZE_LINES) return touchCache(tokenCacheKey, tokenizeCode(file.content, lang)) ?? [];
    const out: Token[][] = rawLines.map(line => (line ? [{kind: 'plain', text: line}] : []));
    paintLines(out, rawLines, focusRange(rawLines.length, 60, targetStart, targetEnd), lang);
    return out;
  }, [file, tokenCacheKey, rawLines, lang, targetStart, targetEnd]);

  const [progressive, setProgressive] = useState<{key: string; tokens: Token[][]} | null>(null);
  const tokenized = progressive && progressive.key === tokenCacheKey ? progressive.tokens : initialTokenized;

  useEffect(() => {
    if (rawLines.length <= SYNC_TOKENIZE_LINES || touchCache(tokenCacheKey)) return;
    let cancelled = false, cursor = 0;
    const [focusStart, focusEnd] = focusRange(rawLines.length, 40, targetStart, targetEnd);
    const working = initialTokenized.slice();
    let timer: ReturnType<typeof setTimeout> | null = null;
    const step = () => {
      timer = null;
      if (cancelled) return;
      if (cursor >= focusStart && cursor < focusEnd) cursor = focusEnd;
      if (cursor >= rawLines.length) { touchCache(tokenCacheKey, working); setProgressive({key: tokenCacheKey, tokens: working}); return; }
      const nextEnd = Math.min(cursor < focusStart ? focusStart : rawLines.length, cursor + TOKENIZE_CHUNK_LINES);
      paintLines(working, rawLines, [cursor, nextEnd], lang);
      const chunkStart = cursor;
      cursor = nextEnd;
      const done = cursor >= rawLines.length;
      if (done) touchCache(tokenCacheKey, working);
      // Only trigger a React commit while filling offscreen chunks if the chunk overlaps the visible window or completes.
      const visibleStart = Math.max(0, Math.floor((scrollYRef?.current ?? 0) / LINE_HEIGHT) - OVERSCAN);
      if (done || (chunkStart < visibleStart + 90 && nextEnd > visibleStart)) setProgressive({key: tokenCacheKey, tokens: working.slice()});
      if (!done) timer = setTimeout(step, TOKENIZE_STEP_DELAY_MS);
    };
    timer = setTimeout(step, TOKENIZE_INITIAL_DELAY_MS);
    return () => { cancelled = true; if (timer !== null) clearTimeout(timer); };
  }, [tokenCacheKey, rawLines, lang, initialTokenized, targetStart, targetEnd, scrollYRef]);

  return {rawLines, cells, maxCells, tokenized};
}

function fileMeta(file: FileView | null, reference: string, parsed: ReturnType<typeof parseFileRef>, chosen: {reference: string; source: boolean} | null) {
  const shown = file?.document;
  const kind = file && !file.binary ? previewKind(file.name) : null;
  // A cut-off drawing shows nothing, and a native Image draws no SVG: on the Mac a drawing is shown as a page.
  const hasPreview = Boolean(kind) && (kind === 'html' || kind === 'svg' ? canShowPage && !(kind === 'svg' && file?.truncated) : true);
  const showSource = chosen?.reference === reference ? chosen.source : Boolean(parsed.line);
  const preview = hasPreview && !showSource ? kind : null;
  const isPage = hasPreview && (kind === 'html' || (kind === 'svg' && !web));
  const titleName = file?.name ?? ((parsed.path.split(/[/\\]/).pop() ?? '') || parsed.path);
  const relPath = file?.relativePath ?? parsed.path;
  const targetStart = parsed.line, targetEnd = parsed.endLine ?? parsed.line;
  const lineBadge = targetStart ? (targetEnd && targetEnd > targetStart ? `L${targetStart}–${targetEnd}` : `L${targetStart}`) : null;
  return {shown, kind, hasPreview, showSource, preview, pagePath: isPage && file ? file.path : null, titleName, relPath, targetStart, targetEnd, lineBadge};
}

type ViewMeta = ReturnType<typeof fileMeta>;

function FileViewerHeader({p, file, m, wrap, onMode, onToggleWrap, onClose}: {
  p: FileViewerProps; file: FileView | null; m: ViewMeta; wrap: boolean;
  onMode: (source: boolean) => void; onToggleWrap: () => void; onClose: () => void;
}) {
  const {colors} = useTheme(); const styles = useStyles();
  const {link, here} = p;
  const {shown, kind, hasPreview, showSource, preview, titleName, relPath, lineBadge} = m;
  const [pathCopied, setPathCopied] = useState(false);
  useEffect(() => {
    if (!pathCopied) return;
    const done = setTimeout(() => setPathCopied(false), 1600);
    return () => clearTimeout(done);
  }, [pathCopied]);
  const isText = !!file && !file.binary && !shown;
  const showOpen = !link && canOpenDocument && here && !!file && (Boolean(shown ?? kind) || /\.zip$/i.test(file.name));
  const meta = shown?.kind === 'pdf' ? `${shown.pageTotal} ${shown.pageTotal === 1 ? 'page' : 'pages'}`
    : file?.binary || shown || preview ? null : LANGUAGE_LABELS[detectLanguage(file?.name ?? relPath)];
  return <View style={styles.header}>
    <View style={styles.titleStack}>
      <View style={styles.titleLine}>
        <Text selectable={false} numberOfLines={1} style={styles.fileName}>{titleName}</Text>
        {lineBadge ? <View style={styles.lineTag}><Text selectable={false} style={styles.lineTagText}>{lineBadge}</Text></View> : null}
        {meta ? <Text selectable={false} style={styles.meta}>{meta}</Text> : null}
      </View>
      {relPath !== titleName && !link ? <Hoverable press={0.98} accessibilityRole="button" accessibilityLabel={pathCopied ? 'Path copied' : `Copy path: ${relPath}`}
        onPress={() => { copyText(relPath); setPathCopied(true); }} style={({hovered}) => [styles.path, hovered && {backgroundColor: colors.fill}]}>
        {({hovered}) => <>
          <Text selectable={false} numberOfLines={1} ellipsizeMode="middle" style={[styles.filePath, (hovered || pathCopied) && {color: colors.secondary}]}>{relPath}</Text>
          <View style={!(hovered || pathCopied) && styles.unseen}><SwapIcon name={pathCopied ? 'check' : 'copy'} color={colors.secondary} size={11} /></View>
        </>}
      </Hoverable> : null}
    </View>
    <View style={styles.tools}>
      {hasPreview ? <Segmented label="Show" value={showSource ? 'source' : 'preview'} options={MODES} style={styles.modes}
        onChange={mode => onMode(mode === 'source')} /> : null}
      {isText && !preview ? <Tip text="Wrap lines"><IconButton icon="textWrap" label="Wrap lines" size={15} active={wrap} onPress={onToggleWrap} style={styles.tool} /></Tip> : null}
      {isText ? <CopyButton label="Copy" onCopy={() => copyText(file.content)} style={styles.tool} /> : null}
      {link ? <Button label="Open on claude.ai" icon="external" onPress={() => openLink(link)} style={styles.open} />
        : showOpen ? <Button label="Open" icon="external" onPress={() => openDocument(file.path)} style={styles.open} /> : null}
      <View style={styles.divider} />
      <IconButton icon="close" label="Close file viewer" onPress={onClose} style={styles.tool} />
    </View>
  </View>;
}

function viewerFrame({width: vw, height: vh}: Size, page: boolean, video: boolean, from?: Rect) {
  const room = Math.max(320, vh - (page ? 56 : 72));
  const w = Math.min(page ? 1440 : 1080, Math.max(360, vw - 56), video ? Math.max(360, (room - HEADER_HEIGHT) * 16 / 9) : Infinity);
  const h = video ? Math.min(room, Math.round(w * 9 / 16) + HEADER_HEIGHT) : Math.min(page ? 1080 : 780, room);
  const origin = from ? `${Math.round(from.x + from.width / 2 - (vw - w) / 2)}px ${Math.round(from.y + from.height / 2 - (vh - h) / 2)}px` : 'center';
  return {cardWidth: w, cardHeight: h, origin};
}

type BodyProps = {p: FileViewerProps; file: FileView; m: ViewMeta; wrap: boolean; size: Size; onLayout: (event: LayoutChangeEvent) => void};

function SourceBody({p, file, m, wrap, size, onLayout}: BodyProps) {
  const styles = useStyles();
  const {targetStart, targetEnd, showSource} = m;
  const [noWrapScrollY, setNoWrapScrollY] = useState(0);
  const [charWidth, setCharWidth] = useState(0);
  const verticalScroll = useRef<ScrollView>(null);
  const immediate = !!p.directFile;
  const contentOpacity = useRef(new Animated.Value(immediate ? 1 : 0)).current;
  useEffect(() => {
    if (immediate) { contentOpacity.setValue(1); return; }
    const fade = Animated.timing(contentOpacity, {toValue: 1, duration: 140, easing: EASE_OUT, useNativeDriver: NATIVE_DRIVER});
    fade.start();
    return () => fade.stop();
  }, [immediate, contentOpacity]);

  const noWrapScrollYRef = useRef(0);
  noWrapScrollYRef.current = noWrapScrollY;
  const {rawLines, cells, maxCells, tokenized} = useProgressiveTokens(file, targetStart, targetEnd, noWrapScrollYRef);
  const virtualized = rawLines.length > VIRTUALIZE_AT;
  useEffect(() => setNoWrapScrollY(0), [file]);
  useEffect(() => {
    // Long wrapped files jump to the line themselves, from their row heights.
    if (!targetStart || (wrap && virtualized)) return;
    const offset = Math.max(0, (targetStart - 5) * LINE_HEIGHT);
    const frame = requestAnimationFrame(() => {
      verticalScroll.current?.scrollTo({y: offset, animated: false});
      if (!wrap) setNoWrapScrollY(offset);
    });
    return () => cancelAnimationFrame(frame);
  }, [file, targetStart, wrap, virtualized, showSource]);

  const gutterWidth = Math.round(Math.max(3, String(rawLines.length || 1).length) * 8.2 + 22);
  // Long unwrapped files draw only some rows, so the sheet gets a fixed width from the longest line: sized by the rows
  // on screen it would change, and the horizontal scroll bar with it, as rows come and go.
  const noWrapWidth = Math.max(size.width, Math.ceil(maxCells * (charWidth || CHAR_WIDTH_FALLBACK)) + gutterWidth + GUTTER_GAP + ROW_PAD_RIGHT + 24);
  const codeRows = useMemo(() => {
    if (wrap && virtualized) return null;
    const windowed = !wrap && virtualized;
    const start = windowed ? Math.max(0, Math.floor(noWrapScrollY / LINE_HEIGHT) - OVERSCAN) : 0;
    const end = windowed ? Math.min(tokenized.length, Math.ceil((noWrapScrollY + size.height) / LINE_HEIGHT) + OVERSCAN) : tokenized.length;
    const slice = windowed ? tokenized.slice(start, end) : tokenized;
    return <View style={windowed ? [styles.codeSheetNoWrap, {width: noWrapWidth}] : wrap ? styles.codeSheet : styles.codeSheetNoWrap}>
      {start > 0 ? <View style={{height: start * LINE_HEIGHT}} /> : null}
      {slice.map((tokens, idx) => {
        const lineNo = start + idx + 1;
        return <CodeRow key={lineNo} lineNo={lineNo} tokens={tokens} highlighted={isTarget(lineNo, targetStart, targetEnd)} gutterWidth={gutterWidth} wrap={wrap} styles={styles} />;
      })}
      {end < tokenized.length ? <View style={{height: (tokenized.length - end) * LINE_HEIGHT}} /> : null}
    </View>;
  }, [tokenized, virtualized, noWrapScrollY, size.height, noWrapWidth, targetStart, targetEnd, gutterWidth, wrap, styles]);

  const noWrapView = !wrap ? <ScrollView ref={verticalScroll} onScroll={event => {
    if (!virtualized) return;
    const y = event.nativeEvent.contentOffset.y;
    setNoWrapScrollY(prev => (Math.abs(y - prev) >= LINE_HEIGHT * 4 ? y : prev));
  }} scrollEventThrottle={32}
    horizontal={false} showsHorizontalScrollIndicator={false} showsVerticalScrollIndicator {...noFocusRing}
    style={web ? [styles.fill, {overflowX: 'auto', overflowY: 'auto'}] : {height: size.height, minWidth: size.width, flexGrow: 0, flexShrink: 0, ...(virtualized ? {width: noWrapWidth} : {})}}
    contentContainerStyle={styles.bodyContentNoWrap}>{codeRows}</ScrollView> : null;

  return <View key="source" style={styles.body} onLayout={onLayout}>
    {/* One hidden line of the code font, to learn its character width. */}
    <View pointerEvents="none" accessibilityElementsHidden importantForAccessibility="no-hide-descendants" style={styles.probe}>
      <Text selectable={false} style={styles.codeLine} onLayout={event => {
        const width = event.nativeEvent.layout.width / PROBE_TEXT.length;
        if (width > 0) setCharWidth(prev => (Math.abs(prev - width) < 0.01 ? prev : width));
      }}>{PROBE_TEXT}</Text>
    </View>
    <Animated.View style={[styles.fill, {opacity: contentOpacity}]}>
      {wrap && virtualized ? (
        <WrappedCode key={p.reference} tokenized={tokenized} cells={cells} charWidth={charWidth} size={size}
          gutterWidth={gutterWidth} targetStart={targetStart} targetEnd={targetEnd} styles={styles} />
      ) : wrap ? (
        <ScrollView ref={verticalScroll} horizontal={false} showsHorizontalScrollIndicator={false} {...noFocusRing}
          style={styles.fill} contentContainerStyle={styles.bodyContent}>{codeRows}</ScrollView>
      ) : web ? noWrapView : (
        <ScrollView horizontal showsHorizontalScrollIndicator showsVerticalScrollIndicator={false} {...noFocusRing}
          style={styles.fill} contentContainerStyle={styles.horizontalOuter}>{noWrapView}</ScrollView>
      )}
    </Animated.View>
  </View>;
}

function LoadedBody({p, file, m, table, wrap, size, onLayout}: BodyProps & {table: ReturnType<typeof parseDelimited> | null}) {
  const styles = useStyles();
  const {channelId, loadPage, loadPart} = p;
  const drawPage = useCallback((page: number, width: number) => loadPage(channelId, file.path, page, width), [loadPage, channelId, file.path]);
  const readPart = useCallback((offset: number) => loadPart(channelId, file.path, offset), [loadPart, channelId, file.path]);
  const {shown, preview, pagePath} = m;
  if (shown) {
    if (shown.kind === 'none') return <StateBox text={shown.message ?? ''} />;
    return <View key="document" style={styles.body} onLayout={onLayout}>
      {shown.kind === 'pdf' ? <PdfPages key={file.path} view={shown} size={size} load={drawPage} cacheKey={`${file.path}:${file.size}`} />
        : shown.kind === 'image' && shown.url ? <PictureView uri={shown.url} size={size} />
        : shown.kind === 'video' ? <VideoView key={file.path} name={file.name} size={file.size} load={readPart} />
        : <SectionsView key={file.path} view={shown} width={size.width} />}
    </View>;
  }
  if (preview && !pagePath) {
    return <View key="preview" style={styles.body} onLayout={onLayout}>
      {preview === 'markdown' ? <MarkdownPreview body={file.content} onOpenFile={p.onOpenFile} />
        : preview === 'svg' ? <PictureView uri={svgDataUrl(file.content)} size={size} />
        : table ? <TableView rows={table.rows} width={size.width} /> : null}
    </View>;
  }
  if (file.binary) return <StateBox text="This file cannot be shown here." />;
  if (preview) return null;
  return <SourceBody p={p} file={file} m={m} wrap={wrap} size={size} onLayout={onLayout} />;
}

function FileViewerSheet(p: FileViewerProps) {
  const styles = useStyles();
  const {channelId, reference, load, directFile, from, onClose: onClosed} = p;
  const viewport = useViewport();
  const parsed = parseFileRef(reference);
  const [{file = null, error = null, loading = false}, setLoad] = useState<{file?: FileView | null; error?: string | null; loading?: boolean}>({
    file: directFile, loading: !directFile,
  });
  const [wrap, setWrap] = useState(true);
  // Preview or source, until another file is opened: a line in the reference means its source.
  const [chosen, setChosen] = useState<{reference: string; source: boolean} | null>(null);
  const [closing, setClosing] = useState(false);
  const [bodySize, setBodySize] = useState({width: 0, height: 0});
  const [pageShown, setPageShown] = useState<string | null>(null);

  const onClose = () => setClosing(true);
  useEscape(onClose);
  useEffect(() => {
    if (!closing) return;
    const gone = setTimeout(onClosed, DURATION.exit);
    return () => clearTimeout(gone);
  }, [closing, onClosed]);
  useEffect(() => {
    if (directFile) { setLoad({file: directFile}); return; }
    let active = true;
    setLoad({loading: true});
    load(channelId, parsed.path).then(
      loaded => { if (active) setLoad({file: loaded}); },
      cause => { if (active) setLoad({error: cause instanceof Error ? cause.message : String(cause)}); },
    );
    return () => { active = false; };
  }, [channelId, parsed.path, load, directFile]);

  const m = fileMeta(file, reference, parsed, chosen);
  const {shown, kind, hasPreview, preview, pagePath, titleName} = m;
  // A page once shown stays behind its source, so that going back to it does not start it again.
  if (preview && pagePath && pageShown !== pagePath) setPageShown(pagePath);
  const table = useMemo(() => (file && (preview === 'csv' || preview === 'tsv') ? parseDelimited(file.content, preview) : null), [file, preview]);
  const onBodyLayout = (event: LayoutChangeEvent) => {
    const {width, height} = event.nativeEvent.layout;
    setBodySize(prev => (prev.width === width && prev.height === height ? prev : {width, height}));
  };
  // A page was made to be looked at in a window, and gets most of this one; what is read stays narrow.
  // A video gets a widescreen one, known from its name so that the window does not change once it is read.
  const {cardWidth, cardHeight, origin} = viewerFrame(viewport, hasPreview && kind === 'html', isVideo(parsed.path), from);
  const size = {width: bodySize.width || cardWidth, height: bodySize.height || Math.max(240, cardHeight - 54)};

  return <>
    <FadeBackdrop exiting={closing} style={StyleSheet.absoluteFill}>
      <Backdrop label="Close file viewer" onPress={onClose} style={styles.backdrop} />
    </FadeBackdrop>
    <View style={styles.center} pointerEvents="box-none">
      <Appear origin={origin} from={from ? 0.88 : 0.96} response={from ? 0.26 : SPRING.modal} exiting={closing} accessibilityRole="none" accessibilityLabel={`File viewer: ${titleName}`} accessibilityViewIsModal
        style={[styles.card, {width: cardWidth, height: cardHeight}]}>
        <FileViewerHeader p={p} file={file} m={m} wrap={wrap}
          onMode={source => setChosen({reference, source})} onToggleWrap={() => setWrap(current => !current)} onClose={onClose} />
        {shown?.cut || table?.cut || file?.truncated ? <View style={styles.banner}>
          <Text selectable={false} style={styles.bannerText}>Not all of this file is shown.</Text>
        </View> : null}
        {loading ? <StateBox text="Loading…" />
          : error ? <StateBox text={error} danger />
          : file ? <LoadedBody p={p} file={file} m={m} table={table} wrap={wrap} size={size} onLayout={onBodyLayout} /> : null}
        {pagePath && file && pageShown === pagePath ? <View key="page" style={[styles.body, !preview && styles.away]}>
          <HtmlPreview key={pagePath} html={file.content} title={titleName} />
        </View> : null}
      </Appear>
    </View>
  </>;
}

/**
 * In-app IDE-style file viewer opened when clicking a file reference in chat or agent logs: line numbers,
 * syntax color coding, target-line highlighting, wrap toggle, and copy actions.
 */
export function FileViewer(props: FileViewerProps) {
  return <Portal><FileViewerSheet {...props} /></Portal>;
}

const WEB_MAX_CONTENT: ViewStyle = web ? Object.defineProperty({}, 'width', {value: 'max-content', enumerable: true}) : {};

const useStyles = themed(colors => StyleSheet.create({
  backdrop: {backgroundColor: colors.backdrop},
  center: {...StyleSheet.absoluteFillObject, alignItems: 'center', justifyContent: 'center', padding: 20},
  card: {backgroundColor: colors.bg, borderRadius: 14, borderWidth: StyleSheet.hairlineWidth, borderColor: colors.inputBorder, overflow: 'hidden',
    shadowColor: colors.shadow, shadowOpacity: 0.24, shadowRadius: 34, shadowOffset: {width: 0, height: 14}},
  header: {height: HEADER_HEIGHT, flexDirection: 'row', alignItems: 'center', gap: 16, paddingLeft: 18, paddingRight: 12,
    borderBottomWidth: StyleSheet.hairlineWidth, borderColor: colors.hairline, zIndex: 2},
  titleStack: {flex: 1, minWidth: 0, alignItems: 'flex-start'},
  titleLine: {flexDirection: 'row', alignItems: 'center', gap: 8, maxWidth: '100%'},
  fileName: {fontSize: 14.5, fontWeight: '600', letterSpacing: -0.1, color: colors.text, flexShrink: 1},
  meta: {fontSize: 12, color: colors.muted, flexShrink: 0},
  // Its text lines up with the name above it; what shows under the pointer reaches past it.
  path: {maxWidth: '100%', height: 19, marginLeft: -5, paddingHorizontal: 5, borderRadius: 5, flexDirection: 'row', alignItems: 'center', gap: 5},
  filePath: {fontFamily: mono, fontSize: 11.5, color: colors.muted, flexShrink: 1},
  unseen: {opacity: 0},
  lineTag: {backgroundColor: colors.mention, borderRadius: 5, paddingHorizontal: 6, height: 18, justifyContent: 'center', flexShrink: 0},
  lineTagText: {fontFamily: mono, fontSize: 11, fontWeight: '600', color: colors.link},
  tools: {flexDirection: 'row', alignItems: 'center', gap: 6, flexShrink: 0, zIndex: 3},
  tool: {width: 30, height: 30, borderRadius: 8},
  modes: {width: 156, marginRight: 4},
  open: {marginLeft: 4},
  divider: {width: StyleSheet.hairlineWidth, height: 18, marginHorizontal: 4, backgroundColor: colors.inputBorder},
  banner: {backgroundColor: colors.panel, borderBottomWidth: StyleSheet.hairlineWidth, borderColor: colors.hairline, paddingHorizontal: 16, paddingVertical: 6},
  bannerText: {fontSize: 12, color: colors.muted},
  stateBox: {flex: 1, flexDirection: 'row', alignItems: 'center', justifyContent: 'center', gap: 8, padding: 28},
  stateText: {fontSize: 13.5, color: colors.muted, textAlign: 'center'},
  body: {flex: 1, minWidth: 0, backgroundColor: colors.bg},
  away: {display: 'none'},
  fill: {flex: 1, minWidth: 0},
  probe: {position: 'absolute', left: 0, top: 0, width: 2000, flexDirection: 'row', alignItems: 'flex-start', opacity: 0},
  bodyContent: {paddingVertical: BODY_PAD, minWidth: '100%'},
  bodyContentNoWrap: {paddingVertical: BODY_PAD, minWidth: '100%', alignSelf: 'flex-start', ...WEB_MAX_CONTENT},
  horizontalOuter: {minWidth: '100%'},
  codeSheet: {width: '100%', minWidth: 0},
  codeSheetNoWrap: {minWidth: '100%', ...WEB_MAX_CONTENT},
  row: {flexDirection: 'row', alignItems: 'flex-start', minHeight: LINE_HEIGHT, paddingRight: ROW_PAD_RIGHT},
  rowHighlighted: {backgroundColor: colors.lineHighlight},
  highlightBar: {position: 'absolute', left: 0, top: 0, bottom: 0, width: 2.5, backgroundColor: colors.lineHighlightBorder, zIndex: 1},
  gutter: {paddingRight: 12, paddingLeft: 8, alignItems: 'flex-end', justifyContent: 'flex-start', flexShrink: 0,
    borderRightWidth: StyleSheet.hairlineWidth, borderColor: colors.hairline, marginRight: GUTTER_GAP},
  lineNumber: {fontFamily: mono, fontSize: 12, lineHeight: LINE_HEIGHT, color: colors.faint, fontVariant: ['tabular-nums']},
  lineNumberHighlighted: {color: colors.link, fontWeight: '600'},
  codeLine: {fontFamily: mono, fontSize: 13, lineHeight: LINE_HEIGHT, color: colors.text},
  codeLineWrap: {flex: 1, minWidth: 0},
  codeLineNoWrap: {flexShrink: 0, ...(web ? {whiteSpace: 'pre'} : {})},
  keyword: {color: colors.synKeyword},
  string: {color: colors.synString},
  comment: {color: colors.synComment},
  number: {color: colors.synNumber},
  type: {color: colors.synType},
  function: {color: colors.synFunction},
  property: {color: colors.synProperty},
  operator: {color: colors.synOperator},
  tag: {color: colors.synTag},
}));
