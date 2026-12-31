import assert from 'node:assert/strict';
import test from 'node:test';
import {BOARD, NOWHERE, step, visit, withoutGone} from '../../packages/app/src/place.ts';

const chat = chatId => ({kind: 'chat', chatId});
const notes = projectId => ({kind: 'notes', projectId});
const been = (...places) => places.reduce(visit, NOWHERE);

test('back and forward go through the places been to, and a new one forgets what was ahead', () => {
  const history = been(BOARD, chat('a'), notes('p'));
  const back = step(history, -1);
  assert.deepEqual(back.place, chat('a'));
  assert.deepEqual(step(back.history, 1).place, notes('p'));
  assert.equal(step(history, 1), null);
  assert.equal(step(step(back.history, -1).history, -1), null);
  assert.deepEqual(visit(back.history, chat('b')).places, [BOARD, chat('a'), chat('b')]);
});

test('the place on screen is not visited twice', () => {
  const history = been(BOARD, chat('a'));
  assert.equal(visit(history, chat('a')), history);
  const back = step(history, -1).history;
  assert.equal(visit(back, BOARD), back);
});

test('a removed chat leaves the history, with the same place beside itself once', () => {
  const history = been(chat('a'), chat('b'), chat('a'), notes('p'));
  const left = withoutGone(history, place => place.chatId !== 'b');
  assert.deepEqual(left, {places: [chat('a'), notes('p')], index: 1});
  assert.equal(withoutGone(history, () => true), history);
  assert.deepEqual(withoutGone(history, () => false), {places: [], index: -1});
});

test('fifty places are kept', () => {
  const history = been(...Array.from({length: 60}, (_, at) => chat(`${at}`)));
  assert.equal(history.places.length, 50);
  assert.equal(history.index, 49);
  assert.deepEqual(history.places[0], chat('10'));
});
