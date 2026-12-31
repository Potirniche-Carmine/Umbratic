import {codedFileLink, linkAddress, namesFile} from './syntax';

export type InlineStyle = 'bold' | 'italic' | 'boldItalic' | 'struck';

export type InlineNode =
  | {type: 'text'; text: string}
  | {type: 'code'; code: string}
  | {type: 'file'; path: string; label: string}
  | {type: 'style'; style: InlineStyle; children: InlineNode[]}
  | {type: 'link'; target: string; opensFile: boolean; children: InlineNode[]}
  | {type: 'mention'; text: string; handle: string; team: boolean}
  | {type: 'break'};

/** The handles a team has, and those of a DM agent's subagents: only these are a teammate's name in a text, not any word after an @. */
const HANDLE = /^(lead|reviewer|worker-\d+|subagent-\d+)$/;
const WORD = /[\p{L}\p{N}_]/u;
const HAS_INLINE = /[`*_[@<&~\\]|:\/\//;
const OPENS_IN_BROWSER = /^(?:https?|mailto):/i;
const ENTITIES = new Map<string, string>([['amp', '&'], ['lt', '<'], ['gt', '>'], ['quot', '"'], ['apos', "'"], ['nbsp', '\u00a0']]);
// 1 escape, 2 code, 3 bold italic, 4 bold, 5 struck, 6 *italic*, 7 _italic_, 8 link or image, 9 address, 10 @handle,
// 11 HTML pair (12 its tag), 13 <br>, 14 entity.
const INLINE = new RegExp([
  '(\\\\[!-/:-@[-`{-~])',
  '(``[^\\n]+?``|`[^`\\n]+`)',
  '(\\*\\*\\*[^*\\s][^\\n]*?\\*\\*\\*)',
  '(\\*\\*[^\\n]+?\\*\\*|__[^_\\s][^\\n]*?__)',
  '(~~[^~\\n]+?~~)',
  '(\\*[^*\\s][^*\\n]*?\\*)',
  '(_[^_\\s][^_\\n]*?_)',
  '(!?\\[[^\\]\\n]*\\]\\((?:<[^>\\n]*>|[^)\\s]+(?:\\s+"[^"\\n]*")?|[^)\\n"<>]+\\.(?:pdf|pptx?|docx?|xlsx?|od[tps]|csv|tsv|png|jpe?g|gif|webp|svg|bmp|html?|md))\\))',
  '(<https?:\\/\\/[^>\\s]+>|https?:\\/\\/[^\\s<>]*[^\\s<>.,;:!?\'"\\)\\]*_~])',
  '(@[\\p{L}][\\p{L}\\p{N}_-]*)',
  '(<(kbd|code|b|strong|i|em|s|del)>[^\\n]+?<\\/\\12>)',
  '(<br\\s*\\/?>)',
  '(&(?:amp|lt|gt|quot|apos|nbsp|#\\d{1,6}|#[xX][0-9a-fA-F]{1,6});)',
].join('|'), 'gu');

/** The person's @-mention handle: the first word of their name (stripped to handle characters), or "You". */
export function userHandle(userName?: string): string {
  if (!userName) return 'You';
  const [first = ''] = userName.trim().split(/\s+/);
  const cleaned = first.replace(/^@+/, '').replace(/[^\p{L}\p{N}_-]/gu, '');
  const lower = cleaned.toLowerCase();
  if (!cleaned || !/^\p{L}/u.test(cleaned) || HANDLE.test(lower) || lower.startsWith('worker-') || lower.startsWith('subagent-')) return 'You';
  return cleaned;
}

function decodeEntity(token: string): string {
  const name = token.slice(1, -1);
  if (!name.startsWith('#')) return ENTITIES.get(name) ?? token;
  const code = /^#x/i.test(name) ? Number.parseInt(name.slice(2), 16) : Number.parseInt(name.slice(1), 10);
  return code > 0 && code <= 0x10ffff ? String.fromCodePoint(code) : token;
}

function parseCodeInline(token: string): InlineNode {
  let code = token.startsWith('``') ? token.slice(2, -2) : token.slice(1, -1);
  if (code.length > 2 && code.startsWith(' ') && code.endsWith(' ')) code = code.slice(1, -1);
  const link = codedFileLink(code);
  if (link) return {type: 'file', path: link.path, label: link.label};
  return namesFile(code) ? {type: 'file', path: code, label: code} : {type: 'code', code};
}

function parseLinkInline(token: string, personLower: string | undefined, allowFile: boolean): InlineNode {
  const split = token.indexOf('](');
  const label = token.slice(token.startsWith('!') ? 2 : 1, split);
  const address = linkAddress(token.slice(split + 2, -1));
  const browser = OPENS_IN_BROWSER.test(address);
  const opensFile = !browser && allowFile && namesFile(address);
  if (browser || opensFile) {
    // A link's own text opens no file of its own, so a link is never a press inside a press.
    return {type: 'link', target: address, opensFile, children: label ? parseInlines(label, personLower, false) : [{type: 'text', text: address}]};
  }
  const inner = parseInlines(label || address, personLower, allowFile);
  return inner.length === 1 && inner[0] ? inner[0] : {type: 'style', style: 'italic', children: inner};
}

// What a reply writes as HTML: a key or code as code, the rest as bold, italic or struck.
const HTML_STYLE = new Map<string, 'bold' | 'italic' | 'struck'>([
  ['b', 'bold'], ['strong', 'bold'], ['s', 'struck'], ['del', 'struck'], ['i', 'italic'], ['em', 'italic'],
]);

function parseHtmlInline(token: string, tag: string, personLower: string | undefined, allowFile: boolean): InlineNode {
  const body = token.slice(tag.length + 2, -tag.length - 3);
  const style = HTML_STYLE.get(tag);
  return style ? {type: 'style', style, children: parseInlines(body, personLower, allowFile)} : {type: 'code', code: body};
}

function matchMention(token: string, personLower: string | undefined): InlineNode | null {
  const name = token.slice(1).toLowerCase();
  const team = HANDLE.test(name);
  return team || name === 'you' || name === personLower ? {type: 'mention', text: token, handle: name, team} : null;
}

function matchSimpleInline(match: RegExpExecArray, personLower: string | undefined, allowFile: boolean): InlineNode | null {
  const token = match[0];
  if (match[1]) return {type: 'text', text: token.slice(1, 2)};
  if (match[2]) return parseCodeInline(token);
  if (match[3]) return {type: 'style', style: 'boldItalic', children: parseInlines(token.slice(3, -3), personLower, allowFile)};
  if (match[4]) return {type: 'style', style: 'bold', children: parseInlines(token.slice(2, -2), personLower, allowFile)};
  if (match[5]) return {type: 'style', style: 'struck', children: parseInlines(token.slice(2, -2), personLower, allowFile)};
  if (match[6] || match[7]) return {type: 'style', style: 'italic', children: parseInlines(token.slice(1, -1), personLower, allowFile)};
  return null;
}

function matchToInline(match: RegExpExecArray, personLower: string | undefined, allowFile: boolean): InlineNode | null {
  const simple = matchSimpleInline(match, personLower, allowFile);
  if (simple) return simple;
  const token = match[0];
  if (match[8]) return parseLinkInline(token, personLower, allowFile);
  if (match[9]) {
    const target = token.startsWith('<') ? token.slice(1, -1) : token;
    return {type: 'link', target, opensFile: false, children: [{type: 'text', text: target}]};
  }
  if (match[11] && match[12]) return parseHtmlInline(token, match[12], personLower, allowFile);
  if (match[13]) return {type: 'break'};
  if (match[14]) return {type: 'text', text: decodeEntity(token)};
  return match[10] ? matchMention(token, personLower) : null;
}

function isIntraWordUnderline(match: RegExpExecArray, prev: string, next: string): boolean {
  const isUnder = Boolean(match[7]) || (Boolean(match[4]) && match[0].startsWith('_'));
  return isUnder && ((Boolean(prev) && WORD.test(prev)) || (Boolean(next) && WORD.test(next)));
}

function shouldSkipInline(match: RegExpExecArray, text: string, re: RegExp): boolean {
  const start = match.index;
  const end = start + match[0].length;
  const prev = start > 0 ? text.slice(start - 1, start) : '';
  const next = end < text.length ? text.slice(end, end + 1) : '';
  // An @ inside a word (an e-mail address) is not a mention; an _ inside a word (snake_case) is not emphasis.
  if (match[10] && prev && WORD.test(prev)) return true;
  if (isIntraWordUnderline(match, prev, next)) {
    re.lastIndex = start + 1;
    return true;
  }
  return false;
}

/** Parses inline Markdown spans into a tagged union of `InlineNode`s in a single pass. */
export function parseInlines(text: string, personHandle?: string, allowFile = true): InlineNode[] {
  if (!HAS_INLINE.test(text)) return [{type: 'text', text}];
  const out: InlineNode[] = [];
  const personLower = personHandle?.toLowerCase();
  const re = new RegExp(INLINE.source, 'gu');
  let at = 0;
  let match: RegExpExecArray | null;
  while ((match = re.exec(text)) !== null) {
    if (shouldSkipInline(match, text, re)) continue;
    const node = matchToInline(match, personLower, allowFile);
    if (!node) continue;
    if (match.index > at) out.push({type: 'text', text: text.slice(at, match.index)});
    out.push(node);
    at = match.index + match[0].length;
  }
  if (at === 0) return [{type: 'text', text}];
  if (at < text.length) out.push({type: 'text', text: text.slice(at)});
  return out;
}
