/**
 * The blocks of the Markdown agents write in chat: paragraphs, headings, fenced code, lists (nested, with task boxes),
 * quotes, rules and pipe tables. Pure, so the interface's tests load it without React Native, and hand-rolled line by
 * line because a long reply is parsed again each time it grows while streaming.
 */
export type Align = 'left' | 'center' | 'right' | null;
/** `task` is set only on a `[ ]` / `[x]` item: false while open, true when done. */
export type ListItem = {marker: string; text: string; depth: number; task?: boolean};
export type Block =
  | {type: 'paragraph'; text: string}
  | {type: 'heading'; text: string; level: number}
  | {type: 'code'; text: string; lang?: string}
  | {type: 'list'; ordered: boolean; items: ListItem[]}
  | {type: 'quote'; text: string}
  | {type: 'rule'}
  | {type: 'table'; align: Align[]; header: string[]; rows: string[][]};

const DETAILS = /^(?:<details(?:\s[^>]*)?>)?\s*(?:<summary>(.*?)<\/summary>)?\s*(?:<\/details>)?$/i;
const DELIMITER_CELL = /^:?-+:?$/;
const MAX_DEPTH = 5;

const isSpace = (c: number) => c === 32 || c === 9;

/** A table row's cells: the pipes at its ends are optional, and `\|` is a pipe inside a cell. */
export function tableCells(line: string): string[] {
  let s = line.trim();
  if (s.charCodeAt(0) === 124) s = s.slice(1);
  if (s.endsWith('|') && !s.endsWith('\\|')) s = s.slice(0, -1);
  const cells: string[] = [];
  let cell = '';
  for (let i = 0; i < s.length; i++) {
    const c = s[i];
    if (c === '\\' && s[i + 1] === '|') { cell += '|'; i++; } else if (c === '|') { cells.push(cell.trim()); cell = ''; } else cell += c;
  }
  cells.push(cell.trim());
  return cells;
}

/** The alignments a table's delimiter row sets, or null when the line is not one (or has not `columns` cells). */
function delimiterRow(line: string, columns: number): Align[] | null {
  const cells = tableCells(line);
  if (cells.length !== columns) return null;
  const align: Align[] = [];
  for (const cell of cells) {
    if (!DELIMITER_CELL.test(cell)) return null;
    const left = cell.charCodeAt(0) === 58;
    const right = cell.charCodeAt(cell.length - 1) === 58;
    align.push(left && right ? 'center' : right ? 'right' : left ? 'left' : null);
  }
  return align;
}

/**
 * How wide each column of a table may grow against the others, from the longest text in it (without a link's address),
 * kept between a floor and a ceiling so a short column stays compact and a long one does not starve the rest. `word`
 * is the longest word of each column, in letters, so a column is never squeezed narrower than it.
 */
export function columnWeights(table: {header: string[]; rows: string[][]}): {weight: number[]; word: number[]} {
  const weight: number[] = [];
  const word: number[] = [];
  const measure = (cell: string, column: number) => {
    const visible = cell.indexOf('](') >= 0 ? cell.replace(/\]\([^)]*\)/g, ']') : cell;
    weight[column] = Math.max(weight[column] ?? 0, visible.length);
    let run = 0;
    for (let i = 0; i <= visible.length; i++) {
      const c = visible.charCodeAt(i);
      if (i === visible.length || c === 32 || c === 9) { if (run > (word[column] ?? 0)) word[column] = run; run = 0; } else run++;
    }
    word[column] = word[column] ?? 0;
  };
  table.header.forEach(measure);
  for (const row of table.rows) row.forEach(measure);
  return {weight: weight.map(w => Math.min(Math.max(w, 4), 36)), word};
}

// A word of letters and digits, which a line breaks only when it is longer than the line; or one character with its marks.
const CODE_RUN = /(?:(?![\p{sc=Han}\p{sc=Hiragana}\p{sc=Katakana}])[\p{L}\p{M}\p{N}])+|[^]\p{M}*(?:‍[^]\p{M}*)*/gu;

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
  const alpha = color.length === 9 ? parseInt(color.slice(7), 16) / 255 : 1;
  let out = '#';
  for (let i = 1; i < 7; i += 2) {
    const mixed = Math.round(parseInt(color.slice(i, i + 2), 16) * alpha + parseInt(ground.slice(i, i + 2), 16) * (1 - alpha));
    out += mixed.toString(16).padStart(2, '0');
  }
  return out;
}

export function parseBlocks(source: string): Block[] {
  const text = source.indexOf('\r') >= 0 ? source.replace(/\r\n?/g, '\n') : source;
  const total = text.length;
  const blocks: Block[] = [];
  let paraText: string | null = null;
  let prevBlank = true;
  // The leading widths of the open list's levels, outermost first: an item indented past one is a level deeper.
  let indents: number[] = [];
  const flush = () => { if (paraText !== null) { blocks.push({type: 'paragraph', text: paraText}); paraText = null; } };
  let pos = 0;
  let nextPipe = -2;
  while (pos <= total) {
    let nl = text.indexOf('\n', pos);
    if (nl < 0) nl = total;
    let lead = pos;
    while (lead < nl && isSpace(text.charCodeAt(lead))) lead++;
    if (lead === nl) {
      flush();
      prevBlank = true;
      pos = nl + 1;
      continue;
    }
    const first = text.charCodeAt(lead);
    const shallow = lead - pos <= 3;
    // A fence of three or more ` or ~, closed only by a run of the same mark at least as long.
    if (first === 96 || first === 126) {
      let run = lead;
      while (run < nl && text.charCodeAt(run) === first) run++;
      const size = run - lead;
      const info = text.slice(run, nl).trim();
      if (size >= 3 && !(first === 96 && info.indexOf('`') >= 0)) {
        flush();
        const lang = /^[\w.+-]+/.exec(info)?.[0];
        const codeStart = nl + 1;
        let codeEnd = total;
        let nextPos = total + 1;
        let scan = codeStart;
        while (scan <= total) {
          let end = text.indexOf('\n', scan);
          if (end < 0) end = total;
          let fl = scan;
          while (fl < end && isSpace(text.charCodeAt(fl))) fl++;
          let close = fl;
          while (close < end && text.charCodeAt(close) === first) close++;
          if (close - fl >= size) {
            while (close < end && isSpace(text.charCodeAt(close))) close++;
            if (close === end) {
              codeEnd = scan > codeStart ? scan - 1 : codeStart;
              nextPos = end + 1;
              break;
            }
          }
          scan = end + 1;
        }
        blocks.push({type: 'code', text: codeStart <= codeEnd ? text.slice(codeStart, codeEnd) : '', lang});
        prevBlank = false;
        pos = nextPos;
        continue;
      }
    }
    if (first === 35 && shallow) {
      let hashes = lead;
      while (hashes < nl && hashes - lead < 6 && text.charCodeAt(hashes) === 35) hashes++;
      if (hashes < nl && isSpace(text.charCodeAt(hashes))) {
        let start = hashes + 1;
        while (start < nl && isSpace(text.charCodeAt(start))) start++;
        let end = nl;
        while (end > start && isSpace(text.charCodeAt(end - 1))) end--;
        let stripped = end;
        while (stripped > start && text.charCodeAt(stripped - 1) === 35) stripped--;
        if (stripped < end) {
          let beforeHash = stripped;
          while (beforeHash > start && isSpace(text.charCodeAt(beforeHash - 1))) beforeHash--;
          end = beforeHash;
        }
        flush();
        blocks.push({type: 'heading', text: text.slice(start, end), level: hashes - lead});
        prevBlank = false;
        pos = nl + 1;
        continue;
      }
    }
    // A <details> fold drawn open: its summary as a bold line, the tags themselves not at all.
    if (first === 60 && (text.startsWith('<details', lead) || text.startsWith('<summary>', lead) || text.startsWith('</details>', lead))) {
      const fold = DETAILS.exec(text.slice(lead, nl).trimEnd());
      if (fold) {
        flush();
        if (fold[1]?.trim()) blocks.push({type: 'heading', text: fold[1].trim(), level: 4});
        prevBlank = false;
        pos = nl + 1;
        continue;
      }
    }
    if (first === 62 && shallow) {
      let q = lead;
      while (q < nl && text.charCodeAt(q) === 62) {
        q++;
        if (q < nl && isSpace(text.charCodeAt(q))) q++;
        while (q < nl && isSpace(text.charCodeAt(q)) && text.charCodeAt(q + 1) === 62) q++;
      }
      const quoted = text.slice(q, nl).trimEnd();
      flush();
      const last = blocks[blocks.length - 1];
      if (last?.type === 'quote' && !prevBlank) last.text += `\n${quoted}`;
      else blocks.push({type: 'quote', text: quoted});
      prevBlank = false;
      pos = nl + 1;
      continue;
    }
    // A line of three or more -, * or _ alone is a rule; --- or === right under a paragraph line underlines a heading.
    if ((first === 45 || first === 42 || first === 95 || first === 61) && shallow) {
      let count = 0;
      let spaced = false;
      let only = true;
      let end = nl;
      while (end > lead && isSpace(text.charCodeAt(end - 1))) end--;
      for (let k = lead; k < end; k++) {
        const c = text.charCodeAt(k);
        if (c === first) count++;
        else if (isSpace(c)) spaced = true;
        else { only = false; break; }
      }
      if (only && count >= 3) {
        if (paraText !== null && !spaced && (first === 45 || first === 61)) {
          blocks.push({type: 'heading', text: paraText.replace(/\n/g, ' '), level: first === 61 ? 1 : 2});
          paraText = null;
          prevBlank = false;
          pos = nl + 1;
          continue;
        }
        if (first !== 61) {
          flush();
          blocks.push({type: 'rule'});
          prevBlank = false;
          pos = nl + 1;
          continue;
        }
      }
    }
    // A row with a pipe opens a table when the line under it is a delimiter row with as many cells.
    if (nextPipe !== -1 && nextPipe < lead) nextPipe = text.indexOf('|', lead);
    if (nextPipe >= 0 && nextPipe < nl && nl < total) {
      let nextEnd = text.indexOf('\n', nl + 1);
      if (nextEnd < 0) nextEnd = total;
      const under = text.slice(nl + 1, nextEnd);
      const header = under.indexOf('|') >= 0 && under.indexOf('-') >= 0 ? tableCells(text.slice(lead, nl)) : null;
      const align = header && delimiterRow(under, header.length);
      if (header && align) {
        flush();
        const rows: string[][] = [];
        let rowStart = nextEnd + 1;
        while (rowStart <= total) {
          let rowEnd = text.indexOf('\n', rowStart);
          if (rowEnd < 0) rowEnd = total;
          const line = text.slice(rowStart, rowEnd);
          if (!line.trim() || line.indexOf('|') < 0) break;
          const cells = tableCells(line);
          while (cells.length < header.length) cells.push('');
          cells.length = header.length;
          rows.push(cells);
          rowStart = rowEnd + 1;
        }
        blocks.push({type: 'table', align, header, rows});
        prevBlank = false;
        pos = rowStart;
        continue;
      }
    }
    let marker: string | null = null;
    let ordered = false;
    let textStart = nl;
    if (first === 45 || first === 42 || first === 43) {
      if (lead + 1 < nl && isSpace(text.charCodeAt(lead + 1))) { marker = '•'; textStart = lead + 2; }
    } else if (first >= 48 && first <= 57) {
      let digits = lead;
      while (digits < nl && digits - lead < 9 && text.charCodeAt(digits) >= 48 && text.charCodeAt(digits) <= 57) digits++;
      const after = text.charCodeAt(digits);
      if ((after === 46 || after === 41) && digits + 1 < nl && isSpace(text.charCodeAt(digits + 1))) {
        marker = `${text.slice(lead, digits)}.`;
        ordered = true;
        textStart = digits + 2;
      }
    }
    if (marker !== null) {
      while (textStart < nl && isSpace(text.charCodeAt(textStart))) textStart++;
      let task: boolean | undefined;
      if (text.charCodeAt(textStart) === 91 && text.charCodeAt(textStart + 2) === 93 && (textStart + 3 >= nl || isSpace(text.charCodeAt(textStart + 3)))) {
        const box = text.charCodeAt(textStart + 1);
        if (box === 32 || box === 120 || box === 88) {
          task = box !== 32;
          textStart += 3;
          while (textStart < nl && isSpace(text.charCodeAt(textStart))) textStart++;
        }
      }
      let width = 0;
      for (let k = pos; k < lead; k++) width = text.charCodeAt(k) === 9 ? width + 4 - (width % 4) : width + 1;
      flush();
      const last = blocks[blocks.length - 1];
      const nests = last?.type === 'list' && width >= indents[0] + 2;
      let list: Extract<Block, {type: 'list'}>;
      if (last?.type === 'list' && (nests || last.ordered === ordered)) {
        list = last;
        while (indents.length > 1 && indents[indents.length - 1] > width) indents.pop();
        if (width >= indents[indents.length - 1] + 2 && indents.length <= MAX_DEPTH) indents.push(width);
      } else {
        list = {type: 'list', ordered, items: []};
        blocks.push(list);
        indents = [width];
      }
      const entry: ListItem = {marker, text: text.slice(textStart, nl), depth: indents.length - 1};
      if (task !== undefined) entry.task = task;
      list.items.push(entry);
      prevBlank = false;
      pos = nl + 1;
      continue;
    }
    // A line under a list item that is indented carries the item on.
    const last = blocks[blocks.length - 1];
    if (paraText === null && lead > pos && last?.type === 'list' && !prevBlank) {
      last.items[last.items.length - 1].text += ` ${text.slice(lead, nl).trimEnd()}`;
      prevBlank = false;
      pos = nl + 1;
      continue;
    }
    const line = text.slice(pos, nl);
    paraText = paraText === null ? line : `${paraText}\n${line}`;
    prevBlank = false;
    pos = nl + 1;
  }
  flush();
  return blocks;
}

const RUNNABLE_LANGS = new Set([
  'bash', 'sh', 'shell', 'zsh', 'console', 'terminal', 'powershell', 'ps1', 'pwsh', 'cmd', 'bat',
]);

/** Whether a fenced code block with `lang` (or none) can be run as a shell command. */
export function isRunnableLang(lang?: string): boolean {
  const key = lang?.trim().toLowerCase();
  if (!key) return true;
  return RUNNABLE_LANGS.has(key);
}

/** The command text to run for a code block. For `console`, strips a leading `$ ` prompt from lines. */
export function prepareShellCommand(text: string, lang?: string): string {
  const key = lang?.trim().toLowerCase();
  if (key !== 'console') return text;
  return text.split('\n').map(line => line.replace(/^\s*\$\s/, '')).join('\n');
}

export type TableBlock = Extract<Block, {type: 'table'}>;
export type ProseBlock = Exclude<Block, {type: 'code'} | TableBlock>;
export type MarkdownSection =
  | {type: 'prose'; blocks: ProseBlock[]}
  | {type: 'list'; items: ListItem[]}
  | {type: 'code'; text: string; lang?: string}
  | {type: 'table'; table: TableBlock; weight: number[]; word: number[]};

/**
 * Groups contiguous prose blocks so native text selection spans across paragraphs, headings, and quotes in one drag.
 * When `mergeLists` is true (iOS), list blocks join the same prose section so a single read-only `UITextView` covers
 * multi-paragraph messages with lists seamlessly.
 */
export function groupMarkdownSections(blocks: Block[], mergeLists = false): MarkdownSection[] {
  const sections: MarkdownSection[] = [];
  for (let i = 0; i < blocks.length; i++) {
    const block = blocks[i];
    if (block.type === 'code') {
      sections.push({type: 'code', text: block.text, lang: block.lang});
      continue;
    }
    if (block.type === 'table') {
      sections.push({type: 'table', table: block, ...columnWeights(block)});
      continue;
    }
    if (block.type === 'list' && !mergeLists) {
      sections.push({type: 'list', items: block.items});
      continue;
    }
    const last = sections[sections.length - 1];
    if (last?.type === 'prose') last.blocks.push(block);
    else sections.push({type: 'prose', blocks: [block]});
  }
  return sections;
}
