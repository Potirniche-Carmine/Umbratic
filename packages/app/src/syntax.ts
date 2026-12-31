/**
 * Lightweight, zero-dependency syntax tokenizer for the in-app file viewer and fenced code blocks.
 * Pure TypeScript so it runs identically on macOS, Windows, web, and Node tests.
 */

export type TokenKind =
  | 'plain' | 'keyword' | 'string' | 'comment' | 'number' | 'type' | 'function' | 'property' | 'operator' | 'tag';

export type Token = {text: string; kind: TokenKind};

export type SyntaxPalette = {
  text: string; synKeyword: string; synString: string; synComment: string; synNumber: string;
  synType: string; synFunction: string; synProperty: string; synOperator: string; synTag: string;
};

const PALETTE_KEY: Record<TokenKind, keyof SyntaxPalette> = {
  plain: 'text', keyword: 'synKeyword', string: 'synString', comment: 'synComment', number: 'synNumber',
  type: 'synType', function: 'synFunction', property: 'synProperty', operator: 'synOperator', tag: 'synTag',
};

/** Maps a syntax token kind to its theme palette colour from `colors.ts`. */
export function tokenColor(kind: TokenKind, palette: SyntaxPalette): string {
  return palette[PALETTE_KEY[kind]];
}

export type Language =
  | 'ts' | 'js' | 'rust' | 'python' | 'json' | 'markdown' | 'css' | 'html'
  | 'c' | 'go' | 'java' | 'swift' | 'shell' | 'yaml' | 'toml' | 'sql' | 'plain';

export const LANGUAGE_LABELS: Record<Language, string> = {
  ts: 'TypeScript', js: 'JavaScript', rust: 'Rust', python: 'Python', json: 'JSON',
  markdown: 'Markdown', css: 'CSS', html: 'HTML / XML', c: 'C / C++', go: 'Go',
  java: 'Java', swift: 'Swift', shell: 'Shell', yaml: 'YAML', toml: 'TOML', sql: 'SQL', plain: 'Plain text',
};

export type FileRef = {path: string; line?: number; endLine?: number};

/** Extracts file path and optional line / line range from references like `src/engine.rs:120`, `App.tsx:42:8`, or `README.md#L10-L24`. */
export function parseFileRef(raw: string): FileRef {
  const trimmed = raw.trim();
  const hash = /^(.*?)#L(\d+)(?:-L?(\d+))?$/i.exec(trimmed);
  if (hash?.[1]) {
    const line = Number(hash[2]);
    const endLine = hash[3] ? Number(hash[3]) : undefined;
    return {path: hash[1], line: line > 0 ? line : undefined, endLine: endLine && endLine >= line ? endLine : undefined};
  }
  const colon = /^(.*?):(\d+)(?::(\d+))?$/.exec(trimmed);
  if (colon?.[1]) {
    const line = Number(colon[2]);
    return {path: colon[1], line: line > 0 ? line : undefined};
  }
  return {path: trimmed};
}

/** The endings of the files agents name. A bare `name.ext` is a file only with one of them: `event.type` has the same shape. */
const ENDING = /\.(?:[cm]?[jt]sx?|json[c5]?|rs|pyi?|ipynb|rb|go|java|kts?|gradle|swift|storyboard|xib|mm?|[ch](?:pp|xx)?|cc|hh|inl|def|asm|s|cs|s?css|sass|less|html?|xaml|xml|svg|mdx?|txt|tex|rst|toml|ya?ml|lock|sh|bash|zsh|fish|ps1|psm1|bat|cmd|sql|sqlite|db|ini|conf|cfg|env|plist|proto|vue|svelte|php|lua|dart|zig|ex|exs|erl|hs|ml|r|jl|graphql|gql|prisma|tf|hcl|nix|cmake|dockerfile|csv|log|png|jpe?g|gif|webp|bmp|ico|icns|mp4|m4v|mov|webm|pdf|pptx?|docx?|xlsx?|od[tsp]|tsv|zip|gz|dmg|wasm|map|csproj|vcxproj|sln|props|targets|appxmanifest|wapproj|rc|entitlements|pbxproj|xcconfig|xcodeproj)$/i;
/** Files that have no such ending, and dot-directories excluded when matching dotfiles. */
const KNOWN = /^(?:Makefile|Dockerfile|LICENSE|README|CHANGELOG|Gemfile|Podfile|Justfile|Rakefile|Procfile|Vagrantfile|Brewfile|CODEOWNERS|NOTICE|AUTHORS)$/;
const DOTFILE = /^\.[A-Za-z][\w.-]*$/;
const DOT_DIR = /^\.(?:git|github|gitlab|vscode|idea|cargo|venv|next|nuxt|expo|cache|turbo|gradle|mvn)$/i;
/** The endings of documents, whose names often hold spaces and letters of any alphabet. */
const DOCUMENT = /\.(?:pdf|pptx?|docx?|xlsx?|od[tps]|csv|tsv|png|jpe?g|gif|webp|svg|bmp|mp4|m4v|mov|webm|html?|md)$/i;
/** First words that make text with spaces a command about a file rather than the file's name. */
const COMMAND = /^(?:awk|bash|cat|cd|chmod|code|convert|cp|curl|diff|echo|file|find|git|grep|head|less|libreoffice|ls|make|mkdir|mv|nano|node|npm|npx|open|pandoc|pdflatex|pdftoppm|pdftotext|python3?|rm|run|sed|see|sh|soffice|start|tail|tar|touch|unzip|vim|wget|xdg-open|zip|zsh)$/i;

/** A document's name or path with spaces or accented letters. With spaces it must not read as a command: a path from the
 * root or home, or else not starting with a command's name, and never holding an option or a second path. */
function namesDocument(code: string): boolean {
  if (!DOCUMENT.test(code) || code.startsWith('-') || code.trim() !== code) return false;
  if (!/^(?:[A-Za-z]:)?[\p{L}\p{M}\p{N}_.~/\\+\- ()[\]',&]+$/u.test(code)) return false;
  const space = code.indexOf(' ');
  if (space < 0) return true;
  if (/ (?:-|\/|~\/|\.{1,2}\/|& )/.test(code)) return false;
  return /^(?:[A-Za-z]:|~?\/|\.{1,2}\/)/.test(code) || !COMMAND.test(code.slice(0, space));
}

/**
 * Whether a piece of inline code names a file (not a folder), which is drawn in link colour and opens in the file
 * viewer when clicked: a path (`src/engine.rs:120`, `packages/app/src/App.tsx`), or a file's name (`App.tsx`,
 * `.gitignore`, `Makefile`). Bare folder paths, globs, commands, options, addresses and expressions are not.
 */
export function namesFile(code: string): boolean {
  if (!code) return false;
  if (namesDocument(parseFileRef(code).path)) return true;
  if (/^-|[ *]/.test(code)) return false;
  const suffix = /(?::\d+){1,2}$|#L\d+(?:-L?\d+)?$/i.exec(code);
  const name = suffix ? code.slice(0, suffix.index) : code;
  if (!name || /[/\\]$/.test(name) || !/^(?:[A-Za-z]:)?[\w.~/\\+-]+$/.test(name)) return false;
  const slash = Math.max(name.lastIndexOf('/'), name.lastIndexOf('\\'));
  const base = slash >= 0 ? name.slice(slash + 1) : name;
  if (!base || base === '.' || base === '..') return false;
  if (ENDING.test(base) || KNOWN.test(base) || (DOTFILE.test(base) && !DOT_DIR.test(base))) return true;
  return Boolean(suffix) && slash >= 0 && /[A-Za-z]/.test(base);
}

/** The address of a Markdown link, from what stands between its parentheses: a title after it is left out, a
 * document's path may hold spaces (bare, in `<>` or as `%20`), and `file://` is dropped. */
export function linkAddress(inside: string): string {
  const whole = inside.trim();
  const angled = /^<([^>]*)>/.exec(whole)?.[1];
  const [firstWord = ''] = whole.split(/\s/);
  const bare = DOCUMENT.test(whole) && !/["']\S*\s/.test(whole) && !/^[a-z]{2,}:(?!\/\/\/)/i.test(whole) ? whole : firstWord;
  let address = angled ?? bare;
  if (/^[a-z]{2,}:/i.test(address) && !/^file:\/\//i.test(address)) return address;
  address = address.replace(/^file:\/\/(?=\/)/i, '');
  if (address.includes('%')) {
    try { address = decodeURIComponent(address); } catch { /* keep verbatim */ }
  }
  return address;
}

/** A Markdown link that a model put in backticks whole, as `[notes.md](file:///Users/me/notes.md)`, when it leads to a
 * file: what it says, and the path. Any other code stays code. */
export function codedFileLink(code: string): {label: string; path: string} | null {
  if (!code.endsWith(')')) return null;
  const link = /^!?\[([^\]\n]+)\]\(([^\n]+)\)$/.exec(code);
  const [, label, raw] = link ?? [];
  if (!label || !raw) return null;
  const path = linkAddress(raw);
  return !/^[a-z]{2,}:/i.test(path) && namesFile(path) ? {label, path} : null;
}

const EXT_GROUPS: [Language, string][] = [
  ['ts', 'ts tsx mts cts typescript'], ['js', 'js jsx mjs cjs javascript'], ['rust', 'rs rust'], ['python', 'py pyi python'],
  ['json', 'json jsonc json5'], ['markdown', 'md mdx markdown changelog readme'], ['css', 'css scss sass less'],
  ['html', 'html htm xml svg xaml plist vue svelte'], ['c', 'c h cc cpp cxx hpp hh m mm cs c++ objc csharp'],
  ['go', 'go golang'], ['java', 'java kt kts kotlin'], ['swift', 'swift'], ['yaml', 'yml yaml'],
  ['shell', 'sh bash zsh fish ps1 psm1 bat cmd shell powershell makefile dockerfile'],
  ['toml', 'toml ini conf cfg'], ['sql', 'sql'],
];
const EXT_MAP = new Map<string, Language>(EXT_GROUPS.flatMap(([lang, list]) => list.split(' ').map(ext => [ext, lang] as const)));

/** Detects a language from either a filename/path (`src/engine.rs`) or a Markdown fence tag (`tsx`, `rust`). */
export function detectLanguage(nameOrLang?: string): Language {
  if (!nameOrLang) return 'plain';
  const cleaned = parseFileRef(nameOrLang).path.trim();
  const lower = (cleaned.split(/[/\\]/).pop() ?? cleaned).toLowerCase();
  const dot = lower.lastIndexOf('.');
  return EXT_MAP.get(lower) ?? (dot > 0 ? EXT_MAP.get(lower.slice(dot + 1)) : undefined) ?? 'plain';
}

const words = (list: string): Set<string> => new Set(list.trim().split(/\s+/));

type ExtraRule =
  | {re: RegExp; kind: TokenKind}
  | {re: RegExp; groups: readonly TokenKind[]}
  | {re: RegExp; emit: (parts: readonly string[]) => Token[]};

type LangSpec = {
  lineComment?: string; blockComment?: readonly [string, string]; quotes?: string; tripleQuotes?: boolean;
  keywords?: Set<string>; builtins?: Set<string>; caseInsensitive?: boolean; numbers?: RegExp; operators?: string;
  codeIdents?: boolean; dollarIdent?: boolean; jsxTags?: boolean; rustMacros?: boolean; jsonKeys?: boolean; md?: boolean;
  lineStart?: readonly ExtraRule[]; rules?: readonly ExtraRule[];
};

const CODE_NUM = /(?:0[xX][0-9a-fA-F_]+|0[bB][01_]+|0[oO][0-7_]+|\d[\d_]*(?:\.\d[\d_]*)?(?:[eE][+-]?\d+)?(?:[uif](?:8|16|32|64|128|size)|[fFdDlLuUn])?)/y;
const CODE_OPS = '+-*/%=<>!&|^~?:;,.';
const DECORATOR: ExtraRule = {re: /@[A-Za-z_][\w.]*/y, kind: 'tag'};

function emitHtmlTag(parts: readonly string[]): Token[] {
  const [open = '', tag = '', attrs = '', close = ''] = parts;
  const out: Token[] = [{text: open, kind: 'operator'}, {text: tag, kind: 'tag'}];
  let last = 0;
  for (const a of attrs.matchAll(/"[^"]*"|'[^']*'|[\w:.-]+|=/g)) {
    if (a.index > last) out.push({text: attrs.slice(last, a.index), kind: 'plain'});
    let kind: TokenKind = 'property';
    if (a[0] === '=') kind = 'operator';
    else if (a[0].startsWith('"') || a[0].startsWith("'")) kind = 'string';
    out.push({text: a[0], kind});
    last = a.index + a[0].length;
  }
  if (last < attrs.length) out.push({text: attrs.slice(last), kind: 'plain'});
  if (close) out.push({text: close, kind: 'operator'});
  return out;
}

const SPECS: Record<Language, LangSpec> = {
  plain: {},
  ts: {
    lineComment: '//', blockComment: ['/*', '*/'], quotes: '"\'`', codeIdents: true, dollarIdent: true, jsxTags: true,
    numbers: CODE_NUM, operators: CODE_OPS, rules: [DECORATOR],
    keywords: words(`as async await break case catch class const continue debugger declare default delete do else enum export extends false finally
      for from function get if implements import in infer instanceof interface is keyof let module namespace never new null of override package
      private protected public readonly return satisfies set static super switch this throw true try type typeof undefined unknown var void while with yield`),
    builtins: words('string number boolean bigint symbol any void never unknown object'),
  },
  js: {
    lineComment: '//', blockComment: ['/*', '*/'], quotes: '"\'`', codeIdents: true, dollarIdent: true, jsxTags: true,
    numbers: CODE_NUM, operators: CODE_OPS,
    keywords: words(`async await break case catch class const continue debugger default delete do else export extends false finally for from function
      get if import in instanceof let new null of return set static super switch this throw true try typeof undefined var void while with yield`),
  },
  rust: {
    lineComment: '//', blockComment: ['/*', '*/'], quotes: '"', codeIdents: true, rustMacros: true,
    numbers: CODE_NUM, operators: CODE_OPS,
    rules: [{re: /#!?\[/y, kind: 'tag'}, {re: /'(?:\\.|[^'\\])'/y, kind: 'string'}, {re: /'[A-Za-z_]\w*/y, kind: 'type'}],
    keywords: words(`as async await break const continue crate dyn else enum extern false fn for if impl in let loop match mod move mut pub ref
      return self Self static struct super trait true type unsafe use where while`),
    builtins: words('bool char str i8 i16 i32 i64 i128 isize u8 u16 u32 u64 u128 usize f32 f64 Option Result Vec String Box Arc Rc Path PathBuf'),
  },
  python: {
    lineComment: '#', quotes: '"\'', tripleQuotes: true, codeIdents: true,
    numbers: CODE_NUM, operators: CODE_OPS, rules: [DECORATOR],
    keywords: words(`False None True and as assert async await break class continue def del elif else except finally for from global if import in is
      lambda match nonlocal not or pass raise return try while with yield`),
    builtins: words('int float str bool bytes list dict set tuple object type'),
  },
  c: {
    lineComment: '//', blockComment: ['/*', '*/'], quotes: '"\'', codeIdents: true,
    numbers: CODE_NUM, operators: CODE_OPS,
    lineStart: [{re: /(\s*)(#\s*[a-zA-Z_]\w*)/y, groups: ['plain', 'keyword']}],
    keywords: words(`alignas alignof auto bool break case catch char class co_await co_return co_yield const consteval constexpr continue default
      delete do double else enum explicit export extern false final float for friend goto if inline int interface long mutable namespace new noexcept
      null nullptr operator override private protected public register reinterpret_cast return short signed sizeof static static_cast struct switch
      template this throw true try typedef typename union unsigned using virtual void volatile while`),
  },
  go: {
    lineComment: '//', blockComment: ['/*', '*/'], quotes: '"\'`', codeIdents: true,
    numbers: CODE_NUM, operators: CODE_OPS,
    keywords: words(`break case chan const continue default defer else fallthrough false for func go goto if import interface iota map nil package
      range return select struct switch true type var`),
    builtins: words(`any bool byte comparable complex64 complex128 error float32 float64 int int8 int16 int32 int64 rune string uint uint8 uint16
      uint32 uint64 uintptr`),
  },
  java: {
    lineComment: '//', blockComment: ['/*', '*/'], quotes: '"\'', codeIdents: true,
    numbers: CODE_NUM, operators: CODE_OPS, rules: [DECORATOR],
    keywords: words(`abstract assert boolean break byte case catch char class const continue data default do double else enum extends false final
      finally float for fun if implements import in instanceof int interface is long native new null object override package private protected public
      record return sealed short static super switch synchronized this throw throws transient true try val var void volatile when while`),
  },
  swift: {
    lineComment: '//', blockComment: ['/*', '*/'], quotes: '"\'', codeIdents: true,
    numbers: CODE_NUM, operators: CODE_OPS, rules: [DECORATOR],
    keywords: words(`actor as associatedtype async await break case catch class continue default defer deinit do else enum extension fallthrough false
      fileprivate for func guard if import in init inout internal is let nil open operator private protocol public repeat rethrows return self Self
      some static struct subscript super switch throw throws true try typealias var where while`),
  },
  shell: {
    lineComment: '#', quotes: '"\'`', codeIdents: true, numbers: CODE_NUM, operators: CODE_OPS,
    rules: [{re: /\$(?:\{[^}]+\}|[A-Za-z_]\w*|[0-9?@#*$!-])/y, kind: 'type'}, {re: /--?[A-Za-z0-9][\w-]*/y, kind: 'property'}],
    keywords: words(`break case continue do done elif else esac exit export fi for foreach function if in local param readonly return set then trap
      unset until while FROM RUN CMD COPY ADD ENV WORKDIR EXPOSE ENTRYPOINT ARG`),
  },
  sql: {
    lineComment: '--', blockComment: ['/*', '*/'], quotes: '"\'', codeIdents: true, caseInsensitive: true,
    numbers: CODE_NUM, operators: CODE_OPS,
    keywords: words(`add all alter and as asc begin between by case commit constraint create default delete desc distinct drop else end exists false
      foreign from group having if in index inner insert into is join key left like limit not null offset on or order outer primary references
      replace returning right rollback select set table then transaction true union unique update values view when where with`),
  },
  json: {
    lineComment: '//', quotes: '"', jsonKeys: true,
    numbers: /-?\d+(?:\.\d+)?(?:[eE][+-]?\d+)?/y, operators: '{}[]:,',
    rules: [{re: /(?:true|false|null)\b/y, kind: 'keyword'}],
  },
  css: {
    lineComment: '//', blockComment: ['/*', '*/'], quotes: '"\'',
    numbers: /\d+(?:\.\d+)?(?:px|rem|em|vh|vw|%|s|ms|deg|fr)?\b/y, operators: '{}:;,()',
    rules: [{re: /@[\w-]+/y, kind: 'keyword'}, {re: /#[0-9a-fA-F]{3,8}\b/y, kind: 'number'}, {re: /([a-zA-Z_-][\w-]*)(\s*:)/y, groups: ['property', 'operator']}],
  },
  html: {blockComment: ['<!--', '-->'], rules: [{re: /(<\/?)([\w:.-]+)([^>]*?)(\/?>|$)/y, emit: emitHtmlTag}]},
  yaml: {
    lineComment: '#', quotes: '"\'', numbers: /-?\d+(?:\.\d+)?\b/y,
    lineStart: [{
      re: /(\s*(?:-\s+)?)([\w./-]+)(:)(\s*)/y,
      emit: ([lead = '', key = '', colon = '', space = '']) => [
        {text: lead, kind: lead.includes('-') ? 'operator' : 'plain'},
        {text: key, kind: 'property'}, {text: colon, kind: 'operator'}, {text: space, kind: 'plain'},
      ],
    }],
    rules: [{re: /(?:true|false|null|yes|no)\b/iy, kind: 'keyword'}],
  },
  toml: {
    lineComment: '#', quotes: '"\'', numbers: /-?\d+(?:\.\d+)?\b/y,
    lineStart: [{re: /(\s*)(\[+[^\]]+\]+)/y, groups: ['plain', 'type']}, {re: /(\s*)([\w.-]+)(\s*=\s*)/y, groups: ['plain', 'property', 'operator']}],
    rules: [{re: /(?:true|false|null|yes|no)\b/iy, kind: 'keyword'}],
  },
  markdown: {
    md: true,
    lineStart: [{re: /\s*(?:[-*+]|\d+[.)])\s+/y, kind: 'operator'}],
    rules: [{re: /`[^`]+`/y, kind: 'string'}, {re: /\*\*[^*]+\*\*/y, kind: 'type'}, {re: /\[[^\]]+\]\([^)]+\)/y, kind: 'function'}],
  },
};

type LexState = {blockEnd: string | null; blockKind: TokenKind; mdFence: boolean};
type Cursor = {line: string; i: number; spec: LangSpec; state: LexState; out: Token[]};

function push(out: Token[], text: string, kind: TokenKind) {
  if (!text) return;
  const last = out.at(-1);
  if (last?.kind === kind) last.text += text;
  else out.push({text, kind});
}

function readQuoted(line: string, start: number, quote: string): number {
  for (let i = start + 1; i < line.length; i++) {
    if (line[i] === '\\') i++;
    else if (line[i] === quote) return i + 1;
  }
  return line.length;
}

const IDENT_RE = /[A-Za-z_$][A-Za-z0-9_$]*/y;
const IDENT_NO_DOLLAR = /[A-Za-z_][A-Za-z0-9_]*/y;

function applyRules(rules: readonly ExtraRule[] | undefined, line: string, i: number, out: Token[]): number {
  for (const rule of rules ?? []) {
    rule.re.lastIndex = i;
    const m = rule.re.exec(line);
    if (!m) continue;
    if ('kind' in rule) push(out, m[0], rule.kind);
    else if ('groups' in rule) for (const [idx, kind] of rule.groups.entries()) push(out, m[idx + 1] ?? '', kind);
    else for (const tok of rule.emit(m.slice(1))) push(out, tok.text, tok.kind);
    return i + m[0].length;
  }
  return -1;
}

function scanDelimited(cur: Cursor, delim: string, kind: TokenKind, skipOpen: number): number {
  const end = cur.line.indexOf(delim, cur.i + skipOpen);
  if (end < 0) {
    cur.state.blockEnd = delim;
    cur.state.blockKind = kind;
    push(cur.out, cur.line.slice(cur.i), kind);
    return cur.line.length;
  }
  const after = end + delim.length;
  push(cur.out, cur.line.slice(cur.i, after), kind);
  cur.state.blockEnd = null;
  return after;
}

function classifyIdent(word: string, prev: string, next: string, spec: LangSpec): TokenKind {
  const lookup = spec.caseInsensitive ? word.toLowerCase() : word;
  if (spec.keywords?.has(lookup)) return 'keyword';
  if (spec.builtins?.has(word)) return 'type';
  if (next === '(') return 'function';
  if (/^[A-Z]/.test(word) && !word.includes('$') && /[a-z]/.test(word)) return 'type';
  return prev === '.' ? 'property' : 'plain';
}

function scanIdent(cur: Cursor): number {
  if (!cur.spec.codeIdents) return -1;
  const re = cur.spec.dollarIdent ? IDENT_RE : IDENT_NO_DOLLAR;
  re.lastIndex = cur.i;
  const m = re.exec(cur.line);
  if (!m) return -1;
  const word = m[0];
  const nextIdx = cur.i + word.length;
  const prev = cur.i > 0 ? cur.line.slice(cur.i - 1, cur.i) : '';
  const next = cur.line.slice(nextIdx, nextIdx + 1);
  if (cur.spec.jsxTags && (prev === '<' || (prev === '/' && cur.line.slice(cur.i - 2, cur.i - 1) === '<'))) {
    push(cur.out, word, /^[A-Z]/.test(word) ? 'type' : 'tag');
    return nextIdx;
  }
  if (cur.spec.rustMacros && next === '!') {
    push(cur.out, `${word}!`, 'function');
    return nextIdx + 1;
  }
  push(cur.out, word, classifyIdent(word, prev, next, cur.spec));
  return nextIdx;
}

function scanCommentOrTriple(cur: Cursor): number {
  const {line, i, spec, state, out} = cur;
  if (state.blockEnd) return scanDelimited(cur, state.blockEnd, state.blockKind, 0);
  if (spec.lineComment && line.startsWith(spec.lineComment, i)) {
    push(out, line.slice(i), 'comment');
    return line.length;
  }
  if (spec.blockComment && line.startsWith(spec.blockComment[0], i)) {
    return scanDelimited(cur, spec.blockComment[1], 'comment', spec.blockComment[0].length);
  }
  const ch = line.slice(i, i + 1);
  if (spec.tripleQuotes && (ch === '"' || ch === "'") && line.startsWith(ch.repeat(3), i)) {
    return scanDelimited(cur, ch.repeat(3), 'string', 3);
  }
  return -1;
}

function scanStep(cur: Cursor): number {
  const commentEnd = scanCommentOrTriple(cur);
  if (commentEnd >= 0) return commentEnd;
  const {line, i, spec, out} = cur;
  const ruleEnd = applyRules(spec.rules, line, i, out);
  if (ruleEnd > i) return ruleEnd;
  const ch = line.slice(i, i + 1);
  if (spec.quotes?.includes(ch)) {
    const end = readQuoted(line, i, ch);
    push(out, line.slice(i, end), spec.jsonKeys && line.slice(end).trimStart().startsWith(':') ? 'property' : 'string');
    return end;
  }
  if (spec.numbers && (i === 0 || !/[A-Za-z0-9_$]/.test(line.slice(i - 1, i)))) {
    spec.numbers.lastIndex = i;
    const m = spec.numbers.exec(line);
    if (m) {
      push(out, m[0], 'number');
      return i + m[0].length;
    }
  }
  const identEnd = scanIdent(cur);
  if (identEnd > i) return identEnd;
  push(out, ch, spec.operators?.includes(ch) ? 'operator' : 'plain');
  return i + 1;
}

const MAX_HIGHLIGHT_LINES = 2500;
const MAX_TOKENIZE_LINE = 2000;

function tokenizeOneLine(line: string, lang: Language, state: LexState): Token[] {
  if (!line) return [];
  if (lang === 'plain' || line.length > MAX_TOKENIZE_LINE) return [{text: line, kind: 'plain'}];
  const spec = SPECS[lang];
  if (spec.md) {
    if (/^\s*```/.test(line)) {
      state.mdFence = !state.mdFence;
      return [{text: line, kind: 'comment'}];
    }
    if (state.mdFence) return [{text: line, kind: 'string'}];
    if (/^\s{0,3}#{1,6}\s/.test(line)) return [{text: line, kind: 'keyword'}];
    if (/^\s*>/.test(line)) return [{text: line, kind: 'comment'}];
  }
  const out: Token[] = [];
  const start = state.blockEnd ? 0 : Math.max(0, applyRules(spec.lineStart, line, 0, out));
  const cur: Cursor = {line, i: start, spec, state, out};
  while (cur.i < line.length) cur.i = scanStep(cur);
  return out;
}

/** Fast single-line syntax tokenizer (avoids array/newline split overhead when highlighting diff lines). */
export function tokenizeLine(line: string, lang: Language): Token[] {
  return tokenizeOneLine(line, lang, {blockEnd: null, blockKind: 'comment', mdFence: false});
}

/** Tokenizes a full text buffer into per-line syntax token arrays, preserving multi-line comments and blocks. */
export function tokenizeCode(source: string, lang: Language): Token[][] {
  const lines = (source.includes('\r') ? source.replace(/\r\n?/g, '\n') : source).split('\n');
  const state: LexState = {blockEnd: null, blockKind: 'comment', mdFence: false};
  // Skip tokenizing minified ultra-long lines or lines deep into massive files so rendering never stalls.
  return lines.map((line, index) => (index >= MAX_HIGHLIGHT_LINES ? [{text: line, kind: 'plain'}] : tokenizeOneLine(line, lang, state)));
}
