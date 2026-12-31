#!/usr/bin/env node
// Verifies Umbratic's architectural invariants in code:
// - Rust (`model.rs`, `engine.rs`, `server.rs`) <-> TypeScript (`protocol.ts`) contract parity
// - Colours come from `colors.ts` alone
// - Interface (`packages/app`) stays stateless, host-agnostic, and out of `apps/web`
// - Keyboard shortcuts live in `shortcut-defaults.json` / `shortcuts.ts` and are wired in `App.tsx`
// - Engine binds only to 127.0.0.1, keeps the launch key out of files/logs/CLI args, and adds no HTTP client crates
// - CLI execution stays inside `providers.rs` / `providers/extensions.rs`
// - Engine removes folders only through `remove_own_folder`, and never prunes the person's git worktrees
// - Updater and release scripts point only to `Potirniche-Carmine/Umbratic`
// - `CHANGELOG.md` and `docs/releases/<version>.md` match the package version
import {existsSync, readdirSync, readFileSync} from 'node:fs';
import {join, relative, resolve} from 'node:path';
import {fileURLToPath} from 'node:url';
import ts from 'typescript';

export const repositoryRoot = resolve(fileURLToPath(new URL('../..', import.meta.url)));

const HEX_COLOR = /^#(?:[0-9a-fA-F]{3}|[0-9a-fA-F]{4}|[0-9a-fA-F]{6}|[0-9a-fA-F]{8})$/;
const FUNC_COLOR = /\b(?:rgba?|hsla?)\s*\(/i;
const FORBIDDEN_STORAGE = new Set(['localStorage', 'sessionStorage', 'AsyncStorage', 'indexedDB']);
const FORBIDDEN_HTTP_CRATES = ['reqwest', 'ureq', 'surf', 'isahc', 'hyper-tls', 'awc'];

// Rust enums whose wire values appear as inline string-literal unions on a specific TS type field.
const INLINE_ENUM_FIELDS = {
  Busy: ['Provider', 'busy'],
  ExtensionKind: ['Extend', 'kind'],
  ExtensionAction: ['Extend', 'action'],
  Waiting: ['Channel', 'waiting'],
  Verdict: ['Message', 'verdict'],
  StepKind: ['Step', 'kind'],
};

function read(root, rel) {
  return readFileSync(join(root, rel), 'utf8');
}

function listFiles(dir, predicate) {
  const out = [];
  for (const entry of readdirSync(dir, {withFileTypes: true})) {
    const full = join(dir, entry.name);
    if (entry.isDirectory()) out.push(...listFiles(full, predicate));
    else if (predicate(full)) out.push(full);
  }
  return out.sort();
}

function toCamelCase(snake) {
  return snake.replace(/_([a-z0-9])/g, (_, ch) => ch.toUpperCase());
}

function renameRustIdent(name, renameAll, isVariant) {
  if (renameAll === 'lowercase') return name.toLowerCase();
  if (renameAll === 'camelCase') {
    if (isVariant) return name.slice(0, 1).toLowerCase() + name.slice(1);
    return toCamelCase(name);
  }
  return name;
}

/** Parses all `#[derive(...Serialize|Deserialize...)] pub struct/enum` shapes from `model.rs`. */
export function parseRustModel(source) {
  const structs = new Map();
  const enums = new Map();
  const lines = source.split('\n');
  let pendingAttrs = [];

  for (let i = 0; i < lines.length; i++) {
    const trimmed = lines[i].trim();
    if (trimmed.startsWith('#[')) {
      pendingAttrs.push(trimmed);
      continue;
    }
    if (trimmed === '' || trimmed.startsWith('//')) {
      if (trimmed === '') pendingAttrs = [];
      continue;
    }
    const decl = /^pub\s+(struct|enum)\s+([A-Za-z0-9_]+)\s*\{/.exec(trimmed);
    if (!decl) {
      pendingAttrs = [];
      continue;
    }
    const [, kind, name] = decl;
    const attrText = pendingAttrs.join(' ');
    pendingAttrs = [];
    const wire = /\b(?:Serialize|Deserialize)\b/.test(attrText);
    const renameAll = /rename_all\s*=\s*"([^"]+)"/.exec(attrText)?.[1] ?? null;

    // Collect body until matching closing brace at column 0.
    const bodyLines = [];
    let depth = (trimmed.match(/\{/g) || []).length - (trimmed.match(/\}/g) || []).length;
    while (depth > 0 && i + 1 < lines.length) {
      i++;
      const line = lines[i];
      depth += (line.match(/\{/g) || []).length - (line.match(/\}/g) || []).length;
      if (depth > 0) bodyLines.push(line);
    }
    if (!wire) continue;

    if (kind === 'struct') {
      const fields = [];
      let fieldRename = null;
      let skip = false;
      for (const raw of bodyLines) {
        const line = raw.trim();
        if (line.startsWith('#[')) {
          const explicit = /rename\s*=\s*"([^"]+)"/.exec(line);
          if (explicit) fieldRename = explicit[1];
          if (/\bskip\b/.test(line)) skip = true;
          continue;
        }
        if (!line || line.startsWith('//')) continue;
        const field = /^pub\s+([a-zA-Z0-9_]+)\s*:/.exec(line);
        if (field) {
          if (!skip) {
            fields.push(fieldRename ?? renameRustIdent(field[1], renameAll, false));
          }
          fieldRename = null;
          skip = false;
        }
      }
      structs.set(name, fields);
    } else {
      const variants = [];
      let variantRename = null;
      for (const raw of bodyLines) {
        const line = raw.trim();
        if (line.startsWith('#[')) {
          const explicit = /rename\s*=\s*"([^"]+)"/.exec(line);
          if (explicit) variantRename = explicit[1];
          continue;
        }
        if (!line || line.startsWith('//')) continue;
        const variant = /^([A-Z][A-Za-z0-9_]*)\s*,?$/.exec(line);
        if (variant) {
          variants.push(variantRename ?? renameRustIdent(variant[1], renameAll, true));
          variantRename = null;
        }
      }
      enums.set(name, variants);
    }
  }
  return {structs, enums};
}

function propertyName(node) {
  if (ts.isIdentifier(node) || ts.isStringLiteral(node) || ts.isNumericLiteral(node)) return node.text;
  return null;
}

function literalUnionValues(typeNode) {
  if (!typeNode) return null;
  if (ts.isLiteralTypeNode(typeNode) && ts.isStringLiteral(typeNode.literal)) return [typeNode.literal.text];
  if (ts.isUnionTypeNode(typeNode)) {
    const out = [];
    for (const part of typeNode.types) {
      if (ts.isLiteralTypeNode(part) && ts.isStringLiteral(part.literal)) out.push(part.literal.text);
      else if (part.kind === ts.SyntaxKind.NullKeyword || (ts.isLiteralTypeNode(part) && part.literal.kind === ts.SyntaxKind.NullKeyword)) continue;
      else return null;
    }
    return out.length ? out : null;
  }
  return null;
}

/** Parses exported object/union types, RPC `Methods`, and `Events` from `protocol.ts` using the TS AST. */
export function parseTsProtocol(source) {
  const sf = ts.createSourceFile('protocol.ts', source, ts.ScriptTarget.Latest, true);
  const typeNodes = new Map();
  for (const stmt of sf.statements) {
    if (ts.isTypeAliasDeclaration(stmt)) typeNodes.set(stmt.name.text, stmt.type);
  }

  function collectFields(node, seen = new Set()) {
    if (!node) return null;
    if (ts.isTypeLiteralNode(node)) {
      const fields = new Map();
      for (const member of node.members) {
        if (ts.isPropertySignature(member)) {
          const key = propertyName(member.name);
          if (key) fields.set(key, member.type ?? null);
        }
      }
      return fields;
    }
    if (ts.isIntersectionTypeNode(node)) {
      const merged = new Map();
      for (const part of node.types) {
        const sub = collectFields(part, seen);
        if (!sub) return null;
        for (const [k, v] of sub) merged.set(k, v);
      }
      return merged;
    }
    if (ts.isTypeReferenceNode(node) && ts.isIdentifier(node.typeName)) {
      const target = node.typeName.text;
      if (seen.has(target)) return null;
      seen.add(target);
      return collectFields(typeNodes.get(target), seen);
    }
    return null;
  }

  const structs = new Map();
  const fieldTypes = new Map();
  const enums = new Map();
  for (const [name, node] of typeNodes) {
    const fields = collectFields(node);
    if (fields) {
      structs.set(name, [...fields.keys()]);
      fieldTypes.set(name, fields);
      continue;
    }
    const union = literalUnionValues(node);
    if (union) enums.set(name, union);
  }

  const methods = structs.get('Methods') ?? [];
  const events = structs.get('Events') ?? [];
  return {structs, fieldTypes, enums, methods, events};
}

/** Parses RPC method match arms and broadcast event names from `engine.rs` and `server.rs`. */
export function parseRustRpcAndEvents(engineSource, serverSource, sshSource) {
  const callStart = engineSource.indexOf('pub async fn call(');
  if (callStart < 0) throw new Error('Could not locate `pub async fn call(` in engine.rs');
  const slice = engineSource.slice(callStart);
  const bodyOpen = slice.indexOf('{');
  if (bodyOpen < 0) throw new Error('Could not locate body of `pub async fn call(` in engine.rs');

  let depth = 0;
  let bodyEnd = slice.length;
  for (let i = bodyOpen; i < slice.length; i++) {
    if (slice[i] === '{') depth++;
    else if (slice[i] === '}') {
      depth--;
      if (depth === 0) { bodyEnd = i; break; }
    }
  }
  const callBody = slice.slice(bodyOpen, bodyEnd);
  const methods = new Set();
  for (const m of callBody.matchAll(/match method \{/g)) {
    let md = 0;
    let end = callBody.length;
    const start = m.index + m[0].length - 1;
    for (let i = start; i < callBody.length; i++) {
      if (callBody[i] === '{') md++;
      else if (callBody[i] === '}') {
        md--;
        if (md === 0) { end = i; break; }
      }
    }
    const block = callBody.slice(start, end);
    for (const arm of block.matchAll(/^\s*"([a-z]+(?:\.[a-zA-Z]+)?)"\s*=>/gm)) methods.add(arm[1]);
  }
  if (serverSource.includes('method == "steps.watch"')) methods.add('steps.watch');
  if (serverSource.includes('method == "streams.watch"')) methods.add('streams.watch');

  const events = new Set();
  for (const m of engineSource.matchAll(/\bself\.emit(?:_tagged)?\(\s*"([a-z]+)"/g)) events.add(m[1]);
  // remote/ssh.rs sends its questions on the engine's own events, as `serverprompt`.
  for (const m of (sshSource ?? '').matchAll(/BroadcastEvent \{ name: "([a-z]+)"/g)) events.add(m[1]);
  return {methods: [...methods].sort(), events: [...events].sort()};
}

function diffSets(label, left, right, leftName, rightName, errors) {
  const l = new Set(left);
  const r = new Set(right);
  const missingRight = [...l].filter(x => !r.has(x)).sort();
  const missingLeft = [...r].filter(x => !l.has(x)).sort();
  if (missingRight.length) errors.push(`${label}: present in ${leftName} but missing from ${rightName}: ${missingRight.join(', ')}`);
  if (missingLeft.length) errors.push(`${label}: present in ${rightName} but missing from ${leftName}: ${missingLeft.join(', ')}`);
}

export function checkContractParity(root = repositoryRoot) {
  const errors = [];
  const rust = parseRustModel(read(root, 'crates/umbratic-engine/src/model.rs'));
  const proto = parseTsProtocol(read(root, 'packages/app/src/protocol.ts'));
  const rpc = parseRustRpcAndEvents(
    read(root, 'crates/umbratic-engine/src/engine.rs'),
    read(root, 'crates/umbratic-engine/src/server.rs'),
    read(root, 'crates/umbratic-engine/src/remote/ssh.rs'),
  );

  for (const [name, rustFields] of rust.structs) {
    const tsFields = proto.structs.get(name);
    if (!tsFields) {
      errors.push(`Contract struct \`${name}\` in model.rs has no matching exported type in protocol.ts.`);
      continue;
    }
    diffSets(`Contract struct \`${name}\``, rustFields, tsFields, 'model.rs', 'protocol.ts', errors);
  }

  for (const [name, rustVariants] of rust.enums) {
    let tsVariants = proto.enums.get(name);
    let tsLocation = `protocol.ts (${name})`;
    if (!tsVariants && INLINE_ENUM_FIELDS[name]) {
      const [parent, field] = INLINE_ENUM_FIELDS[name];
      const fieldType = proto.fieldTypes.get(parent)?.get(field);
      tsVariants = literalUnionValues(fieldType);
      tsLocation = `protocol.ts (${parent}.${field})`;
    }
    if (!tsVariants) {
      errors.push(`Contract enum \`${name}\` in model.rs has no matching union type in protocol.ts.`);
      continue;
    }
    diffSets(`Contract enum \`${name}\``, rustVariants, tsVariants, 'model.rs', tsLocation, errors);
  }

  diffSets('RPC methods', rpc.methods, proto.methods, 'engine.rs/server.rs', 'protocol.ts Methods', errors);
  diffSets('Engine events', rpc.events, proto.events, 'engine.rs', 'protocol.ts Events', errors);
  return errors;
}

export function checkAppBoundaries(root = repositoryRoot) {
  const errors = [];
  const appSrc = join(root, 'packages/app/src');
  const files = listFiles(appSrc, p => p.endsWith('.ts') || p.endsWith('.tsx'));

  for (const file of files) {
    const rel = relative(root, file).replace(/\\/g, '/');
    const source = readFileSync(file, 'utf8');
    const sf = ts.createSourceFile(rel, source, ts.ScriptTarget.Latest, true);
    const isColors = rel === 'packages/app/src/colors.ts';
    const isHost = rel === 'packages/app/src/host.ts';

    function lineOf(node) {
      return sf.getLineAndCharacterOfPosition(node.getStart(sf)).line + 1;
    }

    function visit(node) {
      // 1. Disallow imports from apps/web, react-native-web, or react-dom.
      if ((ts.isImportDeclaration(node) || ts.isExportDeclaration(node)) && node.moduleSpecifier && ts.isStringLiteral(node.moduleSpecifier)) {
        const spec = node.moduleSpecifier.text;
        if (/(?:^|\/)apps\/web(?:\/|$)/.test(spec) || spec === 'react-native-web' || spec === 'react-dom') {
          errors.push(`${rel}:${lineOf(node)}: packages/app must not import \`${spec}\`.`);
        }
      }

      // 2. Colors must come from colors.ts alone.
      if (!isColors && (ts.isStringLiteral(node) || ts.isNoSubstitutionTemplateLiteral(node))) {
        const text = node.text.trim();
        if (HEX_COLOR.test(text) || FUNC_COLOR.test(text)) {
          errors.push(`${rel}:${lineOf(node)}: hardcoded color literal "${text}" belongs in packages/app/src/colors.ts.`);
        }
      }

      // 3. Interface must keep no client-side persistent storage.
      if (ts.isIdentifier(node) && FORBIDDEN_STORAGE.has(node.text)) {
        const parent = node.parent;
        const isPropName = ts.isPropertyAssignment(parent) && parent.name === node;
        if (!isPropName) {
          errors.push(`${rel}:${lineOf(node)}: client storage \`${node.text}\` is forbidden; engine owns all state.`);
        }
      }

      // 4. DOM access in packages/app is allowed only inside host.ts (and never document.cookie).
      if (ts.isPropertyAccessExpression(node) && ts.isIdentifier(node.expression)) {
        const obj = node.expression.text;
        const prop = node.name.text;
        if (obj === 'document' && prop === 'cookie') {
          errors.push(`${rel}:${lineOf(node)}: document.cookie is forbidden; engine owns all state.`);
        }
        if (!isHost && (obj === 'document' || obj === 'window')) {
          errors.push(`${rel}:${lineOf(node)}: DOM global \`${obj}.${prop}\` belongs in packages/app/src/host.ts or apps/web.`);
        }
      }

      // 5. Raw keydown listeners belong in host/shortcuts layer, not packages/app components.
      if (ts.isCallExpression(node) && ts.isPropertyAccessExpression(node.expression) && node.expression.name.text === 'addEventListener') {
        const first = node.arguments[0];
        if (first && ts.isStringLiteral(first) && first.text === 'keydown') {
          errors.push(`${rel}:${lineOf(node)}: raw keydown listener belongs in shortcuts.ts / host layer.`);
        }
      }

      ts.forEachChild(node, visit);
    }
    visit(sf);
  }

  // 6. Every shortcut default id must be handled in App.tsx.
  const defaults = JSON.parse(read(root, 'packages/app/src/shortcut-defaults.json'));
  const appTsx = read(root, 'packages/app/src/App.tsx');
  for (const item of defaults) {
    if (!appTsx.includes(`'${item.id}'`) && !appTsx.includes(`"${item.id}"`)) {
      errors.push(`Shortcut \`${item.id}\` from shortcut-defaults.json is not handled in packages/app/src/App.tsx.`);
    }
  }

  return errors;
}

export function checkEngineAndHostInvariants(root = repositoryRoot) {
  const errors = [];

  // 1. Engine must not depend on HTTP client crates (outbound checks use system curl only).
  const engineCargo = read(root, 'crates/umbratic-engine/Cargo.toml');
  for (const crate of FORBIDDEN_HTTP_CRATES) {
    if (new RegExp(`^\\s*${crate}\\s*=`, 'm').test(engineCargo)) {
      errors.push(`crates/umbratic-engine/Cargo.toml must not add HTTP client crate \`${crate}\`.`);
    }
  }

  // 2. Engine source invariants: loopback-only bind (but for Tailscale's address in remote/direct.rs), key.hex() only in main.rs, CLI commands only in providers.
  const rustFiles = listFiles(join(root, 'crates/umbratic-engine/src'), p => p.endsWith('.rs'));
  for (const file of rustFiles) {
    const rel = relative(root, file).replace(/\\/g, '/');
    const source = readFileSync(file, 'utf8');
    // Ignore unit test modules for source-level checks.
    const prod = source.split(/#\[cfg\((?:all\()?test\b/)[0];

    // TcpListener::bind must bind strictly to 127.0.0.1. The one exception is remote control over Tailscale
    // (docs/remote.md "Over Tailscale"): remote/direct.rs listens on the Tailscale address, after checking it is one.
    const tailnet = rel === 'crates/umbratic-engine/src/remote/direct.rs' && prod.includes('if !in_tailnet(tailnet) {');
    for (const m of prod.matchAll(/TcpListener::bind\(([^)]+)\)/g)) {
      if (!m[1].includes('"127.0.0.1"') && !(tailnet && m[1] === '(tailnet, port')) {
        errors.push(`${rel}: TcpListener::bind(${m[1]}) must bind only to 127.0.0.1.`);
      }
    }

    // Launch key hex may only be emitted by main.rs (stdout handshake + dev --web stderr).
    if (rel !== 'crates/umbratic-engine/src/main.rs' && /\bkey\.hex\(\)/.test(prod)) {
      errors.push(`${rel}: launch key must not be serialized or logged outside main.rs.`);
    }

    // CLI spawning stays inside providers.rs and providers/extensions.rs (store.rs only allows /usr/bin/sips,
    // remote/ssh.rs only the person's own ssh for servers over SSH, given as `program` so its tests can stand one in,
    // documents.rs the person's own LibreOffice to show a document, `program` likewise,
    // apps.rs what macOS and Windows read an app's name and icon with,
    // shell.rs the user's shell, and computer.rs the OS window-control and background compositor helpers).
    const isProvider = rel === 'crates/umbratic-engine/src/providers.rs' || rel === 'crates/umbratic-engine/src/providers/extensions.rs';
    if (!isProvider) {
      for (const m of prod.matchAll(/Command::new\(([^)]+)\)/g)) {
        const arg = m[1].trim();
        const allowed = (rel === 'crates/umbratic-engine/src/store.rs' && arg === '"/usr/bin/sips"')
          || (rel === 'crates/umbratic-engine/src/remote/ssh.rs' && ['"ssh"', 'program'].includes(arg))
          || (rel === 'crates/umbratic-engine/src/documents.rs' && arg === 'program')
          || (rel === 'crates/umbratic-engine/src/apps.rs' && ['"/usr/bin/plutil"', 'powershell'].includes(arg))
          || (rel === 'crates/umbratic-engine/src/shell.rs' && ['shell', '"cmd"', '"powershell"'].includes(arg))
          || (rel === 'crates/umbratic-engine/src/computer.rs' && ['"sway"', '"swaymsg"', '"grim"', '"wtype"', '"hyprctl"', '"xdotool"', '"import"', '"screencapture"', '"osascript"', '"open"', '"powershell.exe"', 'command'].includes(arg));
        if (!allowed) {
          errors.push(`${rel}: Command::new(${arg}) outside providers.rs / providers/extensions.rs.`);
        }
      }
    }

    // A folder is removed in one place only, `remove_own_folder` in store.rs, which leaves alone any that is not
    // Umbratic's own. And git is never told to prune worktrees: that forgets the person's own ones too.
    const removals = prod.split('remove_dir_all').length - 1;
    if (removals > (rel === 'crates/umbratic-engine/src/store.rs' ? 1 : 0)) {
      errors.push(`${rel}: remove_dir_all belongs in store.rs's remove_own_folder alone, which removes only Umbratic's own folders.`);
    }
    if (/"worktree",\s*"prune"/.test(prod)) {
      errors.push(`${rel}: git worktree prune also forgets the person's own worktrees; forget only Umbratic's (forget_missing_workspaces).`);
    }
  }

  // 3. Native hosts keep no user defaults / LocalSettings, and macOS release builds write no log.
  const appDelegate = read(root, 'macos/Umbratic-macOS/AppDelegate.mm');
  if (/\bNSUserDefaults\b|\bsetFrameAutosaveName\b/.test(appDelegate)) {
    errors.push('macos/Umbratic-macOS/AppDelegate.mm must not use NSUserDefaults or setFrameAutosaveName.');
  }
  if (!/#if DEBUG[\s\S]*?#define UmbraticLog[\s\S]*?#else[\s\S]*?#define UmbraticLog\([^\)]*\)\s*do\s*\{\s*\}\s*while\s*\(0\)/.test(appDelegate)) {
    errors.push('macos/Umbratic-macOS/AppDelegate.mm must disable UmbraticLog in release builds.');
  }
  for (const winFile of ['apps/windows/Umbratic/Main.cpp', 'apps/windows/Umbratic/UmbraticModule.cpp']) {
    if (existsSync(join(root, winFile))) {
      const text = read(root, winFile);
      if (/\bLocalSettings\b|\bApplicationData::Current\b/.test(text)) {
        errors.push(`${winFile} must not store state in ApplicationData::LocalSettings.`);
      }
    }
  }

  // 4. Updater & release distribution files must reference only Potirniche-Carmine/Umbratic, never the retired
  //    umbratic-releases repository.
  const releaseFiles = [
    'packages/app/src/updates.ts',
    'native/macos/UMUpdater.mm',
    'native/shared/UpdateRelease.h',
    'apps/windows/Umbratic/Updater/update-core.psm1',
    'apps/windows/Umbratic/Updater/update-helper.ps1',
    'scripts/release/local-release.mjs',
    'scripts/install-linux.sh',
    'scripts/windows/setup.iss',
  ];
  for (const rel of [...releaseFiles, 'packages/app/src/SettingsPage.tsx']) {
    if (!existsSync(join(root, rel))) continue;
    const text = read(root, rel);
    if (releaseFiles.includes(rel) && !text.includes('Potirniche-Carmine/Umbratic')) {
      errors.push(`${rel} must reference Potirniche-Carmine/Umbratic.`);
    }
    if (/Potirniche-Carmine\/umbratic-releases\b/.test(text)) {
      errors.push(`${rel} must not point updates/releases at the retired Potirniche-Carmine/umbratic-releases repo.`);
    }
  }

  return errors;
}

export function checkSettingsSync(root = repositoryRoot) {
  const errors = [];
  const proto = parseTsProtocol(read(root, 'packages/app/src/protocol.ts'));
  const settingsFields = proto.structs.get('Settings') ?? [];
  const browserFields = proto.structs.get('BrowserSettings') ?? [];
  const useEngineSource = read(root, 'packages/app/src/useEngine.ts');
  const sf = ts.createSourceFile('useEngine.ts', useEngineSource, ts.ScriptTarget.Latest, true);

  let sameSettingsBody = null;
  for (const stmt of sf.statements) {
    if (ts.isFunctionDeclaration(stmt) && stmt.name?.text === 'sameSettings' && stmt.body) {
      sameSettingsBody = stmt.body;
      break;
    }
  }
  if (!sameSettingsBody) {
    errors.push('Could not find `function sameSettings` in packages/app/src/useEngine.ts.');
    return errors;
  }

  const referencedProps = new Set();
  function visit(node) {
    if (ts.isPropertyAccessExpression(node)) referencedProps.add(node.name.text);
    ts.forEachChild(node, visit);
  }
  visit(sameSettingsBody);

  for (const field of settingsFields) {
    if (!referencedProps.has(field)) {
      errors.push(`packages/app/src/useEngine.ts: sameSettings does not compare Settings.${field}.`);
    }
  }
  for (const field of browserFields) {
    if (!referencedProps.has(field)) {
      errors.push(`packages/app/src/useEngine.ts: sameSettings does not compare BrowserSettings.${field}.`);
    }
  }
  return errors;
}

export function checkReleaseDocs(root = repositoryRoot) {
  const errors = [];
  const pkg = JSON.parse(read(root, 'package.json'));
  const version = pkg.version;
  const notesRel = `docs/releases/${version}.md`;
  let notesText = '';
  if (!existsSync(join(root, notesRel)) || !(notesText = read(root, notesRel)).trim()) {
    errors.push(`Missing or empty release notes: ${notesRel}`);
  }
  const changelog = read(root, 'CHANGELOG.md');
  const expectedHeading = `## [${version}](${notesRel})`;
  const headingIdx = changelog.indexOf(expectedHeading);
  if (headingIdx < 0) {
    errors.push(`CHANGELOG.md must include heading \`${expectedHeading}\`.`);
  } else if (notesText) {
    const afterHeading = changelog.slice(headingIdx + expectedHeading.length);
    const nextSection = afterHeading.search(/^##\s+/m);
    const currentSection = nextSection >= 0 ? afterHeading.slice(0, nextSection) : afterHeading;
    const changelogBullets = currentSection.split('\n').filter(line => line.startsWith('- ')).length;
    const releaseBullets = notesText.split('\n').filter(line => line.startsWith('- ')).length;
    if (changelogBullets !== releaseBullets) {
      errors.push(`CHANGELOG.md (${changelogBullets} bullets) and ${notesRel} (${releaseBullets} bullets) are out of lockstep for ${version}.`);
    }
  }
  return errors;
}

// `docs/remote.md` is the protocol the relay, the engine and the phone are each written against: no one of them can hold it.
// `relay/README.md` and `feedback/README.md` say how to run and read services that live apart from the app.
const ALLOWED_MARKDOWN = new Set(['README.md', 'AGENTS.md', 'CHANGELOG.md', 'docs/remote.md', 'relay/README.md', 'feedback/README.md']);
const ALLOWED_RELEASE_NOTE = /^docs\/releases\/\d+\.\d+\.\d+(?:-[0-9A-Za-z.-]+)?\.md$/;
const IGNORED_DIRS = new Set(['.git', '.claude', 'node_modules', 'target', 'build', '.build', 'dist', 'Pods', 'vendor', '.wrangler']);

function listMarkdownFiles(dir, root) {
  const out = [];
  for (const entry of readdirSync(dir, {withFileTypes: true})) {
    if (entry.isDirectory()) {
      if (IGNORED_DIRS.has(entry.name)) continue;
      out.push(...listMarkdownFiles(join(dir, entry.name), root));
    } else if (entry.name.toLowerCase().endsWith('.md')) {
      out.push(relative(root, join(dir, entry.name)).replace(/\\/g, '/'));
    }
  }
  return out.sort();
}

export function checkMarkdownHygiene(root = repositoryRoot) {
  const errors = [];
  for (const rel of listMarkdownFiles(root, root)) {
    if (!ALLOWED_MARKDOWN.has(rel) && !ALLOWED_RELEASE_NOTE.test(rel)) {
      errors.push(`Unexpected markdown document \`${rel}\`: keep non-obvious rationale in code comments and product docs in README.md.`);
    }
  }
  return errors;
}

export function checkArchitecture(root = repositoryRoot) {
  return [
    ...checkContractParity(root),
    ...checkSettingsSync(root),
    ...checkAppBoundaries(root),
    ...checkEngineAndHostInvariants(root),
    ...checkReleaseDocs(root),
    ...checkMarkdownHygiene(root),
  ];
}

if (process.argv[1] && resolve(process.argv[1]) === fileURLToPath(import.meta.url)) {
  const errors = checkArchitecture(repositoryRoot);
  if (errors.length) {
    console.error(`Architecture check failed (${errors.length} issue${errors.length === 1 ? '' : 's'}):`);
    for (const err of errors) console.error(`- ${err}`);
    process.exit(1);
  }
  console.log('Architecture invariants OK (contract parity, settings sync, colors, app boundaries, link/storage/CLI isolation, release repo/docs, markdown hygiene).');
}
