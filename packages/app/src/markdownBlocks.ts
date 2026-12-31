/**
 * The blocks and inlines of the Markdown agents write in chat: paragraphs, headings, fenced code, lists (nested, with
 * task boxes), quotes, rules, pipe tables, and inline spans. Pure TypeScript so tests load it without React Native.
 */
import type {MessageImage} from './protocol';
import {linkAddress} from './syntax';

export {parseInlines, userHandle, type InlineNode, type InlineStyle} from './markdownInlines';

export type Align = 'left' | 'center' | 'right' | null;
/** `task` is set only on a `[ ]` / `[x]` item: false while open, true when done. */
export type ListItem = {marker: string; text: string; depth: number; task?: boolean};
/** Pictures a reply shows, where it shows them: each is a picture the engine kept for the message. */
export type PicturesBlock = {type: 'pictures'; pictures: {image: MessageImage; label: string}[]};
export type Block =
  | {type: 'paragraph'; text: string}
  | {type: 'heading'; text: string; level: number}
  | {type: 'code'; text: string; lang?: string}
  | {type: 'list'; ordered: boolean; items: ListItem[]}
  | {type: 'quote'; text: string}
  | {type: 'rule'}
  | {type: 'table'; align: Align[]; header: string[]; rows: string[][]}
  | PicturesBlock;

export type TableBlock = Extract<Block, {type: 'table'}>;
export type ProseBlock = Exclude<Block, {type: 'code'} | TableBlock | PicturesBlock>;
export type MarkdownSection =
  | {type: 'prose'; blocks: ProseBlock[]}
  | {type: 'list'; items: ListItem[]}
  | {type: 'code'; text: string; lang?: string}
  | PicturesBlock
  | {type: 'table'; table: TableBlock; weight: number[]; word: number[]};

const DETAILS = /^(?:<details(?:\s[^>]*)?>)?\s*(?:<summary>(.*?)<\/summary>)?\s*(?:<\/details>)?$/i;
const DELIMITER_CELL = /^:?-+:?$/;
const MAX_DEPTH = 5;
// A word of letters and digits, which a line breaks only when it is longer than the line; or one character with its marks.
const CODE_RUN = /(?:(?![\p{sc=Han}\p{sc=Hiragana}\p{sc=Katakana}])[\p{L}\p{M}\p{N}])+|[^]\p{M}*(?:\u200d[^]\p{M}*)*/gu;
const RUNNABLE_LANGS = new Set(['bash', 'sh', 'shell', 'zsh', 'console', 'terminal', 'powershell', 'ps1', 'pwsh', 'cmd', 'bat']);
const SHOWN = /(!\[[^\]]*|\[[^[\]]*)\]\((<[^>]*>[^)]*|[^)]*)\)/g;

/** A table row's cells: the pipes at its ends are optional, and `\|` is a pipe inside a cell. */
export function tableCells(line: string): string[] {
  let s = line.trim();
  if (s.startsWith('|')) s = s.slice(1);
  if (s.endsWith('|') && !s.endsWith('\\|')) s = s.slice(0, -1);
  const cells: string[] = [];
  let cell = '';
  for (let i = 0; i < s.length; i++) {
    const c = s.slice(i, i + 1);
    if (c === '\\' && s.slice(i + 1, i + 2) === '|') {
      cell += '|';
      i++;
    } else if (c === '|') {
      cells.push(cell.trim());
      cell = '';
    } else cell += c;
  }
  cells.push(cell.trim());
  return cells;
}

/**
 * How wide each column of a table may grow against the others, from the longest text in it (without a link's address),
 * kept between a floor and a ceiling so a short column stays compact and a long one does not starve the rest. `word`
 * is the longest word of each column, in letters, so a column is never squeezed narrower than it.
 */
export function columnWeights(table: {header: string[]; rows: string[][]}): {weight: number[]; word: number[]} {
  const weight: number[] = [];
  const word: number[] = [];
  for (const row of [table.header, ...table.rows]) {
    for (const [col, cell] of row.entries()) {
      const visible = cell.includes('](') ? cell.replace(/\]\([^)]*\)/g, ']') : cell;
      weight[col] = Math.max(weight[col] ?? 0, visible.length);
      word[col] = Math.max(word[col] ?? 0, ...visible.split(/[ \t]+/).map(w => w.length));
    }
  }
  return {weight: weight.map(w => Math.min(Math.max(w, 4), 36)), word};
}

/**
 * Inline code cut where a line can break inside it, after a `/`, a `-`, a space and the like. On the Mac a ground that
 * runs on past the end of a line is filled to the edge of the text, so each run gets its own and ends where its letters do.
 */
export function codeRuns(code: string): string[] {
  return code.match(CODE_RUN) ?? [];
}

/** A `#rrggbb` or `#rrggbbaa` colour laid over an opaque ground, as the opaque colour it looks. */
export function opaqueOver(color: string, ground: string): string {
  if (!/^#[0-9a-f]{6}(?:[0-9a-f]{2})?$/i.test(color) || !/^#[0-9a-f]{6}$/i.test(ground)) return color;
  const alpha = color.length === 9 ? Number.parseInt(color.slice(7), 16) / 255 : 1;
  let out = '#';
  for (let i = 1; i < 7; i += 2) {
    const c = Number.parseInt(color.slice(i, i + 2), 16);
    const g = Number.parseInt(ground.slice(i, i + 2), 16);
    out += Math.round(c * alpha + g * (1 - alpha)).toString(16).padStart(2, '0');
  }
  return out;
}

type ParseState = {blocks: Block[]; para: string | null; prevBlank: boolean; indents: number[]};

function flushPara(st: ParseState) {
  if (st.para === null) return;
  st.blocks.push({type: 'paragraph', text: st.para});
  st.para = null;
}

function readFence(lines: string[], start: number, fence: string, info: string): {block: Block; next: number} {
  const ch = fence.slice(0, 1);
  const lang = /^[\w.+-]+/.exec(info.trim())?.[0];
  const closeRe = new RegExp(`^[ \\t]*${ch}{${fence.length},}[ \\t]*$`);
  const body: string[] = [];
  let i = start + 1;
  while (i < lines.length && !closeRe.test(lines[i] ?? '')) {
    body.push(lines[i] ?? '');
    i++;
  }
  return {block: {type: 'code', text: body.join('\n'), lang}, next: i < lines.length ? i + 1 : i};
}

function readTable(lines: string[], start: number): {block: Block; next: number} | null {
  const first = lines.at(start) ?? '';
  const under = lines.at(start + 1);
  if (under === undefined || !first.includes('|') || !under.includes('|') || !under.includes('-')) return null;
  const header = tableCells(first);
  const delim = tableCells(under);
  if (delim.length !== header.length || !delim.every(cell => DELIMITER_CELL.test(cell))) return null;
  const align: Align[] = delim.map(cell => {
    const l = cell.startsWith(':');
    const r = cell.endsWith(':');
    if (l && r) return 'center';
    if (r) return 'right';
    return l ? 'left' : null;
  });
  const rows: string[][] = [];
  let i = start + 2;
  while (i < lines.length) {
    const line = lines[i] ?? '';
    if (!line.trim() || !line.includes('|')) break;
    const cells = tableCells(line);
    while (cells.length < header.length) cells.push('');
    cells.length = header.length;
    rows.push(cells);
    i++;
  }
  return {block: {type: 'table', align, header, rows}, next: i};
}

function openList(st: ParseState, ordered: boolean, width: number): Extract<Block, {type: 'list'}> {
  const last = st.blocks.at(-1);
  if (last?.type === 'list' && (width >= (st.indents.at(0) ?? 0) + 2 || last.ordered === ordered)) {
    while (st.indents.length > 1 && (st.indents.at(-1) ?? 0) > width) st.indents.pop();
    if (width >= (st.indents.at(-1) ?? 0) + 2 && st.indents.length <= MAX_DEPTH) st.indents.push(width);
    return last;
  }
  const list: Extract<Block, {type: 'list'}> = {type: 'list', ordered, items: []};
  st.blocks.push(list);
  st.indents = [width];
  return list;
}

function parseListLine(line: string, st: ParseState): boolean {
  const m = /^([ \t]*)(?:([-*+])|(\d{1,9})[.)])[ \t]+(.*)$/.exec(line);
  if (!m) return false;
  const [, lead = '', bullet = '', num = '', rest = ''] = m;
  let width = 0;
  for (const ch of lead) width = ch === '\t' ? width + 4 - (width % 4) : width + 1;
  const raw = rest.trimStart();
  const taskMatch = /^\[([ xX])\](?:[ \t]+|$)(.*)$/.exec(raw);
  const [, box = '', afterBox = raw] = taskMatch ?? [];
  flushPara(st);
  const list = openList(st, Boolean(num), width);
  const entry: ListItem = {marker: bullet ? '•' : `${num}.`, text: afterBox, depth: st.indents.length - 1};
  if (taskMatch) entry.task = box !== ' ';
  list.items.push(entry);
  return true;
}

function parseHeadingOrQuote(line: string, st: ParseState): boolean {
  const heading = /^[ \t]{0,3}(#{1,6})[ \t]+(.*)$/.exec(line);
  if (heading) {
    const [, hashes = '#', text = ''] = heading;
    flushPara(st);
    st.blocks.push({type: 'heading', text: text.trim().replace(/[ \t]*#+[ \t]*$/, '').trim(), level: hashes.length});
    return true;
  }
  const trimmed = line.trim();
  if (/^<\/?(?:details|summary)\b/i.test(trimmed)) {
    const fold = DETAILS.exec(trimmed);
    if (fold) {
      const [, rawSummary = ''] = fold;
      flushPara(st);
      const summary = rawSummary.trim();
      if (summary) st.blocks.push({type: 'heading', text: summary, level: 4});
      return true;
    }
  }
  const quote = /^[ \t]{0,3}(?:>[ \t]?)+(.*)$/.exec(line);
  if (!quote) return false;
  const [, rawBody = ''] = quote;
  flushPara(st);
  const body = rawBody.trimEnd();
  const last = st.blocks.at(-1);
  if (last?.type === 'quote' && !st.prevBlank) last.text += `\n${body}`;
  else st.blocks.push({type: 'quote', text: body});
  return true;
}

function parseRuleOrList(line: string, st: ParseState): boolean {
  const rule = /^[ \t]{0,3}([-*_=])(?:[ \t]*\1){2,}[ \t]*$/.exec(line);
  if (rule) {
    const [, ch = '-'] = rule;
    if (st.para !== null && !/[ \t]/.test(line.trim()) && (ch === '-' || ch === '=')) {
      st.blocks.push({type: 'heading', text: st.para.replace(/\n/g, ' '), level: ch === '=' ? 1 : 2});
      st.para = null;
      return true;
    }
    if (ch !== '=') {
      flushPara(st);
      st.blocks.push({type: 'rule'});
      return true;
    }
  }
  return parseListLine(line, st);
}

function matchFenceOpen(line: string): [string, string] | null {
  const m = /^[ \t]*(`{3,}|~{3,})(.*)$/.exec(line);
  if (!m) return null;
  const [, mark = '', info = ''] = m;
  return mark && !(mark.startsWith('`') && info.includes('`')) ? [mark, info] : null;
}

export function parseBlocks(source: string): Block[] {
  const lines = (source.includes('\r') ? source.replace(/\r\n?/g, '\n') : source).split('\n');
  const st: ParseState = {blocks: [], para: null, prevBlank: true, indents: []};
  for (let i = 0; i < lines.length; i++) {
    const line = lines[i] ?? '';
    if (!line.trim()) {
      flushPara(st);
      st.prevBlank = true;
      continue;
    }
    const fence = matchFenceOpen(line);
    if (fence) {
      flushPara(st);
      const res = readFence(lines, i, fence[0], fence[1]);
      st.blocks.push(res.block);
      st.prevBlank = false;
      i = res.next - 1;
      continue;
    }
    const table = readTable(lines, i);
    if (table) {
      flushPara(st);
      st.blocks.push(table.block);
      st.prevBlank = false;
      i = table.next - 1;
      continue;
    }
    if (!parseHeadingOrQuote(line, st) && !parseRuleOrList(line, st)) {
      const last = st.blocks.at(-1);
      const item = st.para === null && /^[ \t]+/.test(line) && last?.type === 'list' && !st.prevBlank ? last.items.at(-1) : undefined;
      if (item) item.text += ` ${line.trim()}`;
      else st.para = st.para === null ? line : `${st.para}\n${line}`;
    }
    st.prevBlank = false;
  }
  flushPara(st);
  return st.blocks;
}

/** Whether a fenced code block with `lang` (or none) can be run as a shell command. */
export function isRunnableLang(lang?: string): boolean {
  const key = lang?.trim().toLowerCase();
  return !key || RUNNABLE_LANGS.has(key);
}

/** The command text to run for a code block. For `console`, strips a leading `$ ` prompt from lines. */
export function prepareShellCommand(text: string, lang?: string): string {
  if (lang?.trim().toLowerCase() !== 'console') return text;
  return text.split('\n').map(line => line.replace(/^\s*\$\s/, '')).join('\n');
}

function splitPictureParts(text: string, bySource: Map<string, MessageImage>, placed: Set<string>): (string | PicturesBlock)[] {
  const out: (string | PicturesBlock)[] = [];
  const linked: PicturesBlock = {type: 'pictures', pictures: []};
  let at = 0;
  for (const match of text.matchAll(SHOWN)) {
    const [, head = '', raw = ''] = match;
    // A link draws as its text; an image that is not drawn (`placePictures`), as its description, linked to the picture.
    const image = bySource.get(linkAddress(raw));
    if (!image?.source) continue;
    if (head.startsWith('[')) {
      if (image.video && !placed.has(image.source)) {
        placed.add(image.source);
        linked.pictures.push({image, label: head.slice(1).trim()});
      }
      continue;
    }
    const words = text.slice(at, match.index).trim();
    const pic = {image, label: head.slice(2).trim()};
    const last = out.at(-1);
    if (!words && last && typeof last !== 'string') last.pictures.push(pic);
    else {
      if (words) out.push(words);
      out.push({type: 'pictures', pictures: [pic]});
    }
    placed.add(image.source);
    at = match.index + match[0].length;
  }
  const rest = at ? text.slice(at).trim() : text;
  if (rest) out.push(rest);
  if (linked.pictures.length) out.push(linked);
  return out;
}

function placeListPictures(block: Extract<Block, {type: 'list'}>, bySource: Map<string, MessageImage>, placed: Set<string>): Block[] {
  const out: Block[] = [];
  let items: ListItem[] = [];
  for (const item of block.items) {
    const parts = splitPictureParts(item.text, bySource, placed);
    const first = parts.at(0);
    const startsWithPicture = first !== undefined && typeof first !== 'string';
    if (!startsWithPicture) items.push({...item, text: first ?? ''});
    for (const part of startsWithPicture ? parts : parts.slice(1)) {
      if (typeof part === 'string') {
        items.push({...item, marker: '', task: undefined, text: part});
        continue;
      }
      if (items.length) out.push({...block, items});
      items = [];
      out.push(part);
    }
  }
  if (items.length) out.push({...block, items});
  return out;
}

/**
 * Puts the pictures a reply shows among its blocks: a paragraph or a list is split where its text names one, and one
 * named where nothing can be drawn between the words (a table, a quote, a heading) comes last. A video that is linked
 * to, `[film.mp4](address)`, keeps its link in the words and is shown after them.
 */
export function placePictures(blocks: Block[], images: MessageImage[]): Block[] {
  const bySource = new Map(images.flatMap(image => (image.source ? [[image.source, image] as const] : [])));
  if (!bySource.size) return blocks;
  const placed = new Set<string>();
  const out: Block[] = [];
  for (const block of blocks) {
    if (block.type === 'paragraph') {
      for (const part of splitPictureParts(block.text, bySource, placed)) out.push(typeof part === 'string' ? {type: 'paragraph', text: part} : part);
    } else if (block.type === 'list') out.push(...placeListPictures(block, bySource, placed));
    else out.push(block);
  }
  const left = [...bySource.values()].filter(image => image.source && !placed.has(image.source));
  if (left.length) out.push({type: 'pictures', pictures: left.map(image => ({image, label: ''}))});
  return out;
}

/**
 * Splits a streaming Markdown document into a stable prefix of completed top-level blocks and a growing tail.
 * Only breaks after a blank line outside an open fenced code block and not immediately after a list item or pipe table,
 * so appending text to the tail never changes how the prefix parses.
 */
export function splitStablePrefix(source: string): {stable: string; tail: string} {
  let pos = 0;
  let lastSafe = 0;
  let fenceMark: string | null = null;
  let prevKind: 'blank' | 'other' | 'list' | 'table' = 'blank';
  while (pos < source.length) {
    const nl = source.indexOf('\n', pos);
    const end = nl >= 0 ? nl : source.length;
    const line = source.slice(pos, end).replace(/\r$/, '');
    const trimmed = line.trim();
    if (fenceMark) {
      if (trimmed.startsWith(fenceMark) && new RegExp(`^${fenceMark.slice(0, 1)}{${fenceMark.length},}$`).test(trimmed)) {
        fenceMark = null;
        prevKind = 'other';
      }
    } else if (!trimmed) {
      if (nl >= 0 && prevKind === 'other') lastSafe = nl + 1;
      prevKind = 'blank';
    } else {
      const fence = matchFenceOpen(line);
      if (fence) {
        fenceMark = fence[0];
        prevKind = 'other';
      } else if (/^[ \t]*(?:[-*+]|\d{1,9}[.)])[ \t]+/.test(line) || (prevKind === 'list' && /^[ \t]+/.test(line))) prevKind = 'list';
      else prevKind = line.includes('|') ? 'table' : 'other';
    }
    pos = end + 1;
  }
  return {stable: source.slice(0, lastSafe), tail: source.slice(lastSafe)};
}

/**
 * Groups contiguous prose blocks so native text selection spans across paragraphs, headings, and quotes in one drag.
 * When `mergeLists` is true (iOS), list blocks join the same prose section so a single read-only `UITextView` covers
 * multi-paragraph messages with lists seamlessly.
 */
export function groupMarkdownSections(blocks: Block[], mergeLists = false): MarkdownSection[] {
  const sections: MarkdownSection[] = [];
  for (const block of blocks) {
    if (block.type === 'code') sections.push({type: 'code', text: block.text, lang: block.lang});
    else if (block.type === 'table') sections.push({type: 'table', table: block, ...columnWeights(block)});
    else if (block.type === 'list' && !mergeLists) sections.push({type: 'list', items: block.items});
    else if (block.type === 'pictures') {
      const last = sections.at(-1);
      if (last?.type === 'pictures') last.pictures.push(...block.pictures);
      else sections.push({type: 'pictures', pictures: [...block.pictures]});
    } else {
      const last = sections.at(-1);
      if (last?.type === 'prose') last.blocks.push(block);
      else sections.push({type: 'prose', blocks: [block]});
    }
  }
  return sections;
}
