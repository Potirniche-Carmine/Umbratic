import test from 'node:test';
import assert from 'node:assert/strict';
import {patchById, removeByIds, reorderByIds, restoreById, restoreRemoved} from '../../packages/app/src/optimistic.ts';

test('patchById updates the target item and keeps its previous snapshot', () => {
  const list = [{id: 'a', name: 'One'}, {id: 'b', name: 'Two'}];
  const {next, prev} = patchById(list, 'b', {name: 'Renamed'});
  assert.deepEqual(prev, {id: 'b', name: 'Two'});
  assert.deepEqual(next, [{id: 'a', name: 'One'}, {id: 'b', name: 'Renamed'}]);
  assert.equal(next[0], list[0]);
});

test('patchById returns the original list when the id is missing', () => {
  const list = [{id: 'a', name: 'One'}];
  const {next, prev} = patchById(list, 'missing', {name: 'Nope'});
  assert.equal(prev, null);
  assert.equal(next, list);
});

test('restoreById puts back the previous item only when its ticket is still active', () => {
  const current = [{id: 'a', name: 'New'}];
  const prev = {id: 'a', name: 'Old'};
  assert.deepEqual(restoreById(current, prev, 3, 3), [{id: 'a', name: 'Old'}]);
  assert.equal(restoreById(current, prev, 4, 3), current);
  assert.equal(restoreById(current, prev, undefined, 3), current);
});

test('removeByIds and restoreRemoved round-trip items in their original positions', () => {
  const list = [{id: 'a'}, {id: 'b'}, {id: 'c'}, {id: 'd'}];
  const {next, removed} = removeByIds(list, ['b', 'd']);
  assert.deepEqual(next, [{id: 'a'}, {id: 'c'}]);
  assert.deepEqual(restoreRemoved(next, removed), list);
  // Already restored items are not duplicated.
  assert.deepEqual(restoreRemoved(list, removed), list);
});

test('reorderByIds sorts known ids first and keeps unknown items at the end', () => {
  const list = [{id: 'a'}, {id: 'b'}, {id: 'c'}, {id: 'd'}];
  assert.deepEqual(reorderByIds(list, ['c', 'a']).map(item => item.id), ['c', 'a', 'b', 'd']);
});
