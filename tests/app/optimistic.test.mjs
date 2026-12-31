import test from 'node:test';
import assert from 'node:assert/strict';
import {kept, Overlay, patch, put, reorderByIds} from '../../packages/app/src/optimistic.ts';

function asked() {
  let take, refuse;
  const promise = new Promise((resolve, reject) => { take = resolve; refuse = reject; });
  return {promise, take, refuse};
}
const rename = (id, name) => list => patch(list, [id], {name});
const overlay = list => new Overlay(list, () => undefined);

test('a change stays on screen over what the engine says meanwhile, and refused gives back only what it changed', async () => {
  const chats = overlay([{id: 'a', name: 'Old', unread: 0}, {id: 'b', name: 'Two'}]), answer = asked(), other = chats.shown[1];
  const done = chats.atOnce(rename('a', 'New'), answer.promise);
  assert.deepEqual(chats.shown[0], {id: 'a', name: 'New', unread: 0});
  // The chat gets a message while the rename is on its way.
  chats.hear(list => put(list, {id: 'a', name: 'Old', unread: 3}));
  assert.deepEqual(chats.shown[0], {id: 'a', name: 'New', unread: 3});
  assert.equal(chats.shown[1], other);
  answer.refuse(new Error('No.'));
  await assert.rejects(done, /No\./);
  assert.deepEqual(chats.shown[0], {id: 'a', name: 'Old', unread: 3});
});

test('a refused change leaves a later one of the same thing standing, which then gives back what was there first', async () => {
  const chats = overlay([{id: 'a', name: 'Old'}]), first = asked(), second = asked();
  const one = chats.atOnce(rename('a', 'One'), first.promise), two = chats.atOnce(rename('a', 'Two'), second.promise);
  first.refuse(new Error('No.'));
  await assert.rejects(one);
  assert.equal(chats.shown[0].name, 'Two');
  second.refuse(new Error('No.'));
  await assert.rejects(two);
  assert.equal(chats.shown[0].name, 'Old');
});

test('a change the engine took holds, with what it answered', async () => {
  const chats = overlay([{id: 'a', name: 'Old'}]);
  await chats.atOnce(rename('a', 'New'), Promise.resolve({id: 'a', name: 'New (2)'}), put);
  assert.deepEqual(chats.shown, [{id: 'a', name: 'New (2)'}]);
});

test('what was removed stays off the screen while the engine still lists it, and refused comes back in its place', async () => {
  const list = [{id: 'a'}, {id: 'b'}, {id: 'c'}], chats = overlay(list), answer = asked();
  const done = chats.atOnce(said => said.filter(item => item.id !== 'b'), answer.promise);
  chats.hear(said => put(said, {id: 'b', unread: 1}));
  assert.deepEqual(chats.shown.map(item => item.id), ['a', 'c']);
  answer.refuse(new Error('No.'));
  await assert.rejects(done);
  assert.deepEqual(chats.shown.map(item => item.id), ['a', 'b', 'c']);
});

test('kept gives back the same objects for what did not change, wherever they moved', () => {
  const last = {chats: [{id: 'a', tags: ['x']}, {id: 'b', tags: []}], version: '1'};
  assert.equal(kept(last, structuredClone(last)), last);
  const next = kept(last, {chats: [{id: 'b', tags: []}, {id: 'a', tags: ['y']}], version: '1'});
  assert.equal(next.chats[0], last.chats[1]);
  assert.deepEqual(next.chats[1], {id: 'a', tags: ['y']});
  // A field that is gone, or is there now, is a change.
  assert.deepEqual(kept({a: 1, b: undefined}, {a: 1}), {a: 1});
  assert.deepEqual(kept({a: 1}, {a: 1, b: 2}), {a: 1, b: 2});
  // What is not plain JSON is never taken for the same.
  const chats = new Map([['a', 1]]);
  assert.equal(kept({chats: new Map()}, {chats}).chats, chats);
});

test('reorderByIds sorts known ids first and keeps unknown items at the end', () => {
  const list = [{id: 'a'}, {id: 'b'}, {id: 'c'}, {id: 'd'}];
  assert.deepEqual(reorderByIds(list, ['c', 'a']).map(item => item.id), ['c', 'a', 'b', 'd']);
});
