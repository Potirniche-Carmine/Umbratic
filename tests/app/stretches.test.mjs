import test from 'node:test';
import assert from 'node:assert/strict';
import {stepPictures, stepRows} from '../../packages/app/src/runs.ts';
import {actOf, stretches, summary} from '../../packages/app/src/stretches.ts';

let id = 0;
const step = (kind, body, extra = {}) => ({
  id: ++id, channelId: 'c', runId: 'r', handle: 'lead', after: 0, kind, body, detail: null, at: id, call: null, within: null, act: null, ...extra,
});
const tool = (act, body, detail = null) => step('tool', body, {act, detail});
const said = body => step('text', body);
const printed = body => step('output', body);
const line = steps => summary(stepRows(steps));

test('the tools used between two things the agent wrote are one stretch, keyed by its first step', () => {
  const steps = [said('Looking.'), tool('read', 'Reading a.ts'), tool('run', 'Running ls', 'ls'), printed('a.ts'), said('Found it.'), tool('edit', 'Editing a.ts')];
  const parts = stretches(stepRows(steps));
  assert.deepEqual(parts.map(part => part.type), ['said', 'tools', 'said', 'tools']);
  assert.equal(parts[1].key, `tools-${steps[1].id}`);
  assert.equal(parts[1].rows.length, 2);
  assert.equal(parts[1].rows[1].output, steps[3]);
  // A stretch that grows keeps its key, so its line is not drawn anew.
  const grown = stretches(stepRows([...steps, tool('run', 'Running git status', 'git status')]));
  assert.equal(grown[3].key, parts[3].key);
  assert.equal(grown[3].rows.length, 2);
  assert.deepEqual(stretches([]), []);
});

test('a stretch reads as its kinds of action in the order each first came, past tense with counts', () => {
  const commands = count => Array.from({length: count}, (_, index) => tool('run', `Running step ${index}`, `step ${index}`));
  assert.equal(line(commands(9)), 'Ran 9 commands');
  assert.equal(line([tool('edit', 'Editing engine.rs', 'crates/engine.rs'), ...commands(1)]), 'Edited engine.rs, ran a command');
  assert.equal(line([...commands(2), tool('read', 'Reading after.png', 'shots/after.png')]), 'Ran 2 commands, read after.png');
  assert.equal(line([
    ...commands(10), tool('agent', 'Working with a sub-agent', 'Find the tests.'), tool('other', 'Using ToolSearch'),
    tool('taskAdded', 'Added task One'), tool('taskAdded', 'Added task Two'), tool('taskAdded', 'Added task Three'),
  ]), 'Ran 10 commands, ran a subagent, used a tool, added task 3 times');
  assert.equal(line([tool('taskCompleted', 'Completed task One'), tool('taskStarted', 'Started task Two')]), 'Completed task, started task');
  assert.equal(line([tool('search', 'Searching the folder', 'fn main'), tool('web', 'Searching the web', 'rust'), tool('web', 'Searching the web', 'tokio')]),
    'Searched the folder, searched the web 2 times');
});

test('a file read or changed again counts once, and several files are counted', () => {
  const reads = ['a.ts', 'b.ts', 'a.ts', 'c.ts'].map(name => tool('read', `Reading ${name}`, `src/${name}`));
  assert.equal(line(reads), 'Read 3 files');
  assert.equal(line([tool('edit', 'Editing a.ts', 'src/a.ts'), tool('edit', 'Editing a.ts', 'src/a.ts')]), 'Edited a.ts');
  // One step can change several files; one that names none counts as one.
  assert.equal(line([tool('edit', 'Editing files', 'src/a.ts\nsrc/b.ts')]), 'Edited a.ts and b.ts');
  assert.equal(line([tool('edit', 'Editing files', 'src/a.ts\nsrc/b.ts\nsrc/c.ts')]), 'Edited 3 files');
  assert.equal(line([tool('read', 'Using view_file', '{"AbsolutePath":"x"}')]), 'Read a file');
  // A path the words already end with is not given again.
  assert.equal(line([tool('read', 'Reading a.md')]), 'Read a.md');
});

test('a step kept before steps said what they did is read by its words', () => {
  const rows = stepRows([
    tool(null, 'Reading a.ts', 'src/a.ts'), tool(null, 'Editing b.ts'), tool(null, 'List the files', 'ls'), printed('a.ts'),
    tool(null, 'Searching the web', 'rust'), tool(null, 'Searching the folder'), tool(null, 'Working with a sub-agent'), tool(null, 'Using lookup'),
  ]);
  assert.deepEqual(rows.map(actOf), ['read', 'edit', 'run', 'web', 'search', 'agent', 'other']);
  // What nothing in sight printed, as on the first page of a long log, was a command's.
  assert.equal(line([printed('done')]), 'Ran a command');
});

test('a tool step that looked at pictures shows them, and the line that sums up its stretch reads as before', () => {
  const shot = {path: '/data/images/c/a1b2c3d4.png', mediaType: 'image/png'};
  const looked = step('tool', 'Reading screen.png', {act: 'read', images: [shot]});
  const steps = [looked, tool('read', 'Reading b.ts'), tool('run', 'Running ls', 'ls')];
  assert.deepEqual(stepPictures(looked), [shot]);
  assert.deepEqual(stepPictures(steps[1]), []);
  assert.deepEqual(stepPictures(step('tool', 'Reading old.png', {act: 'read', images: []})), []);
  // Only a tool's: words written on the way show none, whatever they carry.
  assert.deepEqual(stepPictures(step('text', 'Looked.', {images: [shot]})), []);
  assert.equal(line(steps), line(steps.map(({images, ...rest}) => rest)));
});
