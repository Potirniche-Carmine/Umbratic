import React, {useCallback, useEffect, useMemo, useRef, useState} from 'react';
import {Image, PixelRatio, ScrollView, StyleSheet, Text, View, type NativeScrollEvent, type NativeSyntheticEvent} from 'react-native';
import {brandColors} from './colors';
import {pageLayout, pagePixels, pagesInView, UNPLAYABLE, videoPage, videoParts, videoType} from './documents';
import {createHtmlBlobUrl, createVideoBlobUrl, noFocusRing, revokeBlobUrl, web, whyNoVideo} from './host';
import {Markdown} from './Markdown';
import {NativePage} from './NativePage';
import type {DocumentBlock, DocumentView, PageImage} from './protocol';
import {themed} from './theme';
import {Picture} from './Thumb';

type Size = {width: number; height: number};

const PAGE_GAP = 14;
const MOST_PAGE_WIDTH = 920;
/** Pages kept drawn per mounted viewer, so scrolling back does not draw them again. */
const KEPT_PAGES = 12;
/** Pages kept drawn across viewer mounts (bounded LRU), keyed by `${cacheKey}@${page}@${pixels}`. */
const SHARED_PDF_PAGES_MAX = 32;
const sharedPdfPages = new Map<string, PageImage>();

function getSharedPdfPage(key: string): PageImage | undefined {
  const hit = sharedPdfPages.get(key);
  if (!hit) return undefined;
  sharedPdfPages.delete(key);
  sharedPdfPages.set(key, hit);
  return hit;
}

function setSharedPdfPage(key: string, image: PageImage) {
  sharedPdfPages.delete(key);
  sharedPdfPages.set(key, image);
  if (sharedPdfPages.size > SHARED_PDF_PAGES_MAX) {
    const oldest = sharedPdfPages.keys().next().value;
    if (oldest !== undefined) sharedPdfPages.delete(oldest);
  }
}

/** A PDF's pages, each drawn by the engine only when it is near the view. */
export function PdfPages({view, size, load, cacheKey}: {
  view: DocumentView; size: Size; load: (page: number, width: number) => Promise<PageImage>; cacheKey?: string;
}) {
  const styles = useStyles();
  const pages = view.pages ?? [];
  const width = Math.max(120, Math.min(MOST_PAGE_WIDTH, size.width - 2 * PAGE_GAP));
  const pixels = pagePixels(width, PixelRatio.get() || 1);
  const layout = useMemo(() => pageLayout(view.pages ?? [], width, PAGE_GAP), [view, width]);
  const [top, setTop] = useState(0);
  const [first, last] = pagesInView(layout, top, size.height);
  const [, setDrawn] = useState(0);
  // Page number to its picture, or to why there is none, for the width asked.
  const images = useRef(new Map<number, {pixels: number; url?: string; error?: string}>());
  const asked = useRef(new Set<string>());
  const alive = useRef(true);
  useEffect(() => { alive.current = true; return () => { alive.current = false; }; }, []);

  useEffect(() => {
    for (let page = first; page <= last; page++) {
      const key = `${page}@${pixels}`;
      const sharedKey = cacheKey ? `${cacheKey}@${page}@${pixels}` : null;
      if (images.current.get(page)?.pixels === pixels || asked.current.has(key)) continue;
      if (sharedKey) {
        const cached = getSharedPdfPage(sharedKey);
        if (cached) {
          const kept = images.current;
          kept.delete(page);
          kept.set(page, {pixels, url: cached.url});
          for (const old of kept.keys()) {
            if (kept.size <= KEPT_PAGES) break;
            kept.delete(old);
          }
          setDrawn(n => n + 1);
          continue;
        }
      }
      asked.current.add(key);
      const keep = (result: {url?: string; error?: string}, raw?: PageImage) => {
        asked.current.delete(key);
        if (sharedKey && raw) setSharedPdfPage(sharedKey, raw);
        if (!alive.current) return;
        const kept = images.current;
        kept.delete(page);
        kept.set(page, {pixels, ...result});
        for (const old of kept.keys()) {
          if (kept.size <= KEPT_PAGES) break;
          kept.delete(old);
        }
        setDrawn(n => n + 1);
      };
      load(page, pixels).then(image => keep({url: image.url}, image), cause => keep({error: cause instanceof Error ? cause.message : String(cause)}));
    }
  }, [first, last, pixels, load, cacheKey]);

  const onScroll = useCallback((event: NativeSyntheticEvent<NativeScrollEvent>) => {
    const y = event.nativeEvent.contentOffset.y;
    setTop(prev => (Math.abs(y - prev) >= 40 ? y : prev));
  }, []);

  const more = (view.pageTotal ?? pages.length) - pages.length;
  return <ScrollView onScroll={onScroll} scrollEventThrottle={32} {...noFocusRing} style={styles.paper}>
    <View style={{height: layout.total}}>
      {pages.slice(first, last + 1).map((_, offset) => {
        const page = first + offset;
        const local = images.current.get(page);
        const url = local?.pixels === pixels
          ? local.url
          : (cacheKey ? getSharedPdfPage(`${cacheKey}@${page}@${pixels}`)?.url : undefined);
        const error = local?.pixels === pixels ? local.error : undefined;
        return <View key={page} style={[styles.page, {top: layout.tops[page], left: Math.max(PAGE_GAP, (size.width - width) / 2), width, height: layout.heights[page]}]}>
          {url ? <Image accessibilityLabel={`Page ${page + 1}`} source={{uri: url}} resizeMode="contain" style={{width, height: layout.heights[page]}} />
            : <Text selectable={false} style={styles.pageState}>{error ?? 'Loading…'}</Text>}
        </View>;
      })}
    </View>
    {more > 0 ? <Text selectable={false} style={styles.more}>{`${more} more pages`}</Text> : null}
  </ScrollView>;
}

/** A picture at its own size, or as large as the view lets it. */
export function PictureView({uri, size}: {uri: string; size: Size}) {
  const styles = useStyles();
  const bounds = useMemo(() => ({width: Math.max(80, size.width - 32), height: Math.max(80, size.height - 32)}), [size.width, size.height]);
  const [failed, setFailed] = useState(false);
  useEffect(() => setFailed(false), [uri]);
  return <View style={styles.centered}>
    {failed ? <Text selectable={false} style={styles.quiet}>This picture could not be shown.</Text>
      : <Picture uri={uri} bounds={bounds} onError={() => setFailed(true)} />}
  </View>;
}

/** How many of the rows and blocks to draw: more as the end comes near, so a long file opens at once. */
function useGrowing(of: unknown, step: number): [number, (event: NativeSyntheticEvent<NativeScrollEvent>) => void] {
  const [limit, setLimit] = useState(step);
  useEffect(() => setLimit(step), [of, step]);
  const onScroll = useCallback((event: NativeSyntheticEvent<NativeScrollEvent>) => {
    const {contentOffset, contentSize, layoutMeasurement} = event.nativeEvent;
    if (contentSize.height - contentOffset.y - layoutMeasurement.height < 600) setLimit(current => current + step);
  }, [step]);
  return [limit, onScroll];
}

const CELL_CHARACTER = 7.4;

/** Rows as a table, the first as its heading. Columns are as wide as their text up to a point, and the table scrolls
 * sideways when they do not fit. */
function Grid({rows, width, most}: {rows: string[][]; width: number; most: number}) {
  const styles = useStyles();
  const columns = useMemo(() => {
    const count = rows.reduce((max, row) => Math.max(max, row.length), 0);
    return Array.from({length: count}, (_, column) => {
      let longest = 3;
      for (let r = 0; r < rows.length && r < 200; r++) longest = Math.max(longest, rows[r][column]?.length ?? 0);
      return Math.round(Math.min(44, longest) * CELL_CHARACTER) + 22;
    });
  }, [rows]);
  const total = columns.reduce((sum, column) => sum + column, 0);
  // A narrow table is not stretched past twice its own width.
  const stretch = total < width ? Math.min(2, width / total) : 1;
  return <ScrollView horizontal {...noFocusRing} style={styles.gridScroll}>
    <View style={styles.grid}>
      {rows.slice(0, most).map((row, r) => <View key={r} style={[styles.gridRow, r === 0 && styles.gridHead]}>
        {columns.map((column, c) => <View key={c} style={[styles.gridCell, c > 0 && styles.gridCellRule, {width: Math.floor(column * stretch) - (stretch > 1 ? 1 : 0)}]}>
          <Text selectable {...noFocusRing} style={[styles.cellText, r === 0 && styles.cellHead]}>{row[c] ?? ''}</Text>
        </View>)}
      </View>)}
    </View>
  </ScrollView>;
}

/** A CSV or TSV file. */
export function TableView({rows, width}: {rows: string[][]; width: number}) {
  const styles = useStyles();
  const [most, onScroll] = useGrowing(rows, 150);
  return <ScrollView onScroll={onScroll} scrollEventThrottle={64} {...noFocusRing} style={styles.fill} contentContainerStyle={styles.tablePad}>
    <Grid rows={rows} width={width - 32} most={most} />
  </ScrollView>;
}

function Block({block, width, most, number}: {block: DocumentBlock; width: number; most: number; number: number}) {
  const styles = useStyles();
  if (block.kind === 'table') return block.rows ? <View style={styles.blockGap}><Grid rows={block.rows} width={width} most={most} /></View> : null;
  if (block.kind === 'image') return block.url ? <View style={[styles.blockGap, styles.picture]}><Picture uri={block.url} bounds={{width, height: 360}} /></View> : null;
  if (block.kind === 'item') {
    return <View style={[styles.item, {paddingLeft: (block.level ?? 0) * 18}]}>
      <Text selectable={false} style={styles.bullet}>•</Text>
      <Text selectable {...noFocusRing} style={[styles.text, styles.itemText]}>{block.text}</Text>
    </View>;
  }
  const heading = block.kind === 'heading';
  return <Text selectable {...noFocusRing} style={[styles.text, heading ? [styles.heading, {fontSize: Math.max(14.5, 23 - 3 * (block.level ?? 1))}, number > 0 && styles.headingAfter] : null]}>{block.text}</Text>;
}

/** An Office file read without LibreOffice: its slides, sheets or text, in order. */
export function SectionsView({view, width}: {view: DocumentView; width: number}) {
  const styles = useStyles();
  const [most, onScroll] = useGrowing(view, 200);
  const slides = view.kind === 'slides';
  const column = view.kind === 'sheets' ? width - 32 : Math.min(760, width - 32);
  const inner = slides ? column - 42 : column;
  // Each block and each table row counts once against what is drawn so far.
  let left = most;
  const sections = view.sections ?? [];
  const drawn: React.ReactNode[] = [];
  for (let s = 0; s < sections.length && left > 0; s++) {
    const section = sections[s];
    const blocks: React.ReactNode[] = [];
    for (let b = 0; b < section.blocks.length && left > 0; b++) {
      const block = section.blocks[b];
      const rows = block.rows?.length ?? 0;
      blocks.push(<Block key={b} block={block} width={inner} most={Math.max(1, left)} number={b} />);
      left -= Math.max(1, rows);
    }
    left -= 1;
    drawn.push(<View key={s} style={[{width: column}, slides ? styles.slide : styles.section]}>
      {slides ? <Text selectable={false} style={styles.slideNumber}>{s + 1}</Text> : null}
      {section.title ? <Text selectable {...noFocusRing} style={slides ? styles.slideTitle : styles.sheetTitle}>{section.title}</Text> : null}
      {blocks}
    </View>);
  }
  const empty = !sections.some(section => section.title || section.blocks.length);
  return <ScrollView onScroll={onScroll} scrollEventThrottle={64} {...noFocusRing} style={styles.fill} contentContainerStyle={styles.sectionsPad}>
    {empty ? <Text selectable={false} style={styles.quiet}>Nothing to show.</Text> : drawn}
  </ScrollView>;
}

export function MarkdownPreview({body, onOpenFile}: {body: string; onOpenFile?: (path: string) => void}) {
  const styles = useStyles();
  return <ScrollView {...noFocusRing} style={styles.fill} contentContainerStyle={styles.sectionsPad}>
    <View style={styles.markdown}><Markdown body={body} onFilePress={onOpenFile} /></View>
  </ScrollView>;
}

/** Whether this host can draw an HTML file as a page: a browser, and the app on Linux, the Mac and Windows. */
export const canShowPage = web || NativePage !== null;

/**
 * An HTML file as a page, with its scripts. The file is an agent's, so it gets no origin of its own.
 *
 * On the Mac it is WebKit's, on Windows Edge's. In a browser it is a frame: never `allow-same-origin`, and no referrer. It is a `data:`
 * address rather than `srcdoc`, because a `srcdoc` frame takes this page's address, with the key in its fragment, as its
 * base, where its script could read it. In the Linux app its script can reach the app's message handler, which takes
 * nothing without that key (`apps/linux/src/window.rs`).
 */
export function HtmlPreview({html, title}: {html: string; title: string}) {
  const styles = useStyles();
  const blobUrl = useMemo(() => (web ? createHtmlBlobUrl(html) : null), [html]);
  useEffect(() => () => {
    if (blobUrl) revokeBlobUrl(blobUrl);
  }, [blobUrl]);
  // Fall back to data: URI only when Blob URLs are unavailable; `sandbox` omits `allow-same-origin` so the frame gets an opaque origin.
  const src = useMemo(() => (web ? (blobUrl ?? `data:text/html;charset=utf-8,${encodeURIComponent(html)}`) : ''), [blobUrl, html]);
  if (NativePage) return <NativePage html={html} accessibilityLabel={title} style={styles.fill} />;
  return React.createElement('iframe', {
    title,
    sandbox: 'allow-scripts',
    referrerPolicy: 'no-referrer',
    src,
    style: {flex: 1, width: '100%', height: '100%', border: 0, background: brandColors.paper},
  });
}

/** A video with the host's own controls, playing once all of it is here. */
export function VideoView({name, size, load}: {name: string; size: number; load: (offset: number) => Promise<string>}) {
  const styles = useStyles();
  const [done, setDone] = useState(0);
  const [source, setSource] = useState<string | null>(null);
  const [error, setError] = useState<string | null>(null);
  useEffect(() => {
    let gone = false;
    let url: string | null = null;
    const why = web ? whyNoVideo(videoType(name)) : null;
    if (why) { setError(why); return; }
    videoParts(size, load, setDone, () => gone).then(parts => {
      if (!parts) return;
      if (web) setSource(url = createVideoBlobUrl(parts, videoType(name)));
      else if (NativePage) setSource(videoPage(parts, videoType(name), brandColors.videoGround, brandColors.playMark));
      else setError(UNPLAYABLE);
    }).catch(cause => { if (!gone) setError(cause instanceof Error ? cause.message : String(cause)); });
    return () => { gone = true; if (url) revokeBlobUrl(url); };
  }, [name, size, load]);
  if (error || !source) return <View style={[styles.centered, styles.stage]}><Text selectable={false} style={styles.stageText}>{error ?? `Loading… ${Math.round(done * 100)}%`}</Text></View>;
  if (NativePage) return <NativePage html={source} accessibilityLabel={name} style={[styles.fill, styles.stage]} />;
  return React.createElement('video', {
    src: source, controls: true, autoPlay: true, playsInline: true, 'aria-label': name, onError: () => setError(UNPLAYABLE),
    style: {flex: 1, minHeight: 0, width: '100%', height: '100%', outline: 'none', background: brandColors.videoGround},
  });
}

const useStyles = themed(colors => StyleSheet.create({
  fill: {flex: 1, minWidth: 0},
  paper: {flex: 1, minWidth: 0, backgroundColor: colors.panel},
  page: {position: 'absolute', backgroundColor: brandColors.paper, borderWidth: StyleSheet.hairlineWidth, borderColor: colors.inputBorder,
    alignItems: 'center', justifyContent: 'center', overflow: 'hidden'},
  pageState: {fontSize: 13, color: brandColors.paperInk},
  more: {fontSize: 12, color: colors.muted, textAlign: 'center', paddingBottom: PAGE_GAP},
  centered: {flex: 1, alignItems: 'center', justifyContent: 'center', padding: 16},
  stage: {backgroundColor: brandColors.videoGround},
  stageText: {fontSize: 13.5, color: brandColors.playMark, textAlign: 'center', fontVariant: ['tabular-nums']},
  quiet: {fontSize: 13.5, color: colors.muted, textAlign: 'center'},
  sectionsPad: {padding: 16, alignItems: 'center', gap: 14},
  tablePad: {padding: 16},
  section: {gap: 6},
  slide: {gap: 6, borderWidth: StyleSheet.hairlineWidth, borderColor: colors.inputBorder, borderRadius: 10, padding: 20, minHeight: 180, backgroundColor: colors.panel},
  slideNumber: {position: 'absolute', right: 12, bottom: 8, fontSize: 11.5, color: colors.faint},
  slideTitle: {fontSize: 19, lineHeight: 25, fontWeight: '600', color: colors.text, marginBottom: 4},
  sheetTitle: {fontSize: 13, fontWeight: '600', color: colors.secondary},
  text: {fontSize: 14, lineHeight: 21, color: colors.text},
  heading: {fontWeight: '600', lineHeight: 27},
  headingAfter: {marginTop: 10},
  item: {flexDirection: 'row', alignItems: 'flex-start', gap: 8},
  bullet: {fontSize: 14, lineHeight: 21, color: colors.secondary},
  itemText: {flex: 1, minWidth: 0},
  blockGap: {marginVertical: 4},
  picture: {alignItems: 'flex-start'},
  gridScroll: {flexGrow: 0},
  grid: {borderWidth: StyleSheet.hairlineWidth, borderColor: colors.inputBorder, borderRadius: 8, overflow: 'hidden', backgroundColor: colors.bg},
  gridRow: {flexDirection: 'row', borderTopWidth: StyleSheet.hairlineWidth, borderTopColor: colors.hairline},
  gridHead: {backgroundColor: colors.code, borderTopWidth: 0},
  gridCell: {paddingHorizontal: 10, paddingVertical: 5},
  gridCellRule: {borderLeftWidth: StyleSheet.hairlineWidth, borderLeftColor: colors.hairline},
  cellText: {fontSize: 12.5, lineHeight: 18, color: colors.text, fontVariant: ['tabular-nums']},
  cellHead: {fontWeight: '600'},
  markdown: {width: '100%', maxWidth: 760},
}));
