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
const ENDING = /\.(?:[cm]?[jt]sx?|json[c5]?|rs|pyi?|ipynb|rb|go|java|kts?|gradle|swift|storyboard|xib|mm?|[ch](?:pp|xx)?|cc|hh|inl|def|asm|s|cs|s?css|sass|less|html?|xaml|xml|svg|mdx?|txt|tex|rst|toml|ya?ml|lock|sh|bash|zsh|fish|ps1|psm1|bat|cmd|sql|sqlite|db|ini|conf|cfg|env|plist|proto|vue|svelte|php|lua|dart|zig|ex|exs|erl|hs|ml|r|jl|graphql|gql|prisma|tf|hcl|nix|cmake|dockerfile|csv|log|png|jpe?g|gif|webp|ico|icns|pdf|zip|gz|dmg|wasm|map|csproj|vcxproj|sln|props|targets|appxmanifest|wapproj|rc|entitlements|pbxproj|xcconfig|xcodeproj)$/i;
/** Files that have no such ending, and dot-directories excluded when matching dotfiles. */
const KNOWN = /^(?:Makefile|Dockerfile|LICENSE|README|CHANGELOG|Gemfile|Podfile|Justfile|Rakefile|Procfile|Vagrantfile|Brewfile|CODEOWNERS|NOTICE|AUTHORS)$/;
const DOTFILE = /^\.[A-Za-z][\w.-]*$/;
const DOT_DIR = /^\.(?:git|github|gitlab|vscode|idea|cargo|venv|next|nuxt|expo|cache|turbo|gradle|mvn)$/i;

/**
 * Whether a piece of inline code names a file (not a folder), which is drawn in link colour and opens in the file
 * viewer when clicked: a path (`src/engine.rs:120`, `packages/app/src/App.tsx`), or a file's name (`App.tsx`,
 * `.gitignore`, `Makefile`). Bare folder paths, globs, commands, options, addresses and expressions are not.
 */
export function namesFile(code: string): boolean {
  const suffix = /(?::\d+){1,2}$|#L\d+(?:-L?\d+)?$/i.exec(code);
  const name = suffix ? code.slice(0, suffix.index) : code;
  if (!name || /[/\\]$/.test(name) || /\*/.test(name)) return false;
  if (!/^(?:[A-Za-z]:)?[\w.~/\\+-]+$/.test(name) || name.startsWith('-')) return false;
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

function pushToken(out: Token[], text: string, kind: TokenKind) {
  if (!text) return;
  const last = out[out.length - 1];
  if (last && last.kind === kind) last.text += text;
  else out.push({text, kind});
}

function readString(line: string, start: number, quote: string): number {
  let i = start + 1;
  while (i < line.length) {
    const ch = line[i];
    if (ch === '\\' && i + 1 < line.length) { i += 2; continue; }
    if (ch === quote) return i + 1;
    i++;
  }
  return line.length;
}

function tokenizeJson(line: string): Token[] {
  const out: Token[] = [];
  let i = 0;
  while (i < line.length) {
    const ch = line[i];
    if (ch === '/' && line[i + 1] === '/') {
      pushToken(out, line.slice(i), 'comment');
      break;
    }
    if (ch === '"') {
      const end = readString(line, i, '"');
      let rest = end;
      while (rest < line.length && (line[rest] === ' ' || line[rest] === '\t')) rest++;
      pushToken(out, line.slice(i, end), line[rest] === ':' ? 'property' : 'string');
      i = end;
      continue;
    }
    if ((ch >= '0' && ch <= '9') || (ch === '-' && line[i + 1] >= '0' && line[i + 1] <= '9')) {
      const m = /^-?\d+(?:\.\d+)?(?:[eE][+-]?\d+)?/.exec(line.slice(i));
      if (m) { pushToken(out, m[0], 'number'); i += m[0].length; continue; }
    }
    if (/[a-z]/.test(ch)) {
      const m = /^(?:true|false|null)\b/.exec(line.slice(i));
      if (m) { pushToken(out, m[0], 'keyword'); i += m[0].length; continue; }
    }
    if ('{}[]:,'.includes(ch)) {
      pushToken(out, ch, 'operator');
      i++;
      continue;
    }
    pushToken(out, ch, 'plain');
    i++;
  }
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
  while (i < line.length) {
    if (line[i] === '`') {
      const end = line.indexOf('`', i + 1);
      if (end > i) {
        pushToken(out, line.slice(i, end + 1), 'string');
        i = end + 1;
        continue;
      }
    }
    if (line[i] === '*' && line[i + 1] === '*') {
      const end = line.indexOf('**', i + 2);
      if (end > i) {
        pushToken(out, line.slice(i, end + 2), 'type');
        i = end + 2;
        continue;
      }
    }
    if (line[i] === '[') {
      const link = /^\[[^\]]+\]\([^)]+\)/.exec(line.slice(i));
      if (link) {
        pushToken(out, link[0], 'function');
        i += link[0].length;
        continue;
      }
    }
    pushToken(out, line[i], 'plain');
    i++;
  }
  return out;
}

function tokenizeHtml(line: string, state: LexState): Token[] {
  const out: Token[] = [];
  let i = 0;
  while (i < line.length) {
    if (state.htmlComment) {
      const end = line.indexOf('-->', i);
      if (end < 0) { pushToken(out, line.slice(i), 'comment'); break; }
      pushToken(out, line.slice(i, end + 3), 'comment');
      state.htmlComment = false;
      i = end + 3;
      continue;
    }
    if (line.startsWith('<!--', i)) {
      state.htmlComment = true;
      const end = line.indexOf('-->', i + 4);
      if (end < 0) { pushToken(out, line.slice(i), 'comment'); break; }
      pushToken(out, line.slice(i, end + 3), 'comment');
      state.htmlComment = false;
      i = end + 3;
      continue;
    }
    if (line[i] === '<') {
      const tag = /^<\/?[\w:.-]+/.exec(line.slice(i));
      if (tag) {
        pushToken(out, tag[0][1] === '/' ? '</' : '<', 'operator');
        pushToken(out, tag[0].slice(tag[0][1] === '/' ? 2 : 1), 'tag');
        i += tag[0].length;
        // Scan attributes until > or end of line.
        while (i < line.length && line[i] !== '>') {
          if (line[i] === '/' && line[i + 1] === '>') {
            pushToken(out, '/>', 'operator');
            i += 2;
            break;
          }
          if (line[i] === '"' || line[i] === "'") {
            const end = readString(line, i, line[i]);
            pushToken(out, line.slice(i, end), 'string');
            i = end;
            continue;
          }
          const attr = /^[\w:.-]+/.exec(line.slice(i));
          if (attr) {
            pushToken(out, attr[0], 'property');
            i += attr[0].length;
            continue;
          }
          pushToken(out, line[i], line[i] === '=' ? 'operator' : 'plain');
          i++;
        }
        if (i < line.length && line[i] === '>') { pushToken(out, '>', 'operator'); i++; }
        continue;
      }
    }
    pushToken(out, line[i], 'plain');
    i++;
  }
  return out;
}

function tokenizeCss(line: string, state: LexState): Token[] {
  const out: Token[] = [];
  let i = 0;
  while (i < line.length) {
    if (state.blockComment) {
      const end = line.indexOf('*/', i);
      if (end < 0) { pushToken(out, line.slice(i), 'comment'); break; }
      pushToken(out, line.slice(i, end + 2), 'comment');
      state.blockComment = false;
      i = end + 2;
      continue;
    }
    if (line[i] === '/' && line[i + 1] === '*') {
      state.blockComment = true;
      const end = line.indexOf('*/', i + 2);
      if (end < 0) { pushToken(out, line.slice(i), 'comment'); break; }
      pushToken(out, line.slice(i, end + 2), 'comment');
      state.blockComment = false;
      i = end + 2;
      continue;
    }
    if (line[i] === '/' && line[i + 1] === '/') {
      pushToken(out, line.slice(i), 'comment');
      break;
    }
    if (line[i] === '"' || line[i] === "'") {
      const end = readString(line, i, line[i]);
      pushToken(out, line.slice(i, end), 'string');
      i = end;
      continue;
    }
    if (line[i] === '@') {
      const m = /^@[\w-]+/.exec(line.slice(i));
      if (m) { pushToken(out, m[0], 'keyword'); i += m[0].length; continue; }
    }
    if (line[i] === '#') {
      const hex = /^#[0-9a-fA-F]{3,8}\b/.exec(line.slice(i));
      if (hex) { pushToken(out, hex[0], 'number'); i += hex[0].length; continue; }
    }
    const prop = /^([a-zA-Z_-][\w-]*)(\s*:)/.exec(line.slice(i));
    if (prop) {
      pushToken(out, prop[1], 'property');
      pushToken(out, prop[2], 'operator');
      i += prop[0].length;
      continue;
    }
    const num = /^\d+(?:\.\d+)?(?:px|rem|em|vh|vw|%|s|ms|deg|fr)?\b/.exec(line.slice(i));
    if (num) {
      pushToken(out, num[0], 'number');
      i += num[0].length;
      continue;
    }
    if ('{}:;,()'.includes(line[i])) {
      pushToken(out, line[i], 'operator');
      i++;
      continue;
    }
    pushToken(out, line[i], 'plain');
    i++;
  }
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
  while (i < line.length) {
    const ch = line[i];
    if (ch === '#') { pushToken(out, line.slice(i), 'comment'); break; }
    if (ch === '"' || ch === "'") {
      const end = readString(line, i, ch);
      pushToken(out, line.slice(i, end), 'string');
      i = end;
      continue;
    }
    const num = /^-?\d+(?:\.\d+)?\b/.exec(line.slice(i));
    if (num && (i === 0 || /[\s,[\]=:]/.test(line[i - 1]))) {
      pushToken(out, num[0], 'number');
      i += num[0].length;
      continue;
    }
    const kw = /^(?:true|false|null|yes|no)\b/i.exec(line.slice(i));
    if (kw && (i === 0 || /[\s,[\]=:]/.test(line[i - 1]))) {
      pushToken(out, kw[0], 'keyword');
      i += kw[0].length;
      continue;
    }
    pushToken(out, ch, 'plain');
    i++;
  }
  return out;
}

function tokenizeCodeLine(line: string, lang: Language, state: LexState): Token[] {
  const out: Token[] = [];
  const keywords = KEYWORDS[lang];
  const builtins = BUILTIN_TYPES[lang];
  const hashComments = lang === 'python' || lang === 'shell';
  const dashComments = lang === 'sql';
  const slashComments = !hashComments && !dashComments;
  const blockComments = slashComments || lang === 'sql';
  let i = 0;

  while (i < line.length) {
    if (state.blockComment) {
      const end = line.indexOf('*/', i);
      if (end < 0) { pushToken(out, line.slice(i), 'comment'); break; }
      pushToken(out, line.slice(i, end + 2), 'comment');
      state.blockComment = false;
      i = end + 2;
      continue;
    }
    if (state.tripleQuote) {
      const delim = state.tripleQuote.repeat(3);
      const end = line.indexOf(delim, i);
      if (end < 0) { pushToken(out, line.slice(i), 'string'); break; }
      pushToken(out, line.slice(i, end + 3), 'string');
      state.tripleQuote = null;
      i = end + 3;
      continue;
    }

    const ch = line[i];

    // Comments
    if (slashComments && ch === '/' && line[i + 1] === '/') {
      pushToken(out, line.slice(i), 'comment');
      break;
    }
    if (blockComments && ch === '/' && line[i + 1] === '*') {
      state.blockComment = true;
      const end = line.indexOf('*/', i + 2);
      if (end < 0) { pushToken(out, line.slice(i), 'comment'); break; }
      pushToken(out, line.slice(i, end + 2), 'comment');
      state.blockComment = false;
      i = end + 2;
      continue;
    }
    if (hashComments && ch === '#') {
      pushToken(out, line.slice(i), 'comment');
      break;
    }
    if (dashComments && ch === '-' && line[i + 1] === '-') {
      pushToken(out, line.slice(i), 'comment');
      break;
    }

    // C/C++ preprocessor directives and Rust attributes
    if (lang === 'c' && ch === '#' && line.slice(0, i).trim() === '') {
      const dir = /^#\s*[a-zA-Z_]\w*/.exec(line.slice(i));
      if (dir) { pushToken(out, dir[0], 'keyword'); i += dir[0].length; continue; }
    }
    if (lang === 'rust' && ch === '#' && (line[i + 1] === '[' || (line[i + 1] === '!' && line[i + 2] === '['))) {
      pushToken(out, line[i + 1] === '!' ? '#![' : '#[', 'tag');
      i += line[i + 1] === '!' ? 3 : 2;
      continue;
    }
    // Python decorators & Swift/Java annotations
    if ((lang === 'python' || lang === 'java' || lang === 'swift' || lang === 'ts') && ch === '@') {
      const dec = /^@[A-Za-z_][\w.]*/.exec(line.slice(i));
      if (dec) { pushToken(out, dec[0], 'tag'); i += dec[0].length; continue; }
    }
    // Shell variables & flags
    if (lang === 'shell' && ch === '$') {
      const v = /^\$(?:\{[^}]+\}|[A-Za-z_]\w*|[0-9?@#*$!-])/.exec(line.slice(i));
      if (v) { pushToken(out, v[0], 'type'); i += v[0].length; continue; }
    }
    if (lang === 'shell' && ch === '-' && (i === 0 || line[i - 1] === ' ')) {
      const flag = /^--?[A-Za-z0-9][\w-]*/.exec(line.slice(i));
      if (flag) { pushToken(out, flag[0], 'property'); i += flag[0].length; continue; }
    }

    // Python triple-quoted strings
    if (lang === 'python' && (ch === '"' || ch === "'") && line[i + 1] === ch && line[i + 2] === ch) {
      const delim = ch.repeat(3);
      const end = line.indexOf(delim, i + 3);
      if (end < 0) {
        state.tripleQuote = ch;
        pushToken(out, line.slice(i), 'string');
        break;
      }
      pushToken(out, line.slice(i, end + 3), 'string');
      i = end + 3;
      continue;
    }

    // Rust lifetimes ('a, 'static) vs char literals ('x', '\n')
    if (lang === 'rust' && ch === "'") {
      const charLit = /^'(?:\\.|[^'\\])'/.exec(line.slice(i));
      if (charLit) {
        pushToken(out, charLit[0], 'string');
        i += charLit[0].length;
        continue;
      }
      const life = /^'[A-Za-z_]\w*/.exec(line.slice(i));
      if (life) {
        pushToken(out, life[0], 'type');
        i += life[0].length;
        continue;
      }
    }

    // Quoted strings
    if (ch === '"' || ch === "'" || ((lang === 'ts' || lang === 'js' || lang === 'go' || lang === 'shell') && ch === '`')) {
      const end = readString(line, i, ch);
      pushToken(out, line.slice(i, end), 'string');
      i = end;
      continue;
    }

    // Numbers
    if ((ch >= '0' && ch <= '9') && (i === 0 || !/[A-Za-z0-9_$]/.test(line[i - 1]))) {
      const num = /^(?:0[xX][0-9a-fA-F_]+|0[bB][01_]+|0[oO][0-7_]+|\d[\d_]*(?:\.\d[\d_]*)?(?:[eE][+-]?\d+)?(?:[uif](?:8|16|32|64|128|size)|[fFdDlLuUn])?)/.exec(line.slice(i));
      if (num) {
        pushToken(out, num[0], 'number');
        i += num[0].length;
        continue;
      }
    }

    // Identifiers, keywords, types, functions, properties
    if ((ch >= 'A' && ch <= 'Z') || (ch >= 'a' && ch <= 'z') || ch === '_' || ((lang === 'ts' || lang === 'js') && ch === '$')) {
      const ident = /^[A-Za-z_$][\w$]*/.exec(line.slice(i))!;
      const word = ident[0];
      const nextIdx = i + word.length;
      const nextCh = line[nextIdx];
      const prevCh = i > 0 ? line[i - 1] : '';
      const lookup = lang === 'sql' ? word.toLowerCase() : word;

      if (keywords?.has(lookup)) {
        pushToken(out, word, 'keyword');
      } else if (builtins?.has(word)) {
        pushToken(out, word, 'type');
      } else if ((lang === 'ts' || lang === 'js') && (prevCh === '<' || (prevCh === '/' && i >= 2 && line[i - 2] === '<'))) {
        pushToken(out, word, /^[A-Z]/.test(word) ? 'type' : 'tag');
      } else if (nextCh === '(' || (lang === 'rust' && nextCh === '!')) {
        pushToken(out, lang === 'rust' && nextCh === '!' ? `${word}!` : word, 'function');
        if (lang === 'rust' && nextCh === '!') { i = nextIdx + 1; continue; }
      } else if (/^[A-Z][A-Za-z0-9_]*$/.test(word) && !/^[A-Z0-9_]+$/.test(word)) {
        pushToken(out, word, 'type');
      } else if (prevCh === '.') {
        pushToken(out, word, 'property');
      } else {
        pushToken(out, word, 'plain');
      }
      i = nextIdx;
      continue;
    }

    // Operators / punctuation
    if ('+-*/%=<>!&|^~?:;,.'.includes(ch)) {
      pushToken(out, ch, 'operator');
      i++;
      continue;
    }

    pushToken(out, ch, 'plain');
    i++;
  }
  return out;
}

const MAX_HIGHLIGHT_LINES = 2500;
const MAX_TOKENIZE_LINE = 2000;

/** Tokenizes a full text buffer into per-line syntax token arrays, preserving multi-line comments and blocks. */
export function tokenizeCode(source: string, lang: Language): Token[][] {
  const lines = source.replace(/\r\n?/g, '\n').split('\n');
  if (lang === 'plain') return lines.map(line => (line ? [{text: line, kind: 'plain'}] : []));
  const state: LexState = {blockComment: false, htmlComment: false, tripleQuote: null, mdFence: false};
  return lines.map((line, index) => {
    if (!line) return [];
    // Skip tokenizing minified ultra-long lines or lines deep into massive files so rendering never stalls.
    if (index >= MAX_HIGHLIGHT_LINES || line.length > MAX_TOKENIZE_LINE) return [{text: line, kind: 'plain'}];
    switch (lang) {
      case 'json': return tokenizeJson(line);
      case 'markdown': return tokenizeMarkdown(line, state);
      case 'html': return tokenizeHtml(line, state);
      case 'css': return tokenizeCss(line, state);
      case 'yaml':
      case 'toml': return tokenizeYamlToml(line, lang);
      default: return tokenizeCodeLine(line, lang, state);
    }
  });
}
