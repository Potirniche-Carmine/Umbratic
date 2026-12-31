import test from 'node:test';
import assert from 'node:assert/strict';
import {codeRuns, columnWeights, groupMarkdownSections, isRunnableLang, opaqueOver, parseBlocks, placePictures, prepareShellCommand, tableCells} from '../../packages/app/src/markdownBlocks.ts';

test('a pipe table becomes a table block with its header, alignments and cells', () => {
  const blocks = parseBlocks([
    '| Term | What it is in the code |',
    '|---|---|',
    '| Customer | Tenant row with a parent tree and a generated `customer_key` |',
    '| Ledger | Database servers of three build types |',
  ].join('\n'));
  assert.deepEqual(blocks, [{
    type: 'table', align: [null, null], header: ['Term', 'What it is in the code'],
    rows: [['Customer', 'Tenant row with a parent tree and a generated `customer_key`'], ['Ledger', 'Database servers of three build types']],
  }]);
});

test('a table takes alignments, optional end pipes, escaped pipes, and short or long rows', () => {
  const [table] = parseBlocks('a | b | c | d\n:--- | :---: | ---: | ---\n`x \\| y` | 2\n1 | 2 | 3 | 4 | 5');
  assert.deepEqual(table.align, ['left', 'center', 'right', null]);
  assert.deepEqual(table.rows, [['`x | y`', '2', '', ''], ['1', '2', '3', '4']]);
  assert.deepEqual(tableCells('| a \\| b | c |'), ['a | b', 'c']);
});

test('a table right under a paragraph line ends the paragraph, and ends itself at a blank or pipeless line', () => {
  assert.deepEqual(parseBlocks('Here is the map:\n| A | B |\n|---|---|\n| 1 | 2 |\nAfter it.').map(b => b.type), ['paragraph', 'table', 'paragraph']);
  assert.deepEqual(parseBlocks('| A | B |\n|---|---|\n| 1 | 2 |\n\n| 3 | 4 |').map(b => b.type), ['table', 'paragraph']);
});

test('pipes in ordinary prose are not a table', () => {
  assert.deepEqual(parseBlocks('Run `a | b` and pick yes | no.\nThen carry on.'), [{type: 'paragraph', text: 'Run `a | b` and pick yes | no.\nThen carry on.'}]);
  // A delimiter row with a different number of cells does not make a table.
  assert.deepEqual(parseBlocks('a | b | c\n---|---').map(b => b.type), ['paragraph']);
  // Long pipe-less text before a table parses cleanly and stays fast.
  const filler = Array.from({length: 400}, (_, i) => `line ${i} without separators`).join('\n');
  const blocks = parseBlocks(`${filler}\n\n| K | V |\n|---|---|\n| 1 | 2 |\n\n${filler}`);
  assert.deepEqual(blocks.map(b => b.type), ['paragraph', 'table', 'paragraph']);
});

test('column weights follow the longest text, clamped, and ignore a link address', () => {
  const {weight, word} = columnWeights({header: ['Id', 'Text'], rows: [['1', `[x](https://example.com/${'p'.repeat(80)})`], ['2', 'a'.repeat(100)]]});
  assert.deepEqual(weight, [4, 36]);
  assert.equal(word[0], 2);
});

test('nested list items keep their depth from leading spaces or tabs', () => {
  const [list] = parseBlocks('- one\n  - two\n    - three\n  - back\n- top\n\t- tabbed\n   1. numbered');
  assert.equal(list.type, 'list');
  assert.deepEqual(list.items.map(i => [i.marker, i.text, i.depth]), [
    ['•', 'one', 0], ['•', 'two', 1], ['•', 'three', 2], ['•', 'back', 1], ['•', 'top', 0], ['•', 'tabbed', 1], ['1.', 'numbered', 1],
  ]);
});

test('an ordered list keeps its numbers as written and takes bullet sub-items', () => {
  const blocks = parseBlocks('1. first\n   - detail\n3) third');
  assert.deepEqual(blocks, [{type: 'list', ordered: true, items: [
    {marker: '1.', text: 'first', depth: 0}, {marker: '•', text: 'detail', depth: 1}, {marker: '3.', text: 'third', depth: 0},
  ]}]);
});

test('task items carry an open or done box', () => {
  const [list] = parseBlocks('- [ ] write tests\n- [x] fix tables\n- [X] done too\n- [link](x) not a task');
  assert.deepEqual(list.items.map(i => i.task), [false, true, true, undefined]);
  assert.deepEqual(list.items.map(i => i.text), ['write tests', 'fix tables', 'done too', '[link](x) not a task']);
});

test('quote lines join into one quote, and a blank line ends it', () => {
  assert.deepEqual(parseBlocks('> first **bold**\n> second\n>\n> > nested\n\n> another'), [
    {type: 'quote', text: 'first **bold**\nsecond\n\nnested'}, {type: 'quote', text: 'another'},
  ]);
});

test('rules, setext headings, and list items are told apart', () => {
  assert.deepEqual(parseBlocks('Intro\n\n---\n\nAfter').map(b => b.type), ['paragraph', 'rule', 'paragraph']);
  assert.deepEqual(parseBlocks('* * *\n___\n***'), [{type: 'rule'}, {type: 'rule'}, {type: 'rule'}]);
  assert.deepEqual(parseBlocks('Title\n---'), [{type: 'heading', text: 'Title', level: 2}]);
  assert.deepEqual(parseBlocks('Title\n==='), [{type: 'heading', text: 'Title', level: 1}]);
  assert.deepEqual(parseBlocks('- item\n---').map(b => b.type), ['list', 'rule']);
  assert.deepEqual(parseBlocks('## Two\n#### Four').map(b => b.level), [2, 4]);
});

test('fences open with ``` or ~~~ and close only on a run at least as long', () => {
  assert.deepEqual(parseBlocks('~~~py\nprint(1)\n~~~'), [{type: 'code', text: 'print(1)', lang: 'py'}]);
  assert.deepEqual(parseBlocks('````md\n```js\nx\n```\n````\nafter'), [{type: 'code', text: '```js\nx\n```', lang: 'md'}, {type: 'paragraph', text: 'after'}]);
  assert.deepEqual(parseBlocks('```\nopen while streaming'), [{type: 'code', text: 'open while streaming', lang: undefined}]);
});

test('a details fold shows its summary as a heading and drops its tags', () => {
  assert.deepEqual(parseBlocks('<details>\n<summary>More</summary>\n\nHidden text\n</details>'), [
    {type: 'heading', text: 'More', level: 4}, {type: 'paragraph', text: 'Hidden text'},
  ]);
});

test('the shapes that parsed before still parse the same way', () => {
  assert.deepEqual(parseBlocks('Hello\nworld\n\n# Title #\n\n```ts\nconst a = 1;\n```\n- a\n- b\n  carried on\n\n1. one\n2. two'), [
    {type: 'paragraph', text: 'Hello\nworld'},
    {type: 'heading', text: 'Title', level: 1},
    {type: 'code', text: 'const a = 1;', lang: 'ts'},
    {type: 'list', ordered: false, items: [{marker: '•', text: 'a', depth: 0}, {marker: '•', text: 'b carried on', depth: 0}]},
    {type: 'list', ordered: true, items: [{marker: '1.', text: 'one', depth: 0}, {marker: '2.', text: 'two', depth: 0}]},
  ]);
  assert.deepEqual(parseBlocks('\\# not a heading\n\\- not an item'), [{type: 'paragraph', text: '\\# not a heading\n\\- not an item'}]);
});

test('inline code is cut where a line can break inside it, and its runs put back are the code exactly', () => {
  assert.deepEqual(codeRuns('AtomicChat/Qwen4-35B-A3B-Uncensored-GGUF'),
    ['AtomicChat', '/', 'Qwen4', '-', '35B', '-', 'A3B', '-', 'Uncensored', '-', 'GGUF']);
  assert.deepEqual(codeRuns('npm run build:macos'), ['npm', ' ', 'run', ' ', 'build', ':', 'macos']);
  assert.deepEqual(codeRuns('9f86d081884c7d65'), ['9f86d081884c7d65']);
  assert.deepEqual(codeRuns(' @worker-2 '), [' ', '@', 'worker', '-', '2', ' ']);
  assert.deepEqual(codeRuns('日本語'), ['日', '本', '語']);
  assert.deepEqual(codeRuns('a 👩‍💻 é'), ['a', ' ', '👩‍💻', ' ', 'é']);
  for (const code of ['x', 'a  b', 'path/to/file.ts:12', 'été_x', '\u{1F600}-\uD800']) assert.equal(codeRuns(code).join(''), code);
  assert.deepEqual(codeRuns(''), []);
});

test('groupMarkdownSections merges lists into prose only when requested for iOS multi-paragraph selection', () => {
  const blocks = parseBlocks('Intro paragraph.\n\n## Findings\n\n1. First item\n2. Second item\n\nClosing paragraph.\n\n```ts\nconst x = 1;\n```\n\nAfter code.');
  assert.deepEqual(groupMarkdownSections(blocks, false).map(s => s.type), ['prose', 'list', 'prose', 'code', 'prose']);
  const merged = groupMarkdownSections(blocks, true);
  assert.deepEqual(merged.map(s => s.type), ['prose', 'code', 'prose']);
  assert.equal(merged[0].type, 'prose');
  assert.deepEqual(merged[0].blocks.map(b => b.type), ['paragraph', 'heading', 'list', 'paragraph']);
});

test('a ground that shows through is given as the solid colour it looks on the window', () => {
  assert.equal(opaqueOver('#ffffff0f', '#1c1c1e'), '#29292b');
  assert.equal(opaqueOver('#ffffff0f', '#2c2c2e'), '#38383a');
  assert.equal(opaqueOver('#7db9f233', '#1c1c1e'), '#2f3b48');
  assert.equal(opaqueOver('#f4f4f1', '#ffffff'), '#f4f4f1');
  assert.equal(opaqueOver('#000000ff', '#ffffff'), '#000000');
  assert.equal(opaqueOver('rgba(0,0,0,0.1)', '#ffffff'), 'rgba(0,0,0,0.1)');
});

test('runnable code blocks accept shell languages and no language, and console strips leading prompts', () => {
  for (const lang of [undefined, '', '  ', 'bash', 'SH', 'shell', 'zsh', 'console', 'terminal', 'powershell', 'ps1', 'pwsh', 'cmd', 'bat']) {
    assert.equal(isRunnableLang(lang), true, `expected ${String(lang)} to be runnable`);
  }
  for (const lang of ['js', 'ts', 'typescript', 'python', 'rust', 'json', 'yaml', 'diff', 'text', 'md']) {
    assert.equal(isRunnableLang(lang), false, `expected ${lang} not to be runnable`);
  }
  assert.equal(prepareShellCommand('$ echo hi\n$ ls -la\nplain', 'console'), 'echo hi\nls -la\nplain');
  assert.equal(prepareShellCommand('  $ wrangler login', 'CONSOLE'), 'wrangler login');
  assert.equal(prepareShellCommand('$ echo hi', 'bash'), '$ echo hi');
  assert.equal(prepareShellCommand('echo hi'), 'echo hi');
});

test('pictures are drawn where a reply shows them, and those with no place come last', () => {
  const image = source => ({path: `kept/${source.split('/').pop()}`, mediaType: 'image/png', source});
  const [a, b, c] = ['/shots/a.png', '/my shots/b 1.png', '/c.png'].map(image);
  const placed = (body, images) => placePictures(parseBlocks(body), images)
    .map(block => (block.type === 'pictures' ? block.pictures.map(item => `${item.label}:${item.image.path}`) : block.type === 'list' ? block.items.map(item => `${item.marker} ${item.text}`) : block.text));
  assert.deepEqual(placed('Done:\n\n![The rail](/shots/a.png)\n![Notes](</my shots/b 1.png> "Notes")\n\nThat is all.', [a, b]),
    ['Done:', ['The rail:kept/a.png', 'Notes:kept/b 1.png'], 'That is all.']);
  assert.deepEqual(placed('Before ![x](/shots/a.png) after', [a]), ['Before', ['x:kept/a.png'], 'after']);
  assert.deepEqual(placed('1. Home ![h](/shots/a.png)\n2. Next', [a]), [['1. Home'], ['h:kept/a.png'], ['2. Next']]);
  assert.deepEqual(placed('- ![h](/shots/a.png)\n- Next', [a]), [['h:kept/a.png'], ['• Next']]);
  // A video that is linked to keeps its words and is shown once, after them; a picture linked to is only a link.
  const film = {...image('/tmp/my film.mp4'), video: 'kept/1-my film.mp4'};
  assert.deepEqual(placed('- **Video:** [film.mp4](file:///tmp/my%20film.mp4)\n- Next [again](</tmp/my film.mp4>)', [film]),
    [['• **Video:** [film.mp4](file:///tmp/my%20film.mp4)'], ['film.mp4:kept/my film.mp4'], ['• Next [again](</tmp/my film.mp4>)']]);
  assert.deepEqual(placed('![The film](/tmp/my film.mp4)', [film]), [['The film:kept/my film.mp4']]);
  assert.deepEqual(placed('See [a](/shots/a.png). ![x](/shots/a.png)', [a]), ['See [a](/shots/a.png).', ['x:kept/a.png']]);
  // One in a table has no room of its own; one the engine did not keep stays a link in its words.
  assert.deepEqual(placed('> ![q](/c.png)\n\n![gone](/gone.png)', [c]), ['![q](/c.png)', '![gone](/gone.png)', [':kept/c.png']]);
  assert.deepEqual(groupMarkdownSections(placePictures(parseBlocks('One\n\n![x](/shots/a.png)\n\n![y](/c.png)\n\nTwo'), [a, c])).map(section => section.type), ['prose', 'pictures', 'prose']);
});
