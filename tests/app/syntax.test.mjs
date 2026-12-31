import test from 'node:test';
import assert from 'node:assert/strict';
import {codedFileLink, detectLanguage, linkAddress, namesFile, parseFileRef, tokenizeCode} from '../../packages/app/src/syntax.ts';

test('parseFileRef extracts path, line, and line range while keeping Windows drive letters', () => {
  assert.deepEqual(parseFileRef('src/engine.rs:120'), {path: 'src/engine.rs', line: 120});
  assert.deepEqual(parseFileRef('src/engine.rs:120:14'), {path: 'src/engine.rs', line: 120});
  assert.deepEqual(parseFileRef('packages/app/src/App.tsx#L42'), {path: 'packages/app/src/App.tsx', line: 42, endLine: undefined});
  assert.deepEqual(parseFileRef('packages/app/src/App.tsx#L42-L58'), {path: 'packages/app/src/App.tsx', line: 42, endLine: 58});
  assert.deepEqual(parseFileRef('C:\\Users\\dev\\App.tsx:18'), {path: 'C:\\Users\\dev\\App.tsx', line: 18});
  assert.deepEqual(parseFileRef('CHANGELOG.md'), {path: 'CHANGELOG.md'});
});

test('detectLanguage recognizes file extensions, bare filenames, and Markdown fence tags', () => {
  assert.equal(detectLanguage('packages/app/src/App.tsx:42'), 'ts');
  assert.equal(detectLanguage('crates/umbratic-engine/src/engine.rs'), 'rust');
  assert.equal(detectLanguage('CHANGELOG.md'), 'markdown');
  assert.equal(detectLanguage('Cargo.toml'), 'toml');
  assert.equal(detectLanguage('Main.cpp'), 'c');
  assert.equal(detectLanguage('Dockerfile'), 'shell');
  assert.equal(detectLanguage('python'), 'python');
  assert.equal(detectLanguage('unknown.xyz'), 'plain');
});

test('tokenizeCode highlights keywords, strings, comments, numbers, types, and functions across lines', () => {
  const sample = [
    '/* multi-line',
    '   comment */',
    'export function greet(user: User): string {',
    '  const count = 42; // inline',
    '  return `Hello ${user.name}`;',
    '}',
  ].join('\n');
  const lines = tokenizeCode(sample, 'ts');
  assert.equal(lines.length, 6);
  assert.deepEqual(lines[0], [{text: '/* multi-line', kind: 'comment'}]);
  assert.deepEqual(lines[1], [{text: '   comment */', kind: 'comment'}]);
  assert.ok(lines[2].some(t => t.text === 'export' && t.kind === 'keyword'));
  assert.ok(lines[2].some(t => t.text === 'greet' && t.kind === 'function'));
  assert.ok(lines[2].some(t => t.text === 'User' && t.kind === 'type'));
  assert.ok(lines[2].some(t => t.text === 'string' && t.kind === 'type'));
  assert.ok(lines[3].some(t => t.text === '42' && t.kind === 'number'));
  assert.ok(lines[3].some(t => t.text === '// inline' && t.kind === 'comment'));
  assert.ok(lines[4].some(t => t.text === '`Hello ${user.name}`' && t.kind === 'string'));
  // Exact source text is preserved losslessly across every line.
  assert.equal(lines.map(row => row.map(t => t.text).join('')).join('\n'), sample);
});

test('tokenizeCode handles Rust lifetimes, macros, attributes, and JSON keys cleanly', () => {
  const rust = '#[derive(Debug)]\npub fn read<\'a>(path: &\'a str) -> Result<String, ()> {\n    println!("ok");\n}';
  const rustLines = tokenizeCode(rust, 'rust');
  assert.ok(rustLines[0].some(t => t.text === '#[' && t.kind === 'tag'));
  assert.ok(rustLines[1].some(t => t.text === "'a" && t.kind === 'type'));
  assert.ok(rustLines[2].some(t => t.text === 'println!' && t.kind === 'function'));
  assert.equal(rustLines.map(row => row.map(t => t.text).join('')).join('\n'), rust);

  const json = '{\n  "version": "0.1.0",\n  "count": 3,\n  "enabled": true\n}';
  const jsonLines = tokenizeCode(json, 'json');
  assert.ok(jsonLines[1].some(t => t.text === '"version"' && t.kind === 'property'));
  assert.ok(jsonLines[1].some(t => t.text === '"0.1.0"' && t.kind === 'string'));
  assert.ok(jsonLines[2].some(t => t.text === '3' && t.kind === 'number'));
  assert.ok(jsonLines[3].some(t => t.text === 'true' && t.kind === 'keyword'));
  assert.equal(jsonLines.map(row => row.map(t => t.text).join('')).join('\n'), json);
});

test('tokenizeCode handles CSS /*/ comments cleanly and guards ultra-long minified lines', () => {
  const css = '/*/ still a comment\n   until here */\n.btn { color: #fff; }';
  const cssLines = tokenizeCode(css, 'css');
  assert.deepEqual(cssLines[0], [{text: '/*/ still a comment', kind: 'comment'}]);
  assert.deepEqual(cssLines[1], [{text: '   until here */', kind: 'comment'}]);
  assert.ok(cssLines[2].some(t => t.text === '#fff' && t.kind === 'number'));
  assert.equal(cssLines.map(row => row.map(t => t.text).join('')).join('\n'), css);

  const minified = 'const x=1;'.repeat(300);
  const minLines = tokenizeCode(minified, 'js');
  assert.deepEqual(minLines, [[{text: minified, kind: 'plain'}]]);
});

test('namesFile accepts files, dotfiles, known extensionless files, and line-suffixed paths', () => {
  assert.equal(namesFile('App.tsx'), true);
  assert.equal(namesFile('src/engine.rs'), true);
  assert.equal(namesFile('umbratic-promo-sample.mp4'), true);
  assert.equal(namesFile('/tmp/my film.mov'), true);
  assert.equal(namesFile('CHANGELOG.md'), true);
  assert.equal(namesFile('C:\\Users\\dev\\App.tsx'), true);

  assert.equal(namesFile('.gitignore'), true);
  assert.equal(namesFile('.env'), true);
  assert.equal(namesFile('packages/.prettierrc'), true);

  assert.equal(namesFile('Makefile'), true);
  assert.equal(namesFile('Dockerfile'), true);
  assert.equal(namesFile('LICENSE'), true);
  assert.equal(namesFile('tools/Makefile'), true);

  assert.equal(namesFile('App.tsx:42'), true);
  assert.equal(namesFile('src/engine.rs:120:14'), true);
  assert.equal(namesFile('packages/app/src/App.tsx#L42-L58'), true);
  assert.equal(namesFile('scripts/build:12'), true);
});

test('namesFile rejects folders, globs, flags, and non-file inline code', () => {
  assert.equal(namesFile('ReluaWebsite/'), false);
  assert.equal(namesFile('crates/umbratic-engine/'), false);
  assert.equal(namesFile('src\\'), false);
  assert.equal(namesFile('packages/app'), false);
  assert.equal(namesFile('.git'), false);
  assert.equal(namesFile('.github'), false);
  assert.equal(namesFile('.vscode'), false);
  assert.equal(namesFile('.'), false);
  assert.equal(namesFile('..'), false);

  assert.equal(namesFile('src/*.ts'), false);
  assert.equal(namesFile('**/*.rs'), false);

  assert.equal(namesFile(''), false);
  assert.equal(namesFile('--watch'), false);
  assert.equal(namesFile('npm test'), false);
  assert.equal(namesFile('event.type'), false);
  assert.equal(namesFile('127.0.0.1'), false);
});


test('namesFile knows documents, with spaces and accents where they cannot be a command', () => {
  for (const name of ['deck.pptx', 'out/report.docx', 'a.xlsx', 'b.odt', 'c.ods', 'd.odp', 'data.tsv', '/home/ada/My Reports/Q3 plan.pdf',
    '~/Documents/final deck.pptx', './out/my chart.svg', 'Quarterly Report (final).docx', '2026 budget.xlsx', 'annual report.pdf', 'my chart.svg', 'C:\\Users\\Ada\\My Files\\a.pdf', 'résumé.pdf']) {
    assert.equal(namesFile(name), true, name);
  }
  for (const code of ['open report.pdf', 'cat docs/a.md', 'pdftoppm -png a.pdf', 'Open /tmp/a.pdf', 'python make report.csv', 'cp ./a.pdf ./b.pdf', 'My notes.rs', '*.pdf', 'Save as PDF']) {
    assert.equal(namesFile(code), false, code);
  }
});

test('linkAddress takes a document path whole and leaves titles and web addresses alone', () => {
  assert.equal(linkAddress('/tmp/My Deck.pptx'), '/tmp/My Deck.pptx');
  assert.equal(linkAddress('<out/My Deck.pptx>'), 'out/My Deck.pptx');
  assert.equal(linkAddress('out/My%20Deck.pptx'), 'out/My Deck.pptx');
  assert.equal(linkAddress('file:///tmp/a%20b.pdf'), '/tmp/a b.pdf');
  assert.equal(linkAddress('src/a.rs "The engine"'), 'src/a.rs');
  assert.equal(linkAddress('docs/a.md "Read me.md"'), 'docs/a.md');
  assert.equal(linkAddress('https://example.com/a%20b.pdf'), 'https://example.com/a%20b.pdf');
});

test('a link to a file that was put in backticks whole is a file, and other code is not', () => {
  assert.deepEqual(codedFileLink('[useEngine.ts](file:///Users/me/Projects/App/src/useEngine.ts)'), {label: 'useEngine.ts', path: '/Users/me/Projects/App/src/useEngine.ts'});
  assert.deepEqual(codedFileLink('[notes](docs/my%20notes.md)'), {label: 'notes', path: 'docs/my notes.md'});
  assert.deepEqual(codedFileLink('[store.rs](file:///a/store.rs#L12)'), {label: 'store.rs', path: '/a/store.rs#L12'});
  for (const code of ['[link](https://example.com/a.md)', '[a](b)', 'items[0](run)', '[x]', 'f(a.ts)', '[label](javascript:a.js)']) assert.equal(codedFileLink(code), null, code);
});
