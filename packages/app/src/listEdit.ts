const ORDERED = /^([ \t]*)(\d+)([.)])([ \t]+)(.*)$/;
const BULLET = /^([ \t]*)([-*+•])([ \t]+)(.*)$/;

function isNewline(ch: string | undefined): boolean {
  return ch === '\n' || ch === '\r';
}

/** Whether `next` is `prev` with one newline put in at `at`. */
function newlineAt(prev: string, next: string, at: number): boolean {
  return at >= 0 && at <= prev.length && isNewline(next[at]) && next.slice(0, at) === prev.slice(0, at) && next.slice(at + 1) === prev.slice(at);
}

/**
 * When a single newline was inserted inside or at the end of a Markdown list item, continues the list on the next
 * line (`1. ` -> `2. `, `- ` -> `- `) or clears an empty list marker to exit the list cleanly. Supports both `\n`
 * (macOS/web) and `\r` (WinUI TextBox) while preserving the newline character present in `next`. `caret` is where the
 * caret was before the newline, or just after it when the field said where its caret went before what it typed.
 */
export function continueMarkdownList(prev: string, next: string, caret?: number): {text: string; cursor: number} | null {
  const prevLen = prev.length;
  if (next.length !== prevLen + 1) return null;
  let pos = -1;
  if (caret !== undefined && caret >= 0 && caret <= prevLen + 1) {
    if (newlineAt(prev, next, caret)) pos = caret;
    else if (newlineAt(prev, next, caret - 1)) pos = caret - 1;
    else return null;
  } else {
    // Fast path: 99% of typing appends at the end of the draft.
    const lastNext = next.charCodeAt(prevLen);
    if (prevLen === 0 || lastNext !== prev.charCodeAt(prevLen - 1)) {
      if (lastNext !== 10 && lastNext !== 13) return null;
      if (next.startsWith(prev)) pos = prevLen;
    } else {
      // Find first differing position using a quick scan; bail immediately if inserted char is not a newline.
      let i = 0;
      while (i < prevLen && prev.charCodeAt(i) === next.charCodeAt(i)) i++;
      const ch = next.charCodeAt(i);
      if ((ch === 10 || ch === 13) && next.slice(i + 1) === prev.slice(i)) pos = i;
    }
  }
  if (pos < 0) return null;

  const lineStart = pos === 0 ? 0 : Math.max(prev.lastIndexOf('\n', pos - 1), prev.lastIndexOf('\r', pos - 1)) + 1;
  const line = prev.slice(lineStart, pos);

  const ordered = ORDERED.exec(line);
  if (ordered) {
    if (!ordered[5]) return {text: prev.slice(0, lineStart) + prev.slice(pos), cursor: lineStart};
    const prefix = `${ordered[1]}${Number(ordered[2]) + 1}${ordered[3]}${ordered[4]}`;
    return {text: next.slice(0, pos + 1) + prefix + next.slice(pos + 1), cursor: pos + 1 + prefix.length};
  }

  const bullet = BULLET.exec(line);
  if (bullet) {
    if (!bullet[4]) return {text: prev.slice(0, lineStart) + prev.slice(pos), cursor: lineStart};
    const prefix = `${bullet[1]}${bullet[2]}${bullet[3]}`;
    return {text: next.slice(0, pos + 1) + prefix + next.slice(pos + 1), cursor: pos + 1 + prefix.length};
  }

  return null;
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
