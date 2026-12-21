import test from 'node:test';
import assert from 'node:assert/strict';
import {holdsPress, proseRuns} from '../../packages/app/src/pressable.ts';

const element = props => ({props});

test('a run holds a press when a link, file or mention is anywhere inside it', () => {
  assert.equal(holdsPress(['plain ', element({children: ['bold']}), null]), false);
  assert.equal(holdsPress([element({children: element({onOpen() {}, children: 'site'})})]), true);
  assert.equal(holdsPress(['see ', element({onPress() {}})]), true);
});

test('only the blocks with something to tap leave the selectable field', () => {
  const link = element({onOpen() {}});
  const block = (nodes, heading = false) => ({nodes, heading});
  const blocks = [block(['Title'], true), block(['a']), block([link]), block(['b'])];
  const runs = proseRuns(blocks, true);
  assert.deepEqual(runs.map(run => [run.press, run.afterHeading]), [[false, false], [true, false], [false, false]]);
  assert.deepEqual(runs[0].nodes, ['Title', '\n', 'a']);
  assert.deepEqual(proseRuns(blocks, false).map(run => run.nodes), [['Title', '\n', 'a', '\n\n', link, '\n\n', 'b']]);
});
