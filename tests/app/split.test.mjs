import assert from 'node:assert/strict';
import test from 'node:test';
import {
  applyDropToSplit,
  clampSplitRatio,
  closeSplitPane,
  dropSideForPoint,
  MAX_SPLIT_RATIO,
  MIN_SPLIT_RATIO,
  pickSplitTarget,
  reconcileSplit,
} from '../../packages/app/src/split.ts';

test('pickSplitTarget prefers the next chat in the same folder, then falls back to other folders', () => {
  const list = [
    {id: 'a1', folderId: 'f1'},
    {id: 'a2', folderId: 'f1'},
    {id: 'a3', folderId: 'f1'},
    {id: 'b1', folderId: 'f2'},
  ];
  assert.equal(pickSplitTarget(list, 'a1', 'f1'), 'a2');
  assert.equal(pickSplitTarget(list, 'a3', 'f1'), 'a1');
  assert.equal(pickSplitTarget(list, 'b1', 'f2'), 'a1');
  assert.equal(pickSplitTarget([{id: 'only', folderId: 'f1'}], 'only', 'f1'), null);
});

test('pickSplitTarget brings back the chat split view showed last, while it is still there', () => {
  const list = [
    {id: 'a1', folderId: 'f1'},
    {id: 'a2', folderId: 'f1'},
    {id: 'b1', folderId: 'f2'},
  ];
  assert.equal(pickSplitTarget(list, 'a1', 'f1', 'b1'), 'b1');
  assert.equal(pickSplitTarget(list, 'a1', 'f1', 'a1'), 'a2');
  assert.equal(pickSplitTarget(list, 'a1', 'f1', 'gone'), 'a2');
  assert.equal(pickSplitTarget([{id: 'only', folderId: 'f1'}], 'only', 'f1', 'gone'), null);
});

test('dropSideForPoint detects left half, right half, and outside clicks', () => {
  const rect = {x: 300, y: 40, width: 800, height: 600};
  assert.equal(dropSideForPoint(299, 200, rect), null);
  assert.equal(dropSideForPoint(450, 200, rect), 'left');
  assert.equal(dropSideForPoint(700, 200, rect), 'right');
  assert.equal(dropSideForPoint(1101, 200, rect), null);
  assert.equal(dropSideForPoint(500, 20, rect), null);
});

test('applyDropToSplit splits single panes, replaces sides, and swaps panes cleanly', () => {
  // Single pane [a]: drop b on right -> [a | b]
  assert.deepEqual(applyDropToSplit('a', null, 'b', 'right'), {primaryId: 'a', secondaryId: 'b', activePane: 'secondary'});
  // Single pane [a]: drop b on left -> [b | a]
  assert.deepEqual(applyDropToSplit('a', null, 'b', 'left'), {primaryId: 'b', secondaryId: 'a', activePane: 'primary'});
  // Single pane [a]: drop a on right -> stays single [a]
  assert.deepEqual(applyDropToSplit('a', null, 'a', 'right'), {primaryId: 'a', secondaryId: null, activePane: 'primary'});
  // Split [a | b]: drop c on left -> [c | b]
  assert.deepEqual(applyDropToSplit('a', 'b', 'c', 'left'), {primaryId: 'c', secondaryId: 'b', activePane: 'primary'});
  // Split [a | b]: drop c on right -> [a | c]
  assert.deepEqual(applyDropToSplit('a', 'b', 'c', 'right'), {primaryId: 'a', secondaryId: 'c', activePane: 'secondary'});
  // Split [a | b]: drop b on left -> swaps to [b | a]
  assert.deepEqual(applyDropToSplit('a', 'b', 'b', 'left'), {primaryId: 'b', secondaryId: 'a', activePane: 'primary'});
  // Split [a | b]: drop a on right -> swaps to [b | a]
  assert.deepEqual(applyDropToSplit('a', 'b', 'a', 'right'), {primaryId: 'b', secondaryId: 'a', activePane: 'secondary'});
});

test('closeSplitPane promotes remaining chat and reconcileSplit prunes deleted or duplicate panes', () => {
  assert.deepEqual(closeSplitPane('a', 'b', 'secondary'), {primaryId: 'a', secondaryId: null, activePane: 'primary'});
  assert.deepEqual(closeSplitPane('a', 'b', 'primary'), {primaryId: 'b', secondaryId: null, activePane: 'primary'});
  assert.equal(reconcileSplit('a', 'b', new Set(['a', 'b'])), 'b');
  assert.equal(reconcileSplit('a', 'a', new Set(['a', 'b'])), null);
  assert.equal(reconcileSplit('a', 'b', new Set(['a'])), null);
  assert.equal(clampSplitRatio(0.1), MIN_SPLIT_RATIO);
  assert.equal(clampSplitRatio(0.95), MAX_SPLIT_RATIO);
  assert.equal(clampSplitRatio(Number.NaN), 0.5);
});
