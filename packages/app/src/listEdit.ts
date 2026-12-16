const ORDERED = /^([ \t]*)(\d+)([.)])([ \t]+)(.*)$/;
const BULLET = /^([ \t]*)([-*+•])([ \t]+)(.*)$/;

function isNewline(ch: string | undefined): boolean {
  return ch === '\n' || ch === '\r';
}

/**
 * When a single newline was inserted inside or at the end of a Markdown list item, continues the list on the next
 * line (`1. ` -> `2. `, `- ` -> `- `) or clears an empty list marker to exit the list cleanly. Supports both `\n`
 * (macOS/web) and `\r` (WinUI TextBox) while preserving the newline character present in `next`.
 */
export function continueMarkdownList(prev: string, next: string, caret?: number): {text: string; cursor: number} | null {
  const prevLen = prev.length;
  if (next.length !== prevLen + 1) return null;
  let pos = -1;
  if (caret !== undefined && caret >= 0 && caret <= prevLen) {
    if (!isNewline(next[caret])) return null;
    if (next.slice(0, caret) === prev.slice(0, caret) && next.slice(caret + 1) === prev.slice(caret)) {
      pos = caret;
    }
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
