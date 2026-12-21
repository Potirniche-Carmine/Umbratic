import assert from 'node:assert/strict';
import test from 'node:test';
import {dragOffset, dropIndex, moved, rowShift} from '../../packages/app/src/reorder.ts';

test('a row is dropped where it is more than half way into', () => {
  assert.equal(dropIndex(1, 0, 33, 4), 1);
  assert.equal(dropIndex(1, 16, 33, 4), 1);
  assert.equal(dropIndex(1, 17, 33, 4), 2);
  assert.equal(dropIndex(1, -17, 33, 4), 0);
  assert.equal(dropIndex(0, 66, 33, 4), 2);
});

test('a row stays within the list', () => {
  assert.equal(dropIndex(1, 1000, 33, 4), 3);
  assert.equal(dropIndex(2, -1000, 33, 4), 0);
  assert.equal(dragOffset(1, 1000, 33, 4), 66);
  assert.equal(dragOffset(1, -1000, 33, 4), -33);
});

test('a list not yet measured moves nothing', () => {
  assert.equal(dropIndex(2, 50, 0, 4), 2);
});

test('the rows between step aside', () => {
  assert.deepEqual([0, 1, 2, 3].map(index => rowShift(index, 0, 2, 33)), [0, -33, -33, 0]);
  assert.deepEqual([0, 1, 2, 3].map(index => rowShift(index, 3, 1, 33)), [0, 33, 33, 0]);
  assert.deepEqual([0, 1, 2].map(index => rowShift(index, 1, 1, 33)), [0, 0, 0]);
});

test('a row moves to its new place', () => {
  assert.deepEqual(moved(['a', 'b', 'c', 'd'], 0, 2), ['b', 'c', 'a', 'd']);
  assert.deepEqual(moved(['a', 'b', 'c', 'd'], 3, 0), ['d', 'a', 'b', 'c']);
});
