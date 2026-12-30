import test from 'node:test';
import assert from 'node:assert/strict';
import {removeByIds, reorderByIds, restoreRemoved, withoutRefused, withWaiting} from '../../packages/app/src/optimistic.ts';

const wait = (id, change) => ({id, change, under: {}});

test('a change stays on screen over what the engine says meanwhile, and refused gives back only what it changed', () => {
  const rename = wait('a', {name: 'New'}), waiting = [rename];
  assert.deepEqual(withWaiting(waiting, {id: 'a', name: 'Old', unread: 0}), {id: 'a', name: 'New', unread: 0});
  // The chat gets a message while the rename is on its way.
  const shown = withWaiting(waiting, {id: 'a', name: 'Old', unread: 3});
  assert.deepEqual(shown, {id: 'a', name: 'New', unread: 3});
  assert.deepEqual(withoutRefused(waiting, rename, shown), {id: 'a', name: 'Old', unread: 3});
  const other = {id: 'b', name: 'Two'};
  assert.equal(withWaiting(waiting, other), other);
});

test('a refused change leaves a later one of the same thing standing, which then gives back what was there first', () => {
  const first = wait('a', {name: 'One'}), second = wait('a', {name: 'Two'});
  const shown = withWaiting([first, second], {id: 'a', name: 'Old'});
  assert.equal(withoutRefused([first, second], first, shown).name, 'Two');
  assert.equal(withoutRefused([second], second, shown).name, 'Old');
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
