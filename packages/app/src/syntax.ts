/**
 * Lightweight, zero-dependency syntax tokenizer for the in-app file viewer and fenced code blocks.
 * Pure TypeScript so it runs identically on macOS, Windows, web, and Node tests.
 */

export type TokenKind =
  | 'plain'
  | 'keyword'
  | 'string'
  | 'comment'
  | 'number'
  | 'type'
  | 'function'
  | 'property'
  | 'operator'
  | 'tag';

export type Token = {text: string; kind: TokenKind};

export type SyntaxPalette = {
  text: string;
  synKeyword: string;
  synString: string;
  synComment: string;
  synNumber: string;
  synType: string;
  synFunction: string;
  synProperty: string;
  synOperator: string;
  synTag: string;
};

/** Maps a syntax token kind to its theme palette colour from `colors.ts`. */
export function tokenColor(kind: TokenKind, palette: SyntaxPalette): string {
  switch (kind) {
    case 'keyword': return palette.synKeyword;
    case 'string': return palette.synString;
    case 'comment': return palette.synComment;
    case 'number': return palette.synNumber;
    case 'type': return palette.synType;
    case 'function': return palette.synFunction;
    case 'property': return palette.synProperty;
    case 'operator': return palette.synOperator;
    case 'tag': return palette.synTag;
    default: return palette.text;
  }
}

export type Language =
  | 'ts'
  | 'js'
  | 'rust'
  | 'python'
  | 'json'
  | 'markdown'
  | 'css'
  | 'html'
  | 'c'
  | 'go'
  | 'java'
  | 'swift'
  | 'shell'
  | 'yaml'
  | 'toml'
  | 'sql'
  | 'plain';

export const LANGUAGE_LABELS: Record<Language, string> = {
  ts: 'TypeScript',
  js: 'JavaScript',
  rust: 'Rust',
  python: 'Python',
  json: 'JSON',
  markdown: 'Markdown',
  css: 'CSS',
  html: 'HTML / XML',
  c: 'C / C++',
  go: 'Go',
  java: 'Java',
  swift: 'Swift',
  shell: 'Shell',
  yaml: 'YAML',
  toml: 'TOML',
  sql: 'SQL',
  plain: 'Plain text',
};

export type FileRef = {path: string; line?: number; endLine?: number};

/** Extracts file path and optional line / line range from references like `src/engine.rs:120`, `App.tsx:42:8`, or `README.md#L10-L24`. */
export function parseFileRef(raw: string): FileRef {
  const trimmed = raw.trim();
  const hash = /^(.*?)#L(\d+)(?:-L?(\d+))?$/i.exec(trimmed);
  if (hash && hash[1]) {
    const line = Number(hash[2]);
    const endLine = hash[3] ? Number(hash[3]) : undefined;
    return {
      path: hash[1],
      line: line > 0 ? line : undefined,
      endLine: endLine && endLine >= line ? endLine : undefined,
    };
  }
  const colon = /^(.*?):(\d+)(?::(\d+))?$/.exec(trimmed);
  if (colon && colon[1]) {
    const line = Number(colon[2]);
    return {path: colon[1], line: line > 0 ? line : undefined};
  }
  return {path: trimmed};
}

/** The endings of the files agents name. A bare `name.ext` is a file only with one of them: `event.type` has the
 * same shape. */
const ENDING = /\.(?:[cm]?[jt]sx?|json[c5]?|rs|pyi?|ipynb|rb|go|java|kts?|gradle|swift|storyboard|xib|mm?|[ch](?:pp|xx)?|cc|hh|inl|def|asm|s|cs|s?css|sass|less|html?|xaml|xml|svg|mdx?|txt|tex|rst|toml|ya?ml|lock|sh|bash|zsh|fish|ps1|psm1|bat|cmd|sql|sqlite|db|ini|conf|cfg|env|plist|proto|vue|svelte|php|lua|dart|zig|ex|exs|erl|hs|ml|r|jl|graphql|gql|prisma|tf|hcl|nix|cmake|dockerfile|csv|log|png|jpe?g|gif|webp|bmp|ico|icns|mp4|m4v|mov|webm|pdf|pptx?|docx?|xlsx?|od[tsp]|tsv|zip|gz|dmg|wasm|map|csproj|vcxproj|sln|props|targets|appxmanifest|wapproj|rc|entitlements|pbxproj|xcconfig|xcodeproj)$/i;
/** Files that have no such ending, and dot-directories excluded when matching dotfiles. */
const KNOWN = /^(?:Makefile|Dockerfile|LICENSE|README|CHANGELOG|Gemfile|Podfile|Justfile|Rakefile|Procfile|Vagrantfile|Brewfile|CODEOWNERS|NOTICE|AUTHORS)$/;
const DOTFILE = /^\.[A-Za-z][\w.-]*$/;
const DOT_DIR = /^\.(?:git|github|gitlab|vscode|idea|cargo|venv|next|nuxt|expo|cache|turbo|gradle|mvn)$/i;

const NAMES_FILE_CACHE = new Map<string, boolean>();
const MAX_NAMES_FILE_CACHE = 1024;

/**
 * Whether a piece of inline code names a file (not a folder), which is drawn in link colour and opens in the file
 * viewer when clicked: a path (`src/engine.rs:120`, `packages/app/src/App.tsx`), or a file's name (`App.tsx`,
 * `.gitignore`, `Makefile`). Bare folder paths, globs, commands, options, addresses and expressions are not.
 */
export function namesFile(code: string): boolean {
  if (!code) return false;
  const cached = NAMES_FILE_CACHE.get(code);
  if (cached !== undefined) {
    NAMES_FILE_CACHE.delete(code);
    NAMES_FILE_CACHE.set(code, cached);
    return cached;
  }
  const result = computeNamesFile(code);
  if (NAMES_FILE_CACHE.size >= MAX_NAMES_FILE_CACHE) {
    const oldest = NAMES_FILE_CACHE.keys().next().value;
    if (oldest !== undefined) NAMES_FILE_CACHE.delete(oldest);
  }
  NAMES_FILE_CACHE.set(code, result);
  return result;
}

/** The endings of documents, whose names often hold spaces and letters of any alphabet. */
const DOCUMENT = /\.(?:pdf|pptx?|docx?|xlsx?|od[tps]|csv|tsv|png|jpe?g|gif|webp|svg|bmp|mp4|m4v|mov|webm|html?|md)$/i;

/** First words that make text with spaces a command about a file rather than the file's name. */
const COMMAND = /^(?:awk|bash|cat|cd|chmod|code|convert|cp|curl|diff|echo|file|find|git|grep|head|less|libreoffice|ls|make|mkdir|mv|nano|node|npm|npx|open|pandoc|pdflatex|pdftoppm|pdftotext|python3?|rm|run|sed|see|sh|soffice|start|tail|tar|touch|unzip|vim|wget|xdg-open|zip|zsh)$/i;

/** A document's name or path with spaces or accented letters. With spaces it must not read as a command: a path from the
 * root or home, or else not starting with a command's name, and never holding an option or a second path. */
function namesDocument(code: string): boolean {
  if (!DOCUMENT.test(code) || !/^(?:[A-Za-z]:)?[\p{L}\p{M}\p{N}_.~\/\\+\- ()\[\]',&]+$/u.test(code)) return false;
  if (code[0] === '-' || code.trim() !== code) return false;
  if (!code.includes(' ')) return true;
  if (/ (?:-|\/|~\/|\.{1,2}\/|& )/.test(code)) return false;
  return /^(?:[A-Za-z]:|~?\/|\.{1,2}\/)/.test(code) || !COMMAND.test(code.slice(0, code.indexOf(' ')));
}

/** The address of a Markdown link, from what stands between its parentheses: a title after it is left out, a
 * document's path may hold spaces (bare, in `<>` or as `%20`), and `file://` is dropped. */
export function linkAddress(inside: string): string {
  const whole = inside.trim();
  const angled = /^<([^>]*)>/.exec(whole)?.[1];
  let address = angled ?? (DOCUMENT.test(whole) && !/["']\S*\s/.test(whole) && !/^[a-z]{2,}:(?!\/\/\/)/i.test(whole) ? whole : whole.split(/\s/)[0]);
  if (/^(?:[a-z]{2,}:)/i.test(address) && !/^file:\/\//i.test(address)) return address;
  address = address.replace(/^file:\/\/(?=\/)/i, '');
  if (address.includes('%')) {
    try { address = decodeURIComponent(address); } catch {}
  }
  return address;
}

const CODED_LINK = /^!?\[([^\]\n]+)\]\(([^\n]+)\)$/;

/** A Markdown link that a model put in backticks whole, as `[notes.md](file:///Users/me/notes.md)`, when it leads to a
 * file: what it says, and the path. Any other code stays code. */
export function codedFileLink(code: string): {label: string; path: string} | null {
  if (code.charCodeAt(code.length - 1) !== 41) return null;
  const link = CODED_LINK.exec(code);
  if (!link) return null;
  const path = linkAddress(link[2]);
  return !/^[a-z]{2,}:/i.test(path) && namesFile(path) ? {label: link[1], path} : null;
}

function computeNamesFile(code: string): boolean {
  if (namesDocument(parseFileRef(code).path)) return true;
  if (code.charCodeAt(0) === 45 || code.indexOf(' ') >= 0 || code.indexOf('*') >= 0) return false;
  const suffix = /(?::\d+){1,2}$|#L\d+(?:-L?\d+)?$/i.exec(code);
  const name = suffix ? code.slice(0, suffix.index) : code;
  if (!name) return false;
  const lastCode = name.charCodeAt(name.length - 1);
  if (lastCode === 47 || lastCode === 92) return false;
  if (!/^(?:[A-Za-z]:)?[\w.~/\\+-]+$/.test(name) || name.charCodeAt(0) === 45) return false;
  const slash = Math.max(name.lastIndexOf('/'), name.lastIndexOf('\\'));
  const base = slash >= 0 ? name.slice(slash + 1) : name;
  if (!base || base === '.' || base === '..') return false;
  if (ENDING.test(base) || KNOWN.test(base)) return true;
  if (DOTFILE.test(base) && !DOT_DIR.test(base)) return true;
  return !!suffix && slash >= 0 && /[A-Za-z]/.test(base);
}

const EXT_MAP: Record<string, Language> = {
  ts: 'ts', tsx: 'ts', mts: 'ts', cts: 'ts', typescript: 'ts',
  js: 'js', jsx: 'js', mjs: 'js', cjs: 'js', javascript: 'js',
  rs: 'rust', rust: 'rust',
  py: 'python', pyi: 'python', python: 'python',
  json: 'json', jsonc: 'json', json5: 'json',
  md: 'markdown', mdx: 'markdown', markdown: 'markdown',
  css: 'css', scss: 'css', sass: 'css', less: 'css',
  html: 'html', htm: 'html', xml: 'html', svg: 'html', xaml: 'html', plist: 'html', vue: 'html', svelte: 'html',
  c: 'c', h: 'c', cc: 'c', cpp: 'c', cxx: 'c', hpp: 'c', hh: 'c', m: 'c', mm: 'c', cs: 'c', 'c++': 'c', objc: 'c', csharp: 'c',
  go: 'go', golang: 'go',
  java: 'java', kt: 'java', kts: 'java', kotlin: 'java',
  swift: 'swift',
  sh: 'shell', bash: 'shell', zsh: 'shell', fish: 'shell', ps1: 'shell', psm1: 'shell', bat: 'shell', cmd: 'shell', shell: 'shell', powershell: 'shell',
  yml: 'yaml', yaml: 'yaml',
  toml: 'toml', ini: 'toml', conf: 'toml', cfg: 'toml',
  sql: 'sql',
};

const NAME_MAP: Record<string, Language> = {
  makefile: 'shell',
  dockerfile: 'shell',
  changelog: 'markdown',
  readme: 'markdown',
};

/** Detects a language from either a filename/path (`src/engine.rs`) or a Markdown fence tag (`tsx`, `rust`). */
export function detectLanguage(nameOrLang?: string): Language {
  if (!nameOrLang) return 'plain';
  const cleaned = parseFileRef(nameOrLang).path.trim();
  const base = cleaned.split(/[/\\]/).pop() ?? cleaned;
  const lower = base.toLowerCase();
  if (EXT_MAP[lower]) return EXT_MAP[lower];
  if (NAME_MAP[lower]) return NAME_MAP[lower];
  const dot = lower.lastIndexOf('.');
  if (dot > 0 && dot < lower.length - 1) {
    const ext = lower.slice(dot + 1);
    if (EXT_MAP[ext]) return EXT_MAP[ext];
  }
  return 'plain';
}

const KEYWORDS: Partial<Record<Language, Set<string>>> = {
  ts: new Set([
    'as', 'async', 'await', 'break', 'case', 'catch', 'class', 'const', 'continue', 'debugger', 'declare', 'default',
    'delete', 'do', 'else', 'enum', 'export', 'extends', 'false', 'finally', 'for', 'from', 'function', 'get', 'if',
    'implements', 'import', 'in', 'infer', 'instanceof', 'interface', 'is', 'keyof', 'let', 'module', 'namespace',
    'never', 'new', 'null', 'of', 'override', 'package', 'private', 'protected', 'public', 'readonly', 'return',
    'satisfies', 'set', 'static', 'super', 'switch', 'this', 'throw', 'true', 'try', 'type', 'typeof', 'undefined',
    'unknown', 'var', 'void', 'while', 'with', 'yield',
  ]),
  js: new Set([
    'async', 'await', 'break', 'case', 'catch', 'class', 'const', 'continue', 'debugger', 'default', 'delete', 'do',
    'else', 'export', 'extends', 'false', 'finally', 'for', 'from', 'function', 'get', 'if', 'import', 'in',
    'instanceof', 'let', 'new', 'null', 'of', 'return', 'set', 'static', 'super', 'switch', 'this', 'throw', 'true',
    'try', 'typeof', 'undefined', 'var', 'void', 'while', 'with', 'yield',
  ]),
  rust: new Set([
    'as', 'async', 'await', 'break', 'const', 'continue', 'crate', 'dyn', 'else', 'enum', 'extern', 'false', 'fn',
    'for', 'if', 'impl', 'in', 'let', 'loop', 'match', 'mod', 'move', 'mut', 'pub', 'ref', 'return', 'self', 'Self',
    'static', 'struct', 'super', 'trait', 'true', 'type', 'unsafe', 'use', 'where', 'while',
  ]),
  python: new Set([
    'False', 'None', 'True', 'and', 'as', 'assert', 'async', 'await', 'break', 'class', 'continue', 'def', 'del',
    'elif', 'else', 'except', 'finally', 'for', 'from', 'global', 'if', 'import', 'in', 'is', 'lambda', 'match',
    'nonlocal', 'not', 'or', 'pass', 'raise', 'return', 'try', 'while', 'with', 'yield',
  ]),
  c: new Set([
    'alignas', 'alignof', 'auto', 'bool', 'break', 'case', 'catch', 'char', 'class', 'co_await', 'co_return',
    'co_yield', 'const', 'consteval', 'constexpr', 'continue', 'default', 'delete', 'do', 'double', 'else', 'enum',
    'explicit', 'export', 'extern', 'false', 'final', 'float', 'for', 'friend', 'goto', 'if', 'inline', 'int',
    'interface', 'long', 'mutable', 'namespace', 'new', 'noexcept', 'null', 'nullptr', 'operator', 'override',
    'private', 'protected', 'public', 'register', 'reinterpret_cast', 'return', 'short', 'signed', 'sizeof', 'static',
    'static_cast', 'struct', 'switch', 'template', 'this', 'throw', 'true', 'try', 'typedef', 'typename', 'union',
    'unsigned', 'using', 'virtual', 'void', 'volatile', 'while',
  ]),
  go: new Set([
    'break', 'case', 'chan', 'const', 'continue', 'default', 'defer', 'else', 'fallthrough', 'false', 'for', 'func',
    'go', 'goto', 'if', 'import', 'interface', 'iota', 'map', 'nil', 'package', 'range', 'return', 'select', 'struct',
    'switch', 'true', 'type', 'var',
  ]),
  java: new Set([
    'abstract', 'assert', 'boolean', 'break', 'byte', 'case', 'catch', 'char', 'class', 'const', 'continue', 'data',
    'default', 'do', 'double', 'else', 'enum', 'extends', 'false', 'final', 'finally', 'float', 'for', 'fun', 'if',
    'implements', 'import', 'in', 'instanceof', 'int', 'interface', 'is', 'long', 'native', 'new', 'null', 'object',
    'override', 'package', 'private', 'protected', 'public', 'record', 'return', 'sealed', 'short', 'static', 'super',
    'switch', 'synchronized', 'this', 'throw', 'throws', 'transient', 'true', 'try', 'val', 'var', 'void', 'volatile',
    'when', 'while',
  ]),
  swift: new Set([
    'actor', 'as', 'associatedtype', 'async', 'await', 'break', 'case', 'catch', 'class', 'continue', 'default',
    'defer', 'deinit', 'do', 'else', 'enum', 'extension', 'fallthrough', 'false', 'fileprivate', 'for', 'func',
    'guard', 'if', 'import', 'in', 'init', 'inout', 'internal', 'is', 'let', 'nil', 'open', 'operator', 'private',
    'protocol', 'public', 'repeat', 'rethrows', 'return', 'self', 'Self', 'some', 'static', 'struct', 'subscript',
    'super', 'switch', 'throw', 'throws', 'true', 'try', 'typealias', 'var', 'where', 'while',
  ]),
  shell: new Set([
    'break', 'case', 'continue', 'do', 'done', 'elif', 'else', 'esac', 'exit', 'export', 'fi', 'for', 'foreach',
    'function', 'if', 'in', 'local', 'param', 'readonly', 'return', 'set', 'then', 'trap', 'unset', 'until', 'while',
    'FROM', 'RUN', 'CMD', 'COPY', 'ADD', 'ENV', 'WORKDIR', 'EXPOSE', 'ENTRYPOINT', 'ARG',
  ]),
  sql: new Set([
    'add', 'all', 'alter', 'and', 'as', 'asc', 'begin', 'between', 'by', 'case', 'commit', 'constraint', 'create',
    'default', 'delete', 'desc', 'distinct', 'drop', 'else', 'end', 'exists', 'false', 'foreign', 'from', 'group',
    'having', 'if', 'in', 'index', 'inner', 'insert', 'into', 'is', 'join', 'key', 'left', 'like', 'limit', 'not',
    'null', 'offset', 'on', 'or', 'order', 'outer', 'primary', 'references', 'replace', 'returning', 'right',
    'rollback', 'select', 'set', 'table', 'then', 'transaction', 'true', 'union', 'unique', 'update', 'values',
    'view', 'when', 'where', 'with',
  ]),
};

const BUILTIN_TYPES: Partial<Record<Language, Set<string>>> = {
  ts: new Set(['string', 'number', 'boolean', 'bigint', 'symbol', 'any', 'void', 'never', 'unknown', 'object']),
  rust: new Set(['bool', 'char', 'str', 'i8', 'i16', 'i32', 'i64', 'i128', 'isize', 'u8', 'u16', 'u32', 'u64', 'u128', 'usize', 'f32', 'f64', 'Option', 'Result', 'Vec', 'String', 'Box', 'Arc', 'Rc', 'Path', 'PathBuf']),
  go: new Set(['any', 'bool', 'byte', 'comparable', 'complex64', 'complex128', 'error', 'float32', 'float64', 'int', 'int8', 'int16', 'int32', 'int64', 'rune', 'string', 'uint', 'uint8', 'uint16', 'uint32', 'uint64', 'uintptr']),
  python: new Set(['int', 'float', 'str', 'bool', 'bytes', 'list', 'dict', 'set', 'tuple', 'object', 'type']),
};

type LexState = {
  blockComment: boolean;
  htmlComment: boolean;
  tripleQuote: '"' | "'" | null;
  mdFence: boolean;
};

const F_IDENT_START = 1; // A-Za-z_
const F_IDENT = 2;       // A-Za-z0-9_$
const F_CODE_OP = 4;     // +-*/%=<>!&|^~?:;,.
const F_JSON_OP = 8;     // {}[]:,
const F_CSS_OP = 16;     // {}:;,()
const F_YT_BOUND = 32;   // \s,[\]=:

const CHAR_FLAGS = new Uint8Array(128);
for (let c = 65; c <= 90; c++) CHAR_FLAGS[c] |= F_IDENT_START | F_IDENT;
for (let c = 97; c <= 122; c++) CHAR_FLAGS[c] |= F_IDENT_START | F_IDENT;
for (let c = 48; c <= 57; c++) CHAR_FLAGS[c] |= F_IDENT;
CHAR_FLAGS[95] |= F_IDENT_START | F_IDENT; // _
CHAR_FLAGS[36] |= F_IDENT;                 // $
for (const ch of '+-*/%=<>!&|^~?:;,.') CHAR_FLAGS[ch.charCodeAt(0)] |= F_CODE_OP;
for (const ch of '{}[]:,') CHAR_FLAGS[ch.charCodeAt(0)] |= F_JSON_OP;
for (const ch of '{}:;,()') CHAR_FLAGS[ch.charCodeAt(0)] |= F_CSS_OP;
for (const ch of ' \t\r\n,[]=:') CHAR_FLAGS[ch.charCodeAt(0)] |= F_YT_BOUND;

const RE_JSON_NUM = /-?\d+(?:\.\d+)?(?:[eE][+-]?\d+)?/y;
const RE_JSON_KW = /(?:true|false|null)\b/y;
const RE_MD_LINK = /\[[^\]]+\]\([^)]+\)/y;
const RE_HTML_TAG = /<\/?[\w:.-]+/y;
const RE_HTML_ATTR = /[\w:.-]+/y;
const RE_CSS_AT = /@[\w-]+/y;
const RE_CSS_HEX = /#[0-9a-fA-F]{3,8}\b/y;
const RE_CSS_PROP = /([a-zA-Z_-][\w-]*)(\s*:)/y;
const RE_CSS_NUM = /\d+(?:\.\d+)?(?:px|rem|em|vh|vw|%|s|ms|deg|fr)?\b/y;
const RE_YT_NUM = /-?\d+(?:\.\d+)?\b/y;
const RE_YT_KW = /(?:true|false|null|yes|no)\b/iy;
const RE_C_DIR = /#\s*[a-zA-Z_]\w*/y;
const RE_DECORATOR = /@[A-Za-z_][\w.]*/y;
const RE_SH_VAR = /\$(?:\{[^}]+\}|[A-Za-z_]\w*|[0-9?@#*$!-])/y;
const RE_SH_FLAG = /--?[A-Za-z0-9][\w-]*/y;
const RE_RS_CHAR = /'(?:\\.|[^'\\])'/y;
const RE_RS_LIFE = /'[A-Za-z_]\w*/y;
const RE_CODE_NUM = /(?:0[xX][0-9a-fA-F_]+|0[bB][01_]+|0[oO][0-7_]+|\d[\d_]*(?:\.\d[\d_]*)?(?:[eE][+-]?\d+)?(?:[uif](?:8|16|32|64|128|size)|[fFdDlLuUn])?)/y;

function execAt(re: RegExp, line: string, index: number): RegExpExecArray | null {
  re.lastIndex = index;
  return re.exec(line);
}

function isAllWhitespaceBefore(line: string, end: number): boolean {
  for (let j = 0; j < end; j++) {
    const c = line.charCodeAt(j);
    if (c !== 32 && c !== 9 && c !== 13 && c !== 12 && c !== 11 && c !== 0xa0) return false;
  }
  return true;
}

function pushToken(out: Token[], text: string, kind: TokenKind) {
  if (!text) return;
  const last = out[out.length - 1];
  if (last && last.kind === kind) last.text += text;
  else out.push({text, kind});
}

function readString(line: string, start: number, quoteCode: number): number {
  const len = line.length;
  let i = start + 1;
  while (i < len) {
    const c = line.charCodeAt(i);
    if (c === 92 && i + 1 < len) { i += 2; continue; }
    if (c === quoteCode) return i + 1;
    i++;
  }
  return len;
}

function tokenizeJson(line: string): Token[] {
  const out: Token[] = [];
  const len = line.length;
  let i = 0;
  let plainStart = -1;
  const flushPlain = (end: number) => {
    if (plainStart >= 0) { pushToken(out, line.slice(plainStart, end), 'plain'); plainStart = -1; }
  };
  while (i < len) {
    const code = line.charCodeAt(i);
    if (code === 47 && line.charCodeAt(i + 1) === 47) {
      flushPlain(i);
      pushToken(out, line.slice(i), 'comment');
      return out;
    }
    if (code === 34) {
      flushPlain(i);
      const end = readString(line, i, 34);
      let rest = end;
      while (rest < len && (line.charCodeAt(rest) === 32 || line.charCodeAt(rest) === 9)) rest++;
      pushToken(out, line.slice(i, end), line.charCodeAt(rest) === 58 ? 'property' : 'string');
      i = end;
      continue;
    }
    if ((code >= 48 && code <= 57) || (code === 45 && i + 1 < len && line.charCodeAt(i + 1) >= 48 && line.charCodeAt(i + 1) <= 57)) {
      const m = execAt(RE_JSON_NUM, line, i);
      if (m) { flushPlain(i); pushToken(out, m[0], 'number'); i += m[0].length; continue; }
    }
    if (code === 116 || code === 102 || code === 110) {
      const m = execAt(RE_JSON_KW, line, i);
      if (m) { flushPlain(i); pushToken(out, m[0], 'keyword'); i += m[0].length; continue; }
    }
    if (code < 128 && (CHAR_FLAGS[code] & F_JSON_OP)) {
      flushPlain(i);
      pushToken(out, line[i], 'operator');
      i++;
      continue;
    }
    if (plainStart < 0) plainStart = i;
    i++;
  }
  flushPlain(len);
  return out;
}

function tokenizeMarkdown(line: string, state: LexState): Token[] {
  const out: Token[] = [];
  if (/^\s*```/.test(line)) {
    state.mdFence = !state.mdFence;
    pushToken(out, line, 'comment');
    return out;
  }
  if (state.mdFence) {
    pushToken(out, line, 'string');
    return out;
  }
  if (/^\s{0,3}#{1,6}\s/.test(line)) {
    pushToken(out, line, 'keyword');
    return out;
  }
  if (/^\s*>/.test(line)) {
    pushToken(out, line, 'comment');
    return out;
  }
  const m = /^(\s*(?:[-*+]|\d+[.)])\s+)(.*)$/.exec(line);
  let i = 0;
  if (m) {
    pushToken(out, m[1], 'operator');
    i = m[1].length;
  }
  const len = line.length;
  let plainStart = -1;
  const flushPlain = (end: number) => {
    if (plainStart >= 0) { pushToken(out, line.slice(plainStart, end), 'plain'); plainStart = -1; }
  };
  while (i < len) {
    const code = line.charCodeAt(i);
    if (code === 96) {
      const end = line.indexOf('`', i + 1);
      if (end > i) {
        flushPlain(i);
        pushToken(out, line.slice(i, end + 1), 'string');
        i = end + 1;
        continue;
      }
    }
    if (code === 42 && line.charCodeAt(i + 1) === 42) {
      const end = line.indexOf('**', i + 2);
      if (end > i) {
        flushPlain(i);
        pushToken(out, line.slice(i, end + 2), 'type');
        i = end + 2;
        continue;
      }
    }
    if (code === 91) {
      const link = execAt(RE_MD_LINK, line, i);
      if (link) {
        flushPlain(i);
        pushToken(out, link[0], 'function');
        i += link[0].length;
        continue;
      }
    }
    if (plainStart < 0) plainStart = i;
    i++;
  }
  flushPlain(len);
  return out;
}

function tokenizeHtml(line: string, state: LexState): Token[] {
  const out: Token[] = [];
  const len = line.length;
  let i = 0;
  let plainStart = -1;
  const flushPlain = (end: number) => {
    if (plainStart >= 0) { pushToken(out, line.slice(plainStart, end), 'plain'); plainStart = -1; }
  };
  while (i < len) {
    if (state.htmlComment) {
      flushPlain(i);
      const end = line.indexOf('-->', i);
      if (end < 0) { pushToken(out, line.slice(i), 'comment'); return out; }
      pushToken(out, line.slice(i, end + 3), 'comment');
      state.htmlComment = false;
      i = end + 3;
      continue;
    }
    const code = line.charCodeAt(i);
    if (code === 60) {
      if (line.startsWith('<!--', i)) {
        flushPlain(i);
        state.htmlComment = true;
        const end = line.indexOf('-->', i + 4);
        if (end < 0) { pushToken(out, line.slice(i), 'comment'); return out; }
        pushToken(out, line.slice(i, end + 3), 'comment');
        state.htmlComment = false;
        i = end + 3;
        continue;
      }
      const tag = execAt(RE_HTML_TAG, line, i);
      if (tag) {
        flushPlain(i);
        const closing = tag[0].charCodeAt(1) === 47;
        pushToken(out, closing ? '</' : '<', 'operator');
        pushToken(out, tag[0].slice(closing ? 2 : 1), 'tag');
        i += tag[0].length;
        // Scan attributes until > or end of line.
        while (i < len && line.charCodeAt(i) !== 62) {
          const ac = line.charCodeAt(i);
          if (ac === 47 && line.charCodeAt(i + 1) === 62) {
            flushPlain(i);
            pushToken(out, '/>', 'operator');
            i += 2;
            break;
          }
          if (ac === 34 || ac === 39) {
            flushPlain(i);
            const end = readString(line, i, ac);
            pushToken(out, line.slice(i, end), 'string');
            i = end;
            continue;
          }
          const attr = execAt(RE_HTML_ATTR, line, i);
          if (attr) {
            flushPlain(i);
            pushToken(out, attr[0], 'property');
            i += attr[0].length;
            continue;
          }
          if (ac === 61) {
            flushPlain(i);
            pushToken(out, '=', 'operator');
          } else if (plainStart < 0) {
            plainStart = i;
          }
          i++;
        }
        flushPlain(i);
        if (i < len && line.charCodeAt(i) === 62) { pushToken(out, '>', 'operator'); i++; }
        continue;
      }
    }
    if (plainStart < 0) plainStart = i;
    i++;
  }
  flushPlain(len);
  return out;
}

function tokenizeCss(line: string, state: LexState): Token[] {
  const out: Token[] = [];
  const len = line.length;
  let i = 0;
  let plainStart = -1;
  const flushPlain = (end: number) => {
    if (plainStart >= 0) { pushToken(out, line.slice(plainStart, end), 'plain'); plainStart = -1; }
  };
  while (i < len) {
    if (state.blockComment) {
      flushPlain(i);
      const end = line.indexOf('*/', i);
      if (end < 0) { pushToken(out, line.slice(i), 'comment'); return out; }
      pushToken(out, line.slice(i, end + 2), 'comment');
      state.blockComment = false;
      i = end + 2;
      continue;
    }
    const code = line.charCodeAt(i);
    if (code === 47) {
      const next = line.charCodeAt(i + 1);
      if (next === 42) {
        flushPlain(i);
        state.blockComment = true;
        const end = line.indexOf('*/', i + 2);
        if (end < 0) { pushToken(out, line.slice(i), 'comment'); return out; }
        pushToken(out, line.slice(i, end + 2), 'comment');
        state.blockComment = false;
        i = end + 2;
        continue;
      }
      if (next === 47) {
        flushPlain(i);
        pushToken(out, line.slice(i), 'comment');
        return out;
      }
    }
    if (code === 34 || code === 39) {
      flushPlain(i);
      const end = readString(line, i, code);
      pushToken(out, line.slice(i, end), 'string');
      i = end;
      continue;
    }
    if (code === 64) {
      const m = execAt(RE_CSS_AT, line, i);
      if (m) { flushPlain(i); pushToken(out, m[0], 'keyword'); i += m[0].length; continue; }
    }
    if (code === 35) {
      const hex = execAt(RE_CSS_HEX, line, i);
      if (hex) { flushPlain(i); pushToken(out, hex[0], 'number'); i += hex[0].length; continue; }
    }
    if ((code < 128 && (CHAR_FLAGS[code] & F_IDENT_START)) || code === 45) {
      const prop = execAt(RE_CSS_PROP, line, i);
      if (prop) {
        flushPlain(i);
        pushToken(out, prop[1], 'property');
        pushToken(out, prop[2], 'operator');
        i += prop[0].length;
        continue;
      }
    }
    if (code >= 48 && code <= 57) {
      const num = execAt(RE_CSS_NUM, line, i);
      if (num) {
        flushPlain(i);
        pushToken(out, num[0], 'number');
        i += num[0].length;
        continue;
      }
    }
    if (code < 128 && (CHAR_FLAGS[code] & F_CSS_OP)) {
      flushPlain(i);
      pushToken(out, line[i], 'operator');
      i++;
      continue;
    }
    if (plainStart < 0) plainStart = i;
    i++;
  }
  flushPlain(len);
  return out;
}

function tokenizeYamlToml(line: string, lang: 'yaml' | 'toml'): Token[] {
  const out: Token[] = [];
  const trimmed = line.trimStart();
  const lead = line.slice(0, line.length - trimmed.length);
  if (trimmed.startsWith('#')) {
    pushToken(out, line, 'comment');
    return out;
  }
  if (lang === 'toml' && /^\[+[^\]]+\]+/.test(trimmed)) {
    pushToken(out, lead, 'plain');
    const sec = /^(\[+[^\]]+\]+)(.*)$/.exec(trimmed)!;
    pushToken(out, sec[1], 'type');
    if (sec[2]) pushToken(out, sec[2], sec[2].trimStart().startsWith('#') ? 'comment' : 'plain');
    return out;
  }
  const keyMatch = lang === 'yaml'
    ? /^(\s*(?:-\s+)?)([\w./-]+)(:)(\s*)(.*)$/.exec(line)
    : /^(\s*)([\w.-]+)(\s*=\s*)(.*)$/.exec(line);
  let i = 0;
  if (keyMatch) {
    if (keyMatch[1]) pushToken(out, keyMatch[1], keyMatch[1].includes('-') ? 'operator' : 'plain');
    pushToken(out, keyMatch[2], 'property');
    pushToken(out, keyMatch[3], 'operator');
    i = keyMatch[1].length + keyMatch[2].length + keyMatch[3].length;
    if (lang === 'yaml' && keyMatch[4]) {
      pushToken(out, keyMatch[4], 'plain');
      i += keyMatch[4].length;
    }
  }
  const len = line.length;
  let plainStart = -1;
  const flushPlain = (end: number) => {
    if (plainStart >= 0) { pushToken(out, line.slice(plainStart, end), 'plain'); plainStart = -1; }
  };
  while (i < len) {
    const code = line.charCodeAt(i);
    if (code === 35) { flushPlain(i); pushToken(out, line.slice(i), 'comment'); return out; }
    if (code === 34 || code === 39) {
      flushPlain(i);
      const end = readString(line, i, code);
      pushToken(out, line.slice(i, end), 'string');
      i = end;
      continue;
    }
    const prevBound = i === 0 || (line.charCodeAt(i - 1) < 128 && (CHAR_FLAGS[line.charCodeAt(i - 1)] & F_YT_BOUND) !== 0);
    if (prevBound) {
      if ((code >= 48 && code <= 57) || (code === 45 && i + 1 < len && line.charCodeAt(i + 1) >= 48 && line.charCodeAt(i + 1) <= 57)) {
        const num = execAt(RE_YT_NUM, line, i);
        if (num) { flushPlain(i); pushToken(out, num[0], 'number'); i += num[0].length; continue; }
      }
      if (code === 116 || code === 84 || code === 102 || code === 70 || code === 110 || code === 78 || code === 121 || code === 89) {
        const kw = execAt(RE_YT_KW, line, i);
        if (kw) { flushPlain(i); pushToken(out, kw[0], 'keyword'); i += kw[0].length; continue; }
      }
    }
    if (plainStart < 0) plainStart = i;
    i++;
  }
  flushPlain(len);
  return out;
}

function tokenizeCodeLine(line: string, lang: Language, state: LexState): Token[] {
  const out: Token[] = [];
  const keywords = KEYWORDS[lang];
  const builtins = BUILTIN_TYPES[lang];
  const isTsJs = lang === 'ts' || lang === 'js';
  const isRust = lang === 'rust';
  const isPython = lang === 'python';
  const isShell = lang === 'shell';
  const hashComments = isPython || isShell;
  const dashComments = lang === 'sql';
  const slashComments = !hashComments && !dashComments;
  const blockComments = slashComments || dashComments;
  const hasDecorators = isPython || lang === 'java' || lang === 'swift' || lang === 'ts';
  const backtickStrings = isTsJs || lang === 'go' || isShell;
  const len = line.length;
  let i = 0;
  let plainStart = -1;
  const flushPlain = (end: number) => {
    if (plainStart >= 0) { pushToken(out, line.slice(plainStart, end), 'plain'); plainStart = -1; }
  };

  while (i < len) {
    if (state.blockComment) {
      flushPlain(i);
      const end = line.indexOf('*/', i);
      if (end < 0) { pushToken(out, line.slice(i), 'comment'); return out; }
      pushToken(out, line.slice(i, end + 2), 'comment');
      state.blockComment = false;
      i = end + 2;
      continue;
    }
    if (state.tripleQuote) {
      flushPlain(i);
      const delim = state.tripleQuote === '"' ? '"""' : "'''";
      const end = line.indexOf(delim, i);
      if (end < 0) { pushToken(out, line.slice(i), 'string'); return out; }
      pushToken(out, line.slice(i, end + 3), 'string');
      state.tripleQuote = null;
      i = end + 3;
      continue;
    }

    const code = line.charCodeAt(i);

    // Fast path for whitespace (never starts a non-plain token; batches indentation and gaps).
    if (code === 32 || code === 9) {
      if (plainStart < 0) plainStart = i;
      i++;
      while (i < len && (line.charCodeAt(i) === 32 || line.charCodeAt(i) === 9)) i++;
      continue;
    }

    // Comments
    if (code === 47) {
      const next = line.charCodeAt(i + 1);
      if (slashComments && next === 47) {
        flushPlain(i);
        pushToken(out, line.slice(i), 'comment');
        return out;
      }
      if (blockComments && next === 42) {
        flushPlain(i);
        state.blockComment = true;
        const end = line.indexOf('*/', i + 2);
        if (end < 0) { pushToken(out, line.slice(i), 'comment'); return out; }
        pushToken(out, line.slice(i, end + 2), 'comment');
        state.blockComment = false;
        i = end + 2;
        continue;
      }
    }
    if (hashComments && code === 35) {
      flushPlain(i);
      pushToken(out, line.slice(i), 'comment');
      return out;
    }
    if (dashComments && code === 45 && line.charCodeAt(i + 1) === 45) {
      flushPlain(i);
      pushToken(out, line.slice(i), 'comment');
      return out;
    }

    // C/C++ preprocessor directives and Rust attributes
    if (code === 35) {
      if (lang === 'c' && isAllWhitespaceBefore(line, i)) {
        const dir = execAt(RE_C_DIR, line, i);
        if (dir) { flushPlain(i); pushToken(out, dir[0], 'keyword'); i += dir[0].length; continue; }
      }
      if (isRust && (line.charCodeAt(i + 1) === 91 || (line.charCodeAt(i + 1) === 33 && line.charCodeAt(i + 2) === 91))) {
        flushPlain(i);
        const inner = line.charCodeAt(i + 1) === 33;
        pushToken(out, inner ? '#![' : '#[', 'tag');
        i += inner ? 3 : 2;
        continue;
      }
    }
    // Python decorators & Swift/Java/TS annotations
    if (hasDecorators && code === 64) {
      const dec = execAt(RE_DECORATOR, line, i);
      if (dec) { flushPlain(i); pushToken(out, dec[0], 'tag'); i += dec[0].length; continue; }
    }
    // Shell variables & flags
    if (isShell) {
      if (code === 36) {
        const v = execAt(RE_SH_VAR, line, i);
        if (v) { flushPlain(i); pushToken(out, v[0], 'type'); i += v[0].length; continue; }
      }
      if (code === 45 && (i === 0 || line.charCodeAt(i - 1) === 32)) {
        const flag = execAt(RE_SH_FLAG, line, i);
        if (flag) { flushPlain(i); pushToken(out, flag[0], 'property'); i += flag[0].length; continue; }
      }
    }

    // Python triple-quoted strings
    if (isPython && (code === 34 || code === 39) && line.charCodeAt(i + 1) === code && line.charCodeAt(i + 2) === code) {
      flushPlain(i);
      const quote = code === 34 ? '"' : "'";
      const delim = code === 34 ? '"""' : "'''";
      const end = line.indexOf(delim, i + 3);
      if (end < 0) {
        state.tripleQuote = quote;
        pushToken(out, line.slice(i), 'string');
        return out;
      }
      pushToken(out, line.slice(i, end + 3), 'string');
      i = end + 3;
      continue;
    }

    // Rust lifetimes ('a, 'static) vs char literals ('x', '\n')
    if (isRust && code === 39) {
      const charLit = execAt(RE_RS_CHAR, line, i);
      if (charLit) {
        flushPlain(i);
        pushToken(out, charLit[0], 'string');
        i += charLit[0].length;
        continue;
      }
      const life = execAt(RE_RS_LIFE, line, i);
      if (life) {
        flushPlain(i);
        pushToken(out, life[0], 'type');
        i += life[0].length;
        continue;
      }
    }

    // Quoted strings
    if (code === 34 || code === 39 || (backtickStrings && code === 96)) {
      flushPlain(i);
      const end = readString(line, i, code);
      pushToken(out, line.slice(i, end), 'string');
      i = end;
      continue;
    }

    // Numbers
    if (code >= 48 && code <= 57) {
      const prevCode = i > 0 ? line.charCodeAt(i - 1) : 0;
      if (i === 0 || prevCode >= 128 || !(CHAR_FLAGS[prevCode] & F_IDENT)) {
        const num = execAt(RE_CODE_NUM, line, i);
        if (num) {
          flushPlain(i);
          pushToken(out, num[0], 'number');
          i += num[0].length;
          continue;
        }
      }
    }

    // Identifiers, keywords, types, functions, properties
    if ((code < 128 && (CHAR_FLAGS[code] & F_IDENT_START)) || (isTsJs && code === 36)) {
      const firstUpper = code >= 65 && code <= 90;
      let hasLower = false;
      let hasDollar = code === 36;
      let nextIdx = i + 1;
      while (nextIdx < len) {
        const c = line.charCodeAt(nextIdx);
        if (c >= 128 || !(CHAR_FLAGS[c] & F_IDENT)) break;
        if (c >= 97 && c <= 122) hasLower = true;
        else if (c === 36) hasDollar = true;
        nextIdx++;
      }
      const word = line.slice(i, nextIdx);
      const nextCode = nextIdx < len ? line.charCodeAt(nextIdx) : 0;
      const prevCode = i > 0 ? line.charCodeAt(i - 1) : 0;
      const lookup = dashComments ? word.toLowerCase() : word;

      if (keywords?.has(lookup)) {
        flushPlain(i);
        pushToken(out, word, 'keyword');
      } else if (builtins?.has(word)) {
        flushPlain(i);
        pushToken(out, word, 'type');
      } else if (isTsJs && (prevCode === 60 || (prevCode === 47 && i >= 2 && line.charCodeAt(i - 2) === 60))) {
        flushPlain(i);
        pushToken(out, word, firstUpper ? 'type' : 'tag');
      } else if (nextCode === 40 || (isRust && nextCode === 33)) {
        flushPlain(i);
        if (isRust && nextCode === 33) {
          pushToken(out, `${word}!`, 'function');
          i = nextIdx + 1;
          continue;
        }
        pushToken(out, word, 'function');
      } else if (firstUpper && !hasDollar && hasLower) {
        flushPlain(i);
        pushToken(out, word, 'type');
      } else if (prevCode === 46) {
        flushPlain(i);
        pushToken(out, word, 'property');
      } else {
        if (plainStart < 0) plainStart = i;
      }
      i = nextIdx;
      continue;
    }

    // Operators / punctuation
    if (code < 128 && (CHAR_FLAGS[code] & F_CODE_OP)) {
      flushPlain(i);
      pushToken(out, line[i], 'operator');
      i++;
      continue;
    }

    if (plainStart < 0) plainStart = i;
    i++;
  }
  flushPlain(len);
  return out;
}

const MAX_HIGHLIGHT_LINES = 2500;
const MAX_TOKENIZE_LINE = 2000;
const MAX_TOKENIZE_CACHE = 256;
const TOKENIZE_CACHE = new Map<string, Token[][]>();

function tokenizeOneLine(line: string, lang: Language, state: LexState): Token[] {
  if (!line) return [];
  if (line.length > MAX_TOKENIZE_LINE) return [{text: line, kind: 'plain'}];
  switch (lang) {
    case 'plain': return [{text: line, kind: 'plain'}];
    case 'json': return tokenizeJson(line);
    case 'markdown': return tokenizeMarkdown(line, state);
    case 'html': return tokenizeHtml(line, state);
    case 'css': return tokenizeCss(line, state);
    case 'yaml':
    case 'toml': return tokenizeYamlToml(line, lang);
    default: return tokenizeCodeLine(line, lang, state);
  }
}

/** Fast single-line syntax tokenizer (avoids array/newline split overhead when highlighting diff lines). */
export function tokenizeLine(line: string, lang: Language): Token[] {
  if (!line) return [];
  if (lang === 'plain' || line.length > MAX_TOKENIZE_LINE) return [{text: line, kind: 'plain'}];
  const state: LexState = {blockComment: false, htmlComment: false, tripleQuote: null, mdFence: false};
  return tokenizeOneLine(line, lang, state);
}

/** Tokenizes a full text buffer into per-line syntax token arrays, preserving multi-line comments and blocks. */
export function tokenizeCode(source: string, lang: Language): Token[][] {
  if (lang === 'plain') {
    const normalized = source.indexOf('\r') >= 0 ? source.replace(/\r\n?/g, '\n') : source;
    const lines = normalized.split('\n');
    const out = new Array<Token[]>(lines.length);
    for (let i = 0; i < lines.length; i++) {
      const line = lines[i];
      out[i] = line ? [{text: line, kind: 'plain'}] : [];
    }
    return out;
  }
  const cacheable = source.length <= 200_000;
  const cacheKey = cacheable ? `${lang}\0${source}` : '';
  if (cacheable) {
    const hit = TOKENIZE_CACHE.get(cacheKey);
    if (hit) {
      TOKENIZE_CACHE.delete(cacheKey);
      TOKENIZE_CACHE.set(cacheKey, hit);
      return hit;
    }
  }
  const normalized = source.indexOf('\r') >= 0 ? source.replace(/\r\n?/g, '\n') : source;
  const lines = normalized.split('\n');
  const state: LexState = {blockComment: false, htmlComment: false, tripleQuote: null, mdFence: false};
  const len = lines.length;
  const out = new Array<Token[]>(len);
  for (let index = 0; index < len; index++) {
    const line = lines[index];
    if (!line) { out[index] = []; continue; }
    // Skip tokenizing minified ultra-long lines or lines deep into massive files so rendering never stalls.
    if (index >= MAX_HIGHLIGHT_LINES || line.length > MAX_TOKENIZE_LINE) { out[index] = [{text: line, kind: 'plain'}]; continue; }
    out[index] = tokenizeOneLine(line, lang, state);
  }
  if (cacheable) {
    if (TOKENIZE_CACHE.size >= MAX_TOKENIZE_CACHE) {
      const oldest = TOKENIZE_CACHE.keys().next().value;
      if (oldest !== undefined) TOKENIZE_CACHE.delete(oldest);
    }
    TOKENIZE_CACHE.set(cacheKey, out);
  }
  return out;
}
