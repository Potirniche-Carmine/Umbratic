const ORDERED = /^([ \t]*)(\d+)([.)])([ \t]+)(.*)$/;
const BULLET = /^([ \t]*)([-*+•])([ \t]+)(.*)$/;
const START_MARKER = /^(?:[-*+•]|\d+[.)])$/;
const LIST_INDENT = '  ';

function isNewline(ch: string | undefined): boolean {
  return ch === '\n' || ch === '\r';
}

/** Whether `next` is `prev` with one character matching `match` put in at `at`. */
function insertedAt(prev: string, next: string, at: number, match: (ch: string | undefined) => boolean): boolean {
  return at >= 0 && at <= prev.length && match(next[at]) && next.slice(0, at) === prev.slice(0, at) && next.slice(at + 1) === prev.slice(at);
}

/** Finds the single inserted character position when `next.length === prev.length + 1` and `match` holds there. */
function findInserted(prev: string, next: string, match: (ch: string | undefined) => boolean, caret?: number): number {
  const prevLen = prev.length;
  if (next.length !== prevLen + 1) return -1;
  if (caret !== undefined && caret >= 0 && caret <= prevLen + 1) {
    if (insertedAt(prev, next, caret, match)) return caret;
    if (insertedAt(prev, next, caret - 1, match)) return caret - 1;
    return -1;
  }
  const lastNext = next[prevLen];
  if (prevLen === 0 || lastNext !== prev[prevLen - 1]) {
    if (!match(lastNext)) return -1;
    return next.startsWith(prev) ? prevLen : -1;
  }
  let i = 0;
  while (i < prevLen && prev.charCodeAt(i) === next.charCodeAt(i)) i++;
  return match(next[i]) && next.slice(i + 1) === prev.slice(i) ? i : -1;
}

function lineBounds(text: string, caret: number): {start: number; end: number} {
  const pos = Math.max(0, Math.min(text.length, caret));
  const start = pos === 0 ? 0 : Math.max(text.lastIndexOf('\n', pos - 1), text.lastIndexOf('\r', pos - 1)) + 1;
  let end = text.length;
  for (let i = pos; i < text.length; i++) {
    if (isNewline(text[i])) { end = i; break; }
  }
  return {start, end};
}

/** Whether the line containing `caret` is a Markdown bullet or numbered list item. */
export function isMarkdownListLine(text: string, caret: number): boolean {
  const {start, end} = lineBounds(text, caret);
  const line = text.slice(start, end);
  return ORDERED.test(line) || BULLET.test(line);
}

/**
 * When a single space finishes a bullet or numbered list marker at column 0 (`- `, `* `, `+ `, `• `, `1. `, `1) `),
 * indents the list item by two spaces (`  - `, `  1. `) so lists visually indent in the prompt box.
 */
export function startMarkdownList(prev: string, next: string, caret?: number): {text: string; cursor: number} | null {
  const pos = findInserted(prev, next, ch => ch === ' ', caret);
  if (pos <= 0) return null;
  const lineStart = Math.max(prev.lastIndexOf('\n', pos - 1), prev.lastIndexOf('\r', pos - 1)) + 1;
  const before = prev.slice(lineStart, pos);
  if (!START_MARKER.test(before)) return null;
  const text = next.slice(0, lineStart) + LIST_INDENT + next.slice(lineStart);
  return {text, cursor: pos + 1 + LIST_INDENT.length};
}

/**
 * Indents (`outdent = false`, Tab) or outdents (`outdent = true`, Shift+Tab) a Markdown list line by two spaces.
 * When indenting an empty ordered item past `1`, resets its number to `1` so nested ordered lists start cleanly.
 */
export function indentMarkdownList(text: string, caret: number, outdent: boolean): {text: string; cursor: number} | null {
  const pos = Math.max(0, Math.min(text.length, caret));
  const {start, end} = lineBounds(text, pos);
  const line = text.slice(start, end);
  const ordered = ORDERED.exec(line);
  const bullet = ordered ? null : BULLET.exec(line);
  if (!ordered && !bullet) return null;

  if (!outdent) {
    if (ordered && !ordered[5] && ordered[2] !== '1') {
      const nextLine = `${LIST_INDENT}${ordered[1]}1${ordered[3]}${ordered[4]}`;
      return {
        text: text.slice(0, start) + nextLine + text.slice(end),
        cursor: start + nextLine.length,
      };
    }
    return {
      text: text.slice(0, start) + LIST_INDENT + text.slice(start),
      cursor: pos + LIST_INDENT.length,
    };
  }

  let remove = 0;
  if (line.startsWith(LIST_INDENT)) remove = LIST_INDENT.length;
  else if (line.startsWith('\t') || line.startsWith(' ')) remove = 1;
  if (remove === 0) return null;
  return {
    text: text.slice(0, start) + text.slice(start + remove),
    cursor: Math.max(start, pos - remove),
  };
}

/**
 * When a single newline was inserted inside or at the end of a Markdown list item, continues the list on the next
 * line (`1. ` -> `2. `, `- ` -> `- `), outdents a deeply nested empty list marker by one level, or clears a top-level
 * empty list marker to exit the list cleanly. Supports both `\n` (macOS/web) and `\r` (WinUI TextBox) while preserving
 * the newline character present in `next`. `caret` is where the caret was before the newline, or just after it when the
 * field said where its caret went before what it typed.
 */
export function continueMarkdownList(prev: string, next: string, caret?: number): {text: string; cursor: number} | null {
  const pos = findInserted(prev, next, isNewline, caret);
  if (pos < 0) return null;

  const lineStart = pos === 0 ? 0 : Math.max(prev.lastIndexOf('\n', pos - 1), prev.lastIndexOf('\r', pos - 1)) + 1;
  const line = prev.slice(lineStart, pos);

  const ordered = ORDERED.exec(line);
  if (ordered) {
    if (!ordered[5]) {
      if (ordered[1].length >= 4 && ordered[1].startsWith(LIST_INDENT)) {
        const dedented = `${ordered[1].slice(LIST_INDENT.length)}${ordered[2]}${ordered[3]}${ordered[4]}`;
        return {text: prev.slice(0, lineStart) + dedented + prev.slice(pos), cursor: lineStart + dedented.length};
      }
      return {text: prev.slice(0, lineStart) + prev.slice(pos), cursor: lineStart};
    }
    const prefix = `${ordered[1]}${Number(ordered[2]) + 1}${ordered[3]}${ordered[4]}`;
    return {text: next.slice(0, pos + 1) + prefix + next.slice(pos + 1), cursor: pos + 1 + prefix.length};
  }

  const bullet = BULLET.exec(line);
  if (bullet) {
    if (!bullet[4]) {
      if (bullet[1].length >= 4 && bullet[1].startsWith(LIST_INDENT)) {
        const dedented = `${bullet[1].slice(LIST_INDENT.length)}${bullet[2]}${bullet[3]}`;
        return {text: prev.slice(0, lineStart) + dedented + prev.slice(pos), cursor: lineStart + dedented.length};
      }
      return {text: prev.slice(0, lineStart) + prev.slice(pos), cursor: lineStart};
    }
    const prefix = `${bullet[1]}${bullet[2]}${bullet[3]}`;
    return {text: next.slice(0, pos + 1) + prefix + next.slice(pos + 1), cursor: pos + 1 + prefix.length};
  }

  return null;
}

/**
 * Strips uniform base indentation (1-3 leading spaces) from auto-indented Markdown list blocks before sending,
 * so trimming the message never strips only the first item's spaces and accidentally nests the second item.
 * Leaves fenced code blocks untouched.
 */
export function normalizeMarkdownLists(source: string): string {
  const lines = source.split('\n');
  let fenceChar = '';
  let fenceLen = 0;
  let i = 0;
  while (i < lines.length) {
    const trimmed = lines[i].trimStart();
    const fence = /^(`{3,}|~{3,})/.exec(trimmed);
    if (fence) {
      if (!fenceChar) {
        fenceChar = fence[1][0];
        fenceLen = fence[1].length;
      } else if (fence[1][0] === fenceChar && fence[1].length >= fenceLen && trimmed.slice(fence[1].length).trim() === '') {
        fenceChar = '';
        fenceLen = 0;
      }
      i++;
      continue;
    }
    if (fenceChar) { i++; continue; }

    const match = ORDERED.exec(lines[i]) ?? BULLET.exec(lines[i]);
    if (!match) { i++; continue; }

    const start = i;
    let minSpaces = match[1].includes('\t') ? 0 : match[1].length;
    i++;
    while (i < lines.length) {
      const m = ORDERED.exec(lines[i]) ?? BULLET.exec(lines[i]);
      if (!m) break;
      const spaces = m[1].includes('\t') ? 0 : m[1].length;
      if (spaces < minSpaces) minSpaces = spaces;
      i++;
    }
    if (minSpaces > 0 && minSpaces <= 3) {
      for (let j = start; j < i; j++) lines[j] = lines[j].slice(minSpaces);
    }
  }
  return lines.join('\n');
}

/**
 * Where the caret is after a field turned `prev` into `next` with `selection` (before the edit) in `prev`: just after
 * what replaced the selection, or else just after the one span that changed. A `selection` the field already moved
 * past the edit still finds the edit.
 */
export function caretAfter(prev: string, next: string, selection: {start: number; end: number}): number {
  const start = Math.max(0, Math.min(prev.length, selection.start));
  const end = Math.max(start, Math.min(prev.length, selection.end));
  const head = prev.slice(0, start);
  const tail = prev.slice(end);
  if (next.length >= head.length + tail.length && next.startsWith(head) && next.endsWith(tail)) return next.length - tail.length;
  let same = 0;
  const most = Math.min(prev.length, next.length);
  while (same < most && prev.charCodeAt(same) === next.charCodeAt(same)) same++;
  let back = 0;
  while (back < most - same && prev.charCodeAt(prev.length - 1 - back) === next.charCodeAt(next.length - 1 - back)) back++;
  return next.length - back;
}
