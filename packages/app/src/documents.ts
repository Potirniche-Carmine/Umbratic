// What the file viewer works out about documents, without any view: which text files have a preview, a CSV's cells,
// and where a PDF's pages sit.

export type Preview = 'markdown' | 'html' | 'csv' | 'tsv' | 'svg';

/** The preview a text file has beside its source, by its name. */
export function previewKind(name: string): Preview | null {
  const extension = /\.([a-z]+)$/i.exec(name)?.[1].toLowerCase();
  if (extension === 'md' || extension === 'mdx' || extension === 'markdown') return 'markdown';
  if (extension === 'html' || extension === 'htm') return 'html';
  if (extension === 'csv' || extension === 'tsv' || extension === 'svg') return extension;
  return null;
}

/** A CSV's or TSV's cells: quoted fields may hold the separator, line breaks and doubled quotes. A file separated by
 * semicolons, as some spreadsheets write, is told from its first line. */
export function parseDelimited(text: string, kind: 'csv' | 'tsv', mostRows = 2000, mostColumns = 60): {rows: string[][]; cut: boolean} {
  const source = text.charCodeAt(0) === 0xfeff ? text.slice(1) : text;
  const first = source.slice(0, source.indexOf('\n') + 1 || source.length);
  const separator = kind === 'tsv' ? '\t' : !first.includes(',') && first.includes(';') ? ';' : ',';
  const rows: string[][] = [];
  let row: string[] = [];
  let cell = '';
  let quoted = false;
  let cut = false;
  const endCell = () => { if (row.length < mostColumns) row.push(cell); else cut = true; cell = ''; };
  for (let i = 0; i < source.length; i++) {
    const c = source[i];
    if (quoted) {
      if (c !== '"') cell += c;
      else if (source[i + 1] === '"') { cell += '"'; i++; }
      else quoted = false;
    } else if (c === '"' && !cell) quoted = true;
    else if (c === separator) endCell();
    else if (c === '\n') {
      endCell();
      rows.push(row);
      row = [];
      if (rows.length >= mostRows) return {rows, cut: cut || i < source.length - 1};
    } else if (c !== '\r') cell += c;
  }
  if (cell || row.length) { endCell(); rows.push(row); }
  return {rows, cut};
}

export type PageLayout = {tops: number[]; heights: number[]; total: number};

/** Where each page sits when all are drawn `width` wide, `gap` apart and `gap` from the edges. */
export function pageLayout(pages: {width: number; height: number}[], width: number, gap: number): PageLayout {
  const tops: number[] = [];
  const heights: number[] = [];
  let at = gap;
  for (const page of pages) {
    const height = Math.round(width * page.height / page.width);
    tops.push(at);
    heights.push(height);
    at += height + gap;
  }
  return {tops, heights, total: at};
}

/** The first and last page to draw: those in view and `beyond` more on each side. */
export function pagesInView(layout: PageLayout, top: number, height: number, beyond = 1): [number, number] {
  const count = layout.tops.length;
  let first = 0;
  while (first < count - 1 && layout.tops[first] + layout.heights[first] < top) first++;
  let last = first;
  while (last < count - 1 && layout.tops[last + 1] < top + height) last++;
  return [Math.max(0, first - beyond), Math.min(count - 1, last + beyond)];
}

/** The pixel width to ask a page in: the screen's, in steps, so that a small resize draws nothing again. */
export function pagePixels(width: number, ratio: number): number {
  return Math.min(2400, Math.max(100, Math.ceil(width * ratio / 100) * 100));
}

export function svgDataUrl(svg: string): string {
  return `data:image/svg+xml;charset=utf-8,${encodeURIComponent(svg)}`;
}
