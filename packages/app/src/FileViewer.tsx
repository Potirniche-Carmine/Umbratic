import React, {memo, useCallback, useEffect, useLayoutEffect, useMemo, useRef, useState} from 'react';
import {Animated, ScrollView, StyleSheet, Text, View, type LayoutChangeEvent, type NativeScrollEvent, type NativeSyntheticEvent, type TextStyle, type ViewStyle} from 'react-native';
import {mono} from './colors';
import {Button, Hoverable} from './controls';
import {useEscape} from './escape';
import {previewKind, parseDelimited, svgDataUrl} from './documents';
import {canShowPage, HtmlPreview, MarkdownPreview, PdfPages, PictureView, SectionsView, TableView} from './DocumentViews';
import {canOpenDocument, copyText, noFocusRing, openDocument, openLink, web} from './host';
import {Icon} from './Icon';
import {Backdrop} from './Menu';
import {Appear, EASE_OUT, FadeBackdrop, NATIVE_DRIVER, SPRING} from './motion';
import {Portal, useViewport} from './Portal';
import type {FileView, PageImage} from './protocol';
import {detectLanguage, LANGUAGE_LABELS, parseFileRef, tokenizeCode, type Token, type TokenKind} from './syntax';
import {themed, useTheme} from './theme';

const LINE_HEIGHT = 20;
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

function getTokenizedCache(key: string): Token[][] | undefined {
  const hit = tokenizedCache.get(key);
  if (!hit) return undefined;
  tokenizedCache.delete(key);
  tokenizedCache.set(key, hit);
  return hit;
}

function setTokenizedCache(key: string, value: Token[][]) {
  tokenizedCache.delete(key);
  tokenizedCache.set(key, value);
  if (tokenizedCache.size > TOKEN_CACHE_MAX) {
    const oldest = tokenizedCache.keys().next().value;
    if (oldest !== undefined) tokenizedCache.delete(oldest);
  }
}

function isWide(code: number): boolean {
  return (code >= 0x1100 && code <= 0x115f) || (code >= 0x2e80 && code <= 0x303e) || (code >= 0x3041 && code <= 0x33ff)
    || (code >= 0x3400 && code <= 0x4dbf) || (code >= 0x4e00 && code <= 0x9fff) || (code >= 0xa000 && code <= 0xa4cf)
    || (code >= 0xac00 && code <= 0xd7a3) || (code >= 0xf900 && code <= 0xfaff) || (code >= 0xfe30 && code <= 0xfe4f)
    || (code >= 0xff00 && code <= 0xff60) || (code >= 0xffe0 && code <= 0xffe6) || (code >= 0x1f300 && code <= 0x1faff)
    || (code >= 0x20000 && code <= 0x3fffd);
}

// Monospace cells a line takes: a tab runs to the next tab stop, and East Asian wide characters and emoji take two, so
// the height and width worked out from it are not short.
function lineCellsText(text: string): number {
  let cells = 0;
  const len = text.length;
  for (let i = 0; i < len; i++) {
    let code = text.charCodeAt(i);
    if (code >= 32 && code < 127) { cells++; continue; }
    if (code === 9) { cells += TAB_CELLS - (cells % TAB_CELLS); continue; }
    if (code >= 0xd800 && code <= 0xdbff && i + 1 < len) {
      const next = text.charCodeAt(i + 1);
      if (next >= 0xdc00 && next <= 0xdfff) {
        code = ((code - 0xd800) << 10) + (next - 0xdc00) + 0x10000;
        i++;
      }
    }
    if ((code >= 0x300 && code < 0x370) || code === 0x200d || (code >= 0xfe00 && code <= 0xfe0f)) continue;
    cells += code >= 0x1100 && isWide(code) ? 2 : 1;
  }
  return cells;
}

// Index of the row that holds y, given the rows' tops (offsets[n] is the total height).
function rowAt(offsets: Float64Array, y: number): number {
  let lo = 0, hi = Math.max(0, offsets.length - 2);
  while (lo < hi) {
    const mid = (lo + hi + 1) >> 1;
    if (offsets[mid] <= y) lo = mid; else hi = mid - 1;
  }
  return lo;
}

function formatBytes(bytes: number): string {
  if (bytes < 1024) return `${bytes} B`;
  if (bytes < 1024 * 1024) return `${(bytes / 1024).toFixed(bytes < 10 * 1024 ? 1 : 0)} KB`;
  return `${(bytes / (1024 * 1024)).toFixed(1)} MB`;
}

type FileViewerProps = {
  /** The channel whose folder the file is in. */
  channelId: string;
  reference: string;
  load: (channelId: string, path: string) => Promise<FileView>;
  loadPage: (channelId: string, path: string, page: number, width: number) => Promise<PageImage>;
  /** Whether the file is on this computer, where its own app can open it. */
  here: boolean;
  onOpenFile?: (path: string) => void;
  directFile?: FileView;
  /** Where the file is on claude.ai, opened by a button in place of its path. */
  link?: string;
  onClose: () => void;
};

type FileViewerStyles = ReturnType<typeof useStyles>;

function styleForToken(kind: TokenKind, styles: FileViewerStyles): TextStyle | undefined {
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
          : <Text key={idx} style={styleForToken(token.kind, styles)}>{token.text}</Text>
      )) : ' '}
    </Text>
  </View>;
});

// Word-wrapped code for long files, drawing only the rows near the view. Rows wrap to different heights, so each row
// counts as its measured height once it has been on screen and as an estimate from its length until then; the spacers
// above and below come from those heights, so the scroll height is about right from the start and only moves by what
// an estimate missed.
function WrappedCode({tokenized, cells, charWidth, fallbackWidth, viewHeight, gutterWidth, targetStart, targetEnd, styles}: {
  tokenized: Token[][]; cells: Int32Array; charWidth: number; fallbackWidth: number; viewHeight: number; gutterWidth: number;
  targetStart?: number; targetEnd?: number; styles: FileViewerStyles;
}) {
  const scroll = useRef<ScrollView>(null);
  const [sheetWidth, setSheetWidth] = useState(0);
  const [top, setTop] = useState(0);
  const [version, setVersion] = useState(0);
  // A height is kept with the width it was measured at, so after a resize it is ignored rather than trusted.
  const measured = useMemo(() => ({height: new Float64Array(cells.length), width: new Float64Array(cells.length)}), [cells.length]);
  const rowWidth = sheetWidth || fallbackWidth;
  const cols = Math.max(1, Math.floor((rowWidth - gutterWidth - GUTTER_GAP - ROW_PAD_RIGHT) / (charWidth || CHAR_WIDTH_FALLBACK)));
  // Rebuilt when the width changes or `version` says a batch of rows measured differently from what was assumed.
  const offsets = useMemo(() => {
    const out = new Float64Array(cells.length + 1);
    for (let i = 0; i < cells.length; i++) {
      const known = measured.height[i] > 0 && Math.abs(measured.width[i] - rowWidth) < 0.5;
      out[i + 1] = out[i] + (known ? measured.height[i] : LINE_HEIGHT * Math.max(1, Math.ceil(cells[i] / cols)));
    }
    return out;
  }, [cells, cols, measured, rowWidth, version]);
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
    if (Math.abs(state.offsets[i + 1] - state.offsets[i] - height) < 0.5 || state.frame) return;
    state.frame = requestAnimationFrame(() => { state.frame = 0; setVersion(v => v + 1); });
  }, [measured]);

  const onSheetLayout = useCallback((event: LayoutChangeEvent) => {
    const width = event.nativeEvent.layout.width;
    setSheetWidth(prev => (Math.abs(prev - width) < 0.5 ? prev : width));
  }, []);

  // Rows change state only when the top row has moved by a few, not on every scroll event.
  const onScroll = useCallback((event: NativeSyntheticEvent<NativeScrollEvent>) => {
    const state = live.current;
    state.y = event.nativeEvent.contentOffset.y;
    const row = rowAt(state.offsets, state.y - BODY_PAD);
    if (Math.abs(row - state.top) >= 4) { state.top = row; setTop(row); }
  }, []);

  // When heights above the view change (rows drawn for the first time, or a resize), keep the line being read in place.
  // Browsers already do this for a scrolled element, so only native apps move the scroll here.
  const shown = useRef<Float64Array | null>(null);
  useLayoutEffect(() => {
    const prev = shown.current, state = live.current;
    shown.current = offsets;
    if (web || !prev || prev === offsets || prev.length !== offsets.length || state.y <= BODY_PAD) return;
    const anchor = rowAt(prev, state.y - BODY_PAD);
    const delta = offsets[anchor] - prev[anchor];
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
    state.y = state.offsets[row];
    state.top = row;
    setTop(row);
    requestAnimationFrame(() => scroll.current?.scrollTo({y: state.y, animated: false}));
  }, [targetStart, sheetWidth, charWidth]);

  const count = cells.length;
  const first = Math.min(top, Math.max(0, count - 1));
  const start = Math.max(0, first - OVERSCAN);
  const end = Math.min(count, rowAt(offsets, offsets[first] + viewHeight) + 1 + OVERSCAN);
  const rows = [];
  for (let index = start; index < end; index++) {
    const lineNo = index + 1;
    const highlighted = !!targetStart && lineNo >= targetStart && lineNo <= (targetEnd ?? targetStart);
    rows.push(<CodeRow key={lineNo} lineNo={lineNo} tokens={tokenized[index]} highlighted={highlighted} gutterWidth={gutterWidth} wrap styles={styles} onMeasure={cells[index] > cols ? onRowLayout : undefined} />);
  }
  return <ScrollView ref={scroll} onScroll={onScroll} scrollEventThrottle={16} horizontal={false} showsHorizontalScrollIndicator={false} {...noFocusRing}
    style={styles.fill} contentContainerStyle={styles.bodyContent}>
    <View style={styles.codeSheet} onLayout={onSheetLayout}>
      {start > 0 ? <View style={{height: offsets[start]}} /> : null}
      {rows}
      {end < count ? <View style={{height: offsets[count] - offsets[end]}} /> : null}
    </View>
  </ScrollView>;
}

function FileViewerSheet({channelId, reference, load, loadPage, here, onOpenFile, directFile, link, onClose}: FileViewerProps) {
  const {colors} = useTheme(); const styles = useStyles();
  const viewport = useViewport();
  const parsed = useMemo(() => parseFileRef(reference), [reference]);
  const [file, setFile] = useState<FileView | null>(directFile ?? null);
  const [error, setError] = useState<string | null>(null);
  const [loading, setLoading] = useState(!directFile);
  const [wrap, setWrap] = useState(true);
  // Preview or source, until another file is opened: a line in the reference means its source.
  const [chosen, setChosen] = useState<{reference: string; source: boolean} | null>(null);
  const [copied, setCopied] = useState<'code' | 'path' | null>(null);
  const [bodySize, setBodySize] = useState<{width: number; height: number}>({width: 0, height: 0});
  const [noWrapScrollY, setNoWrapScrollY] = useState(0);
  const [charWidth, setCharWidth] = useState(0);
  const timer = useRef<ReturnType<typeof setTimeout> | undefined>(undefined);
  const verticalScroll = useRef<ScrollView>(null);
  const contentOpacity = useRef(new Animated.Value(directFile ? 1 : 0)).current;
  const wasLoading = useRef(!directFile);

  useEscape(onClose);
  useEffect(() => () => { if (timer.current !== undefined) clearTimeout(timer.current); }, []);

  useEffect(() => {
    if (directFile) {
      setFile(directFile);
      setError(null);
      setLoading(false);
      return;
    }
    let active = true;
    setLoading(true);
    setError(null);
    setFile(null);
    load(channelId, parsed.path).then(
      loaded => { if (active) { setFile(loaded); setLoading(false); } },
      cause => { if (active) { setError(cause instanceof Error ? cause.message : String(cause)); setLoading(false); } },
    );
    return () => { active = false; };
  }, [channelId, parsed.path, load, directFile]);

  const shown = file?.document;
  const kind = file && !file.binary ? previewKind(file.name) : null;
  // A cut-off drawing shows nothing, and a native Image draws no SVG: on the Mac a drawing is shown as a page.
  const hasPreview = !!kind && (kind === 'html' || kind === 'svg' ? canShowPage && !(kind === 'svg' && file?.truncated) : true);
  const showSource = chosen?.reference === reference ? chosen.source : !!parsed.line;
  const preview = hasPreview && !showSource ? kind : null;
  const isText = !!file && !file.binary && !shown;
  const isSource = isText && !preview;
  const table = useMemo(() => (file && (preview === 'csv' || preview === 'tsv') ? parseDelimited(file.content, preview) : null), [file, preview]);
  const filePath = file?.path;
  const drawPage = useCallback((page: number, width: number) => loadPage(channelId, filePath ?? parsed.path, page, width), [loadPage, channelId, filePath, parsed.path]);
  useEffect(() => setNoWrapScrollY(0), [preview]);

  useEffect(() => {
    if (loading || !file || file.binary) {
      wasLoading.current = true;
      contentOpacity.setValue(0);
      return;
    }
    if (!wasLoading.current) {
      contentOpacity.setValue(1);
      return;
    }
    wasLoading.current = false;
    const fade = Animated.timing(contentOpacity, {
      toValue: 1,
      duration: 140,
      easing: EASE_OUT,
      useNativeDriver: NATIVE_DRIVER,
    });
    fade.start();
    return () => fade.stop();
  }, [loading, file, contentOpacity]);

  const onBodyLayout = useCallback((event: LayoutChangeEvent) => {
    const {width, height} = event.nativeEvent.layout;
    setBodySize(prev => (prev.width === width && prev.height === height ? prev : {width, height}));
  }, []);

  const onProbeLayout = useCallback((event: LayoutChangeEvent) => {
    const width = event.nativeEvent.layout.width / PROBE_TEXT.length;
    if (width > 0) setCharWidth(prev => (Math.abs(prev - width) < 0.01 ? prev : width));
  }, []);

  const lang = useMemo(() => detectLanguage(file?.name ?? parsed.path), [file?.name, parsed.path]);
  const rawLines = useMemo(() => (file && isSource ? file.content.split('\n') : []), [file, isSource]);
  const cells = useMemo(() => Int32Array.from(rawLines, lineCellsText), [rawLines]);
  const maxCells = useMemo(() => cells.reduce((max, value) => (value > max ? value : max), 0), [cells]);
  const tokenCacheKey = file && isSource ? `${file.path}\0${file.size}\0${file.content.length}\0${lang}` : null;
  const targetStart = parsed.line;
  const targetEnd = parsed.endLine ?? parsed.line;

  const initialTokenized = useMemo<Token[][]>(() => {
    if (!file || !isSource || !tokenCacheKey) return [];
    const cached = getTokenizedCache(tokenCacheKey);
    if (cached) return cached;
    if (rawLines.length <= SYNC_TOKENIZE_LINES) {
      const full = tokenizeCode(file.content, lang);
      setTokenizedCache(tokenCacheKey, full);
      return full;
    }
    const out: Token[][] = rawLines.map(line => (line ? [{kind: 'plain', text: line}] : []));
    const focusStart = targetStart && targetStart > SYNC_TOKENIZE_LINES - 60
      ? Math.max(0, targetStart - 60)
      : 0;
    const focusEnd = Math.min(rawLines.length, Math.max(focusStart + SYNC_TOKENIZE_LINES, (targetEnd ?? 0) + 60));
    const sliceTokens = tokenizeCode(rawLines.slice(focusStart, focusEnd).join('\n'), lang);
    for (let i = 0; i < sliceTokens.length && focusStart + i < out.length; i++) {
      out[focusStart + i] = sliceTokens[i];
    }
    return out;
  }, [file, isSource, tokenCacheKey, rawLines, lang, targetStart, targetEnd]);

  const [progressive, setProgressive] = useState<{key: string; tokens: Token[][]} | null>(null);
  const tokenized = progressive && progressive.key === tokenCacheKey ? progressive.tokens : initialTokenized;

  const noWrapScrollYRef = useRef(0);
  noWrapScrollYRef.current = noWrapScrollY;

  useEffect(() => {
    if (!file || !isSource || !tokenCacheKey || rawLines.length <= SYNC_TOKENIZE_LINES) return;
    if (getTokenizedCache(tokenCacheKey)) return;
    let cancelled = false;
    let cursor = 0;
    const focusStart = targetStart && targetStart > SYNC_TOKENIZE_LINES - 40
      ? Math.max(0, targetStart - 40)
      : 0;
    const focusEnd = Math.min(rawLines.length, Math.max(focusStart + SYNC_TOKENIZE_LINES, (targetEnd ?? 0) + 40));
    const working = initialTokenized.slice();
    let timer: ReturnType<typeof setTimeout> | null = null;
    const step = () => {
      timer = null;
      if (cancelled) return;
      if (cursor >= focusStart && cursor < focusEnd) cursor = focusEnd;
      if (cursor >= rawLines.length) {
        setTokenizedCache(tokenCacheKey, working);
        setProgressive({key: tokenCacheKey, tokens: working});
        return;
      }
      const nextEnd = cursor < focusStart
        ? Math.min(focusStart, cursor + TOKENIZE_CHUNK_LINES)
        : Math.min(rawLines.length, cursor + TOKENIZE_CHUNK_LINES);
      const chunk = tokenizeCode(rawLines.slice(cursor, nextEnd).join('\n'), lang);
      for (let i = 0; i < chunk.length && cursor + i < working.length; i++) {
        working[cursor + i] = chunk[i];
      }
      const chunkStart = cursor;
      cursor = nextEnd;
      const done = cursor >= rawLines.length;
      if (done) setTokenizedCache(tokenCacheKey, working);
      // Only trigger a React commit while filling offscreen chunks if the chunk overlaps the visible window or completes.
      const visibleStart = Math.max(0, Math.floor(noWrapScrollYRef.current / LINE_HEIGHT) - OVERSCAN);
      const visibleEnd = visibleStart + 90;
      if (done || (chunkStart < visibleEnd && nextEnd > visibleStart)) {
        setProgressive({key: tokenCacheKey, tokens: working.slice()});
      }
      if (!done) {
        timer = setTimeout(step, TOKENIZE_STEP_DELAY_MS);
      }
    };
    timer = setTimeout(step, TOKENIZE_INITIAL_DELAY_MS);
    return () => {
      cancelled = true;
      if (timer !== null) clearTimeout(timer);
    };
  }, [file, isSource, tokenCacheKey, rawLines, lang, initialTokenized, targetStart, targetEnd]);

  const virtualized = rawLines.length > VIRTUALIZE_AT;

  useEffect(() => {
    setNoWrapScrollY(0);
  }, [file]);

  useEffect(() => {
    // Long wrapped files jump to the line themselves, from their row heights.
    if (!file || file.binary || !parsed.line || (wrap && virtualized)) return;
    const offset = Math.max(0, (parsed.line - 5) * LINE_HEIGHT);
    const frame = requestAnimationFrame(() => {
      verticalScroll.current?.scrollTo({y: offset, animated: false});
      if (!wrap) setNoWrapScrollY(offset);
    });
    return () => cancelAnimationFrame(frame);
  }, [file, parsed.line, wrap, virtualized, showSource]);

  const flashCopied = (which: 'code' | 'path', value: string) => {
    copyText(value);
    setCopied(which);
    if (timer.current !== undefined) clearTimeout(timer.current);
    timer.current = setTimeout(() => setCopied(null), 1600);
  };

  const titleName = file?.name ?? (parsed.path.split(/[/\\]/).pop() || parsed.path);
  const relPath = file?.relativePath ?? parsed.path;
  const showSubPath = relPath !== titleName;
  const lineBadge = targetStart ? (targetEnd && targetEnd > targetStart ? `L${targetStart}–${targetEnd}` : `L${targetStart}`) : null;

  const digits = Math.max(3, String(rawLines.length || 1).length);
  const gutterWidth = Math.round(digits * 8.2 + 22);

  // A page was made to be looked at in a window, and gets most of this one; what is read stays narrow.
  const page = hasPreview && kind === 'html';
  const cardWidth = Math.min(page ? 1440 : 1080, Math.max(360, viewport.width - 56));
  const cardHeight = Math.min(page ? 1080 : 780, Math.max(320, viewport.height - (page ? 56 : 72)));
  const bodyHeight = bodySize.height || Math.max(240, cardHeight - 54);
  const bodyWidth = bodySize.width || cardWidth;
  const effectiveSize = useMemo(() => ({width: bodyWidth, height: bodyHeight}), [bodyWidth, bodyHeight]);

  const onNoWrapScroll = useCallback((event: NativeSyntheticEvent<NativeScrollEvent>) => {
    if (!virtualized) return;
    const y = event.nativeEvent.contentOffset.y;
    setNoWrapScrollY(prev => (Math.abs(y - prev) >= LINE_HEIGHT * 4 ? y : prev));
  }, [virtualized]);

  // Long unwrapped files draw only some rows, so the sheet gets a fixed width from the longest line: sized by the rows
  // on screen it would change, and the horizontal scroll bar with it, as rows come and go.
  const noWrapWidth = Math.max(bodyWidth, Math.ceil(maxCells * (charWidth || CHAR_WIDTH_FALLBACK)) + gutterWidth + GUTTER_GAP + ROW_PAD_RIGHT + 24);

  const codeRows = useMemo(() => {
    if (wrap && virtualized) return null;
    if (!wrap && virtualized) {
      const start = Math.max(0, Math.floor(noWrapScrollY / LINE_HEIGHT) - OVERSCAN);
      const end = Math.min(tokenized.length, Math.ceil((noWrapScrollY + bodyHeight) / LINE_HEIGHT) + OVERSCAN);
      return <View style={[styles.codeSheetNoWrap, {width: noWrapWidth}]}>
        {start > 0 ? <View style={{height: start * LINE_HEIGHT}} /> : null}
        {tokenized.slice(start, end).map((tokens, idx) => {
          const lineNo = start + idx + 1;
          const highlighted = !!targetStart && lineNo >= targetStart && lineNo <= (targetEnd ?? targetStart);
          return <CodeRow key={lineNo} lineNo={lineNo} tokens={tokens} highlighted={highlighted} gutterWidth={gutterWidth} wrap={false} styles={styles} />;
        })}
        {end < tokenized.length ? <View style={{height: (tokenized.length - end) * LINE_HEIGHT}} /> : null}
      </View>;
    }
    return <View style={wrap ? styles.codeSheet : styles.codeSheetNoWrap}>
      {tokenized.map((tokens, index) => {
        const lineNo = index + 1;
        const highlighted = !!targetStart && lineNo >= targetStart && lineNo <= (targetEnd ?? targetStart);
        return <CodeRow key={lineNo} lineNo={lineNo} tokens={tokens} highlighted={highlighted} gutterWidth={gutterWidth} wrap={wrap} styles={styles} />;
      })}
    </View>;
  }, [tokenized, virtualized, noWrapScrollY, bodyHeight, noWrapWidth, targetStart, targetEnd, gutterWidth, wrap, styles]);

  return <>
    <FadeBackdrop style={StyleSheet.absoluteFill}>
      <Backdrop label="Close file viewer" onPress={onClose} style={styles.backdrop} />
    </FadeBackdrop>
    <View style={styles.center} pointerEvents="box-none">
      <Appear origin="center" from={0.96} response={SPRING.modal} accessibilityRole="none" accessibilityLabel={`File viewer: ${titleName}`} accessibilityViewIsModal
        style={[styles.card, {width: cardWidth, height: cardHeight}]}>
        <View style={styles.header}>
          <View style={styles.headerLeft}>
            <Icon name="file" color={colors.link} size={16} />
            <View style={styles.titleStack}>
              <View style={styles.titleLine}>
                <Text selectable={false} numberOfLines={1} style={styles.fileName}>{titleName}</Text>
                {lineBadge ? <View style={styles.lineTag}><Text selectable={false} style={styles.lineTagText}>{lineBadge}</Text></View> : null}
                {file?.binary || shown || preview ? null : <View style={styles.langTag}><Text selectable={false} style={styles.langTagText}>{LANGUAGE_LABELS[lang]}</Text></View>}
              </View>
              {showSubPath ? <Text selectable numberOfLines={1} {...noFocusRing} style={styles.filePath}>{relPath}</Text> : null}
            </View>
          </View>
          <View style={styles.headerRight}>
            {isSource ? <Text selectable={false} style={styles.meta}>
              {`${file!.lines} ${file!.lines === 1 ? 'line' : 'lines'} · ${formatBytes(file!.size)}`}
            </Text> : shown ? <Text selectable={false} style={styles.meta}>
              {shown.kind === 'pdf' ? `${shown.pageTotal} ${shown.pageTotal === 1 ? 'page' : 'pages'} · ${formatBytes(file!.size)}` : formatBytes(file!.size)}
            </Text> : null}
            {hasPreview ? <View style={styles.modes}>
              {([['Preview', false], ['Source', true]] as const).map(([label, source]) => <Hoverable key={label} accessibilityRole="button"
                accessibilityLabel={label} accessibilityState={{selected: showSource === source}} onPress={() => setChosen({reference, source})}
                style={({hovered}) => [styles.pillBtn, showSource === source && styles.pillBtnActive, hovered && showSource !== source && {backgroundColor: colors.fill}]}>
                <Text selectable={false} style={[styles.pillBtnText, showSource === source && {color: colors.text}]}>{label}</Text>
              </Hoverable>)}
            </View> : null}
            {isSource ? <Hoverable press={0.96} accessibilityRole="button" accessibilityLabel={wrap ? 'Disable word wrap' : 'Enable word wrap'}
              onPress={() => setWrap(current => !current)}
              style={({hovered, pressed}) => [styles.pillBtn, wrap && styles.pillBtnActive, hovered && {backgroundColor: colors.fill}, pressed && {opacity: 0.7}]}>
              <Text selectable={false} style={[styles.pillBtnText, wrap && {color: colors.text}]}>Wrap</Text>
            </Hoverable> : null}
            {link ? <Button label="Open on claude.ai" icon="external" quiet onPress={() => openLink(link)} style={styles.actionBtn} /> : <Button label={copied === 'path' ? 'Path copied' : 'Copy path'} icon={copied === 'path' ? 'check' : 'copy'} quiet
              onPress={() => flashCopied('path', relPath)} style={styles.actionBtn} />}
            {isText ? <Button label={copied === 'code' ? 'Copied' : 'Copy'} icon={copied === 'code' ? 'check' : 'copy'} quiet
              onPress={() => flashCopied('code', file!.content)} style={styles.actionBtn} /> : null}
            {canOpenDocument && here && file && (shown || kind || /\.zip$/i.test(file.name)) ? <Button label="Open" quiet onPress={() => openDocument(file.path)} style={styles.actionBtn} /> : null}
            <Hoverable accessibilityRole="button" accessibilityLabel="Close file viewer" onPress={onClose} hitSlop={8}
              style={({hovered, pressed}) => [styles.closeBtn, hovered && {backgroundColor: colors.fill}, pressed && {opacity: 0.72}]}>
              {({hovered}) => <Icon name="close" color={hovered ? colors.text : colors.muted} size={16} />}
            </Hoverable>
          </View>
        </View>

        {shown?.cut || table?.cut ? <View style={styles.banner}>
          <Text selectable={false} style={styles.bannerText}>Not all of this file is shown.</Text>
        </View> : null}
        {file?.truncated ? <View style={styles.banner}>
          <Text selectable={false} style={styles.bannerText}>
            {`Showing the first ${formatBytes(file.content.length)} of ${formatBytes(file.size)}.`}
          </Text>
        </View> : null}

        {loading ? <View style={styles.stateBox}>
          <Text selectable={false} style={styles.stateText}>Loading…</Text>
        </View> : error ? <View style={styles.stateBox}>
          <Icon name="circleAlert" color={colors.danger} size={18} />
          <Text selectable {...noFocusRing} style={[styles.stateText, {color: colors.danger}]}>{error}</Text>
        </View> : shown && shown.kind !== 'none' ? <View key="document" style={styles.body} onLayout={onBodyLayout}>
          {shown.kind === 'pdf' ? <PdfPages key={file!.path} view={shown} size={effectiveSize} load={drawPage} cacheKey={`${file!.path}:${file!.size}`} />
            : shown.kind === 'image' ? <PictureView uri={shown.url!} size={effectiveSize} />
            : <SectionsView key={file!.path} view={shown} width={bodyWidth} />}
        </View> : shown ? <View style={styles.stateBox}>
          <Text selectable={false} style={styles.stateText}>{shown.message}</Text>
        </View> : preview ? <View key="preview" style={styles.body} onLayout={onBodyLayout}>
          {preview === 'markdown' ? <MarkdownPreview body={file!.content} onOpenFile={onOpenFile} />
            : preview === 'html' ? <HtmlPreview key={file!.path} html={file!.content} title={titleName} />
            : preview === 'svg' && !web ? <HtmlPreview key={file!.path} html={file!.content} title={titleName} />
            : preview === 'svg' ? <PictureView uri={svgDataUrl(file!.content)} size={effectiveSize} />
            : <TableView rows={table!.rows} width={bodyWidth} />}
        </View> : file?.binary ? <View style={styles.stateBox}>
          <Text selectable={false} style={styles.stateText}>{`Binary file (${formatBytes(file.size)}) cannot be previewed as text.`}</Text>
        </View> : <View key="source" style={styles.body} onLayout={onBodyLayout}>
          {/* One hidden line of the code font, to learn its character width. */}
          <View pointerEvents="none" accessibilityElementsHidden importantForAccessibility="no-hide-descendants" style={styles.probe}>
            <Text selectable={false} style={styles.codeLine} onLayout={onProbeLayout}>{PROBE_TEXT}</Text>
          </View>
          <Animated.View style={[styles.fill, {opacity: contentOpacity}]}>
            {wrap && virtualized ? (
              <WrappedCode key={reference} tokenized={tokenized} cells={cells} charWidth={charWidth} fallbackWidth={bodyWidth} viewHeight={bodyHeight}
                gutterWidth={gutterWidth} targetStart={targetStart} targetEnd={targetEnd} styles={styles} />
            ) : wrap ? (
              <ScrollView ref={verticalScroll} horizontal={false} showsHorizontalScrollIndicator={false} {...noFocusRing}
                style={styles.fill} contentContainerStyle={styles.bodyContent}>
                {codeRows}
              </ScrollView>
            ) : web ? (
              <ScrollView ref={verticalScroll} onScroll={onNoWrapScroll} scrollEventThrottle={32} {...noFocusRing}
                style={[styles.fill, {overflowX: 'auto', overflowY: 'auto'} as unknown as ViewStyle]} contentContainerStyle={styles.bodyContentNoWrap}>
                {codeRows}
              </ScrollView>
            ) : (
              <ScrollView horizontal showsHorizontalScrollIndicator showsVerticalScrollIndicator={false} {...noFocusRing}
                style={styles.fill} contentContainerStyle={styles.horizontalOuter}>
                <ScrollView ref={verticalScroll} onScroll={onNoWrapScroll} scrollEventThrottle={32}
                  horizontal={false} showsHorizontalScrollIndicator={false} showsVerticalScrollIndicator {...noFocusRing}
                  style={{height: bodyHeight, minWidth: bodyWidth, flexGrow: 0, flexShrink: 0, ...(virtualized ? {width: noWrapWidth} : {})}}
                  contentContainerStyle={styles.bodyContentNoWrap}>
                  {codeRows}
                </ScrollView>
              </ScrollView>
            )}
          </Animated.View>
        </View>}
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

const useStyles = themed(colors => StyleSheet.create({
  backdrop: {backgroundColor: colors.backdrop},
  center: {...StyleSheet.absoluteFillObject, alignItems: 'center', justifyContent: 'center', padding: 20},
  card: {backgroundColor: colors.bg, borderRadius: 14, borderWidth: StyleSheet.hairlineWidth, borderColor: colors.inputBorder, overflow: 'hidden',
    shadowColor: colors.shadow, shadowOpacity: 0.24, shadowRadius: 34, shadowOffset: {width: 0, height: 14}},
  header: {flexDirection: 'row', alignItems: 'center', justifyContent: 'space-between', gap: 12, paddingLeft: 16, paddingRight: 10, paddingVertical: 10,
    backgroundColor: colors.panel, borderBottomWidth: StyleSheet.hairlineWidth, borderColor: colors.hairline, zIndex: 2},
  headerLeft: {flexDirection: 'row', alignItems: 'center', gap: 10, flex: 1, minWidth: 0},
  titleStack: {flex: 1, minWidth: 0, gap: 1},
  titleLine: {flexDirection: 'row', alignItems: 'center', gap: 7, minWidth: 0},
  fileName: {fontSize: 14, fontWeight: '600', color: colors.text, flexShrink: 1},
  filePath: {fontFamily: mono, fontSize: 11.5, color: colors.muted},
  langTag: {backgroundColor: colors.tag, borderRadius: 5, paddingHorizontal: 6, height: 18, justifyContent: 'center', flexShrink: 0},
  langTagText: {fontSize: 11, fontWeight: '500', color: colors.tagText},
  lineTag: {backgroundColor: colors.mention, borderRadius: 5, paddingHorizontal: 6, height: 18, justifyContent: 'center', flexShrink: 0},
  lineTagText: {fontFamily: mono, fontSize: 11, fontWeight: '600', color: colors.link},
  headerRight: {flexDirection: 'row', alignItems: 'center', gap: 4, flexShrink: 0, zIndex: 3},
  meta: {fontSize: 11.5, color: colors.muted, marginRight: 6},
  pillBtn: {height: 26, paddingHorizontal: 9, borderRadius: 7, alignItems: 'center', justifyContent: 'center', borderWidth: StyleSheet.hairlineWidth, borderColor: 'transparent'},
  pillBtnActive: {backgroundColor: colors.tag, borderColor: colors.hairline},
  pillBtnText: {fontSize: 12, fontWeight: '500', color: colors.muted},
  actionBtn: {height: 26, paddingHorizontal: 8},
  modes: {flexDirection: 'row', alignItems: 'center', gap: 2, marginRight: 4},
  closeBtn: {width: 28, height: 28, borderRadius: 7, alignItems: 'center', justifyContent: 'center'},
  banner: {backgroundColor: colors.panel, borderBottomWidth: StyleSheet.hairlineWidth, borderColor: colors.hairline, paddingHorizontal: 16, paddingVertical: 6},
  bannerText: {fontSize: 12, color: colors.muted},
  stateBox: {flex: 1, flexDirection: 'row', alignItems: 'center', justifyContent: 'center', gap: 8, padding: 28},
  stateText: {fontSize: 13.5, color: colors.muted, textAlign: 'center'},
  body: {flex: 1, minWidth: 0, backgroundColor: colors.bg},
  fill: {flex: 1, minWidth: 0},
  probe: {position: 'absolute', left: 0, top: 0, width: 2000, flexDirection: 'row', alignItems: 'flex-start', opacity: 0},
  bodyContent: {paddingVertical: BODY_PAD, minWidth: '100%'},
  bodyContentNoWrap: {paddingVertical: BODY_PAD, minWidth: '100%', alignSelf: 'flex-start', ...(web ? ({width: 'max-content'} as unknown as ViewStyle) : {})},
  horizontalOuter: {minWidth: '100%'},
  codeSheet: {width: '100%', minWidth: 0},
  codeSheetNoWrap: {minWidth: '100%', ...(web ? ({width: 'max-content'} as unknown as ViewStyle) : {})},
  row: {flexDirection: 'row', alignItems: 'flex-start', minHeight: LINE_HEIGHT, paddingRight: ROW_PAD_RIGHT},
  rowHighlighted: {backgroundColor: colors.lineHighlight},
  highlightBar: {position: 'absolute', left: 0, top: 0, bottom: 0, width: 2.5, backgroundColor: colors.lineHighlightBorder, zIndex: 1},
  gutter: {paddingRight: 12, paddingLeft: 8, alignItems: 'flex-end', justifyContent: 'flex-start', flexShrink: 0,
    borderRightWidth: StyleSheet.hairlineWidth, borderColor: colors.hairline, marginRight: GUTTER_GAP},
  lineNumber: {fontFamily: mono, fontSize: 12, lineHeight: LINE_HEIGHT, color: colors.faint, fontVariant: ['tabular-nums']},
  lineNumberHighlighted: {color: colors.link, fontWeight: '600'},
  codeLine: {fontFamily: mono, fontSize: 13, lineHeight: LINE_HEIGHT, color: colors.text},
  codeLineWrap: {flex: 1, minWidth: 0},
  codeLineNoWrap: {flexShrink: 0, ...(web ? ({whiteSpace: 'pre'} as unknown as TextStyle) : {})},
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
