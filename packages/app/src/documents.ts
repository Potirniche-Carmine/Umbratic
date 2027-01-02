// What the file viewer works out about documents, without any view: which text files have a preview, a CSV's cells,
// and where a PDF's pages sit.

export type Preview = 'markdown' | 'html' | 'csv' | 'tsv' | 'svg';

/** The preview a text file has beside its source, by its name. */
export function previewKind(name: string): Preview | null {
  return /\.(?:md|mdx|markdown)$/i.test(name) ? 'markdown'
    : /\.html?$/i.test(name) ? 'html'
    : /\.csv$/i.test(name) ? 'csv'
    : /\.tsv$/i.test(name) ? 'tsv'
    : /\.svg$/i.test(name) ? 'svg' : null;
}

/** A CSV's or TSV's cells: quoted fields may hold the separator, line breaks and doubled quotes. A file separated by
 * semicolons, as some spreadsheets write, is told from its first line. */
export function parseDelimited(text: string, kind: 'csv' | 'tsv', mostRows = 2000, mostColumns = 60): {rows: string[][]; cut: boolean} {
  const source = text.startsWith('\ufeff') ? text.slice(1) : text;
  const first = source.slice(0, source.indexOf('\n') + 1 || source.length);
  const separator = kind === 'tsv' ? '\t' : !first.includes(',') && first.includes(';') ? ';' : ',';
  const rows: string[][] = [];
  let row: string[] = [];
  let cell = '';
  let quoted = false;
  let cut = false;
  const endCell = () => {
    const over = row.length >= mostColumns;
    if (!over) row.push(cell);
    cell = '';
    return over;
  };
  for (let i = 0; i < source.length; i++) {
    const c = source[i];
    if (quoted) {
      if (c !== '"') cell += c;
      else if (source[i + 1] === '"') { cell += '"'; i++; }
      else quoted = false;
    } else if (c === '"' && !cell) quoted = true;
    else if (c === separator) cut ||= endCell();
    else if (c === '\n') {
      cut ||= endCell();
      if (rows.push(row) >= mostRows) return {rows, cut: cut || i < source.length - 1};
      row = [];
    } else if (c !== '\r') cell += c;
  }
  if (cell || row.length) { cut ||= endCell(); rows.push(row); }
  return {rows, cut};
}

export type PageLayout = {tops: number[]; heights: number[]; total: number};

/** Where each page sits when all are drawn `width` wide, `gap` apart and `gap` from the edges. */
export function pageLayout(pages: {width: number; height: number}[], width: number, gap: number): PageLayout {
  const tops: number[] = [];
  const heights: number[] = [];
  let at = gap;
  for (const {width: w, height: h} of pages) {
    const height = Math.round(width * h / w);
    tops.push(at);
    heights.push(height);
    at += height + gap;
  }
  return {tops, heights, total: at};
}

/** The first and last page to draw: those in view and `beyond` more on each side. */
export function pagesInView(layout: PageLayout, top: number, height: number, beyond = 1): [number, number] {
  const {tops, heights} = layout;
  const end = tops.length - 1;
  let first = 0;
  while (first < end && (tops.at(first) ?? 0) + (heights.at(first) ?? 0) < top) first++;
  let last = first;
  while (last < end && (tops.at(last + 1) ?? 0) < top + height) last++;
  return [Math.max(0, first - beyond), Math.min(end, last + beyond)];
}

/** The pixel width to ask a page in: the screen's, in steps, so that a small resize draws nothing again. */
export function pagePixels(width: number, ratio: number): number {
  return Math.min(2400, Math.max(100, Math.ceil(width * ratio / 100) * 100));
}

export function svgDataUrl(svg: string): string {
  return `data:image/svg+xml;charset=utf-8,${encodeURIComponent(svg)}`;
}

/** Whether a file is a video by its name. The engine has the same list (`videos.rs`). */
export function isVideo(name: string): boolean {
  return /\.(?:mp4|m4v|mov|webm)$/i.test(name);
}

/** What a player is told a video is. A `.mov` holds what an `.mp4` does, and a browser turns its own type away. */
export function videoType(name: string): string {
  return /\.webm$/i.test(name) ? 'video/webm' : 'video/mp4';
}

/** Reads a video of `size` bytes a piece at a time, telling how much of it is here, from 0 to 1. Null once `stopped`. */
export async function videoParts(size: number, load: (offset: number) => Promise<string>, onProgress: (done: number) => void, stopped: () => boolean): Promise<string[] | null> {
  const parts: string[] = [];
  for (let at = 0; at < size;) {
    const part = await load(at);
    if (stopped()) return null;
    const bytes = part.length * 0.75 - (part.endsWith('==') ? 2 : part.endsWith('=') ? 1 : 0);
    if (!(bytes > 0)) throw new Error('This video could not be read.');
    parts.push(part);
    at += bytes;
    onProgress(Math.min(1, at / size));
  }
  return parts;
}

/** The bytes of a video in one piece: WebKit never starts one whose Blob is made of several. `videoPage`
 * does the same in its own script, as Hermes keeps no source of a function to hand over. */
export function joined(parts: string[]): Uint8Array<ArrayBuffer> {
  const pieces = parts.map(atob);
  const bytes = new Uint8Array(pieces.reduce((sum, piece) => sum + piece.length, 0));
  let at = 0;
  for (const piece of pieces) for (let i = 0; i < piece.length; i++) bytes[at++] = piece.charCodeAt(i);
  return bytes;
}

/** The page a native host plays a video in. It has no address to read a file from, so it holds the bytes itself. */
export function videoPage(parts: string[], type: string, ground: string, ink: string): string {
  return `<!doctype html><meta charset="utf-8"><style>html,body{margin:0;height:100%;background:${ground};overflow:hidden}
video{width:100%;height:100%;outline:none}p{height:100%;margin:0;display:grid;place-items:center;font:13.5px system-ui;color:${ink}}</style>
<video controls autoplay playsinline></video><script>
const video=document.querySelector('video');
video.onerror=()=>{const p=document.createElement('p');p.textContent=${JSON.stringify(UNPLAYABLE)};video.replaceWith(p)};
const pieces=${JSON.stringify(parts)}.map(part=>atob(part));
const bytes=new Uint8Array(pieces.reduce((sum,piece)=>sum+piece.length,0));
let at=0;for(const piece of pieces)for(let i=0;i<piece.length;i++)bytes[at++]=piece.charCodeAt(i);
video.src=URL.createObjectURL(new Blob([bytes],{type:${JSON.stringify(type)}}));
</script>`;
}

/** An agent's page whose videos and sounds play in WebKit, which plays none written into a page as a `data:` address:
 * each is handed over as a Blob once the page is read. */
export function withPlayableMedia(html: string): string {
  if (!/\bsrc\s*=\s*["']?data:(?:video|audio)\//i.test(html)) return html;
  return `${html}<script>
for(const media of document.querySelectorAll('video,audio')){
  let moved=false;
  for(const each of [media,...media.querySelectorAll('source')]){
    const [src,start]=(each.getAttribute('src')||'').split('#'),head=/^data:((?:video|audio)\\/[^,]*);base64,/i.exec(src);
    if(!head)continue;
    const text=atob(src.slice(head[0].length)),bytes=new Uint8Array(text.length);
    for(let i=0;i<text.length;i++)bytes[i]=text.charCodeAt(i);
    each.src=URL.createObjectURL(new Blob([bytes],{type:head[1]}))+(start?'#'+start:'');
    moved=true;
  }
  if(moved)media.load();
}
</script>`;
}

export const UNPLAYABLE = 'This video could not be played here.';
