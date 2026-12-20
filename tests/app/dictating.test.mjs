import assert from 'node:assert/strict';
import test from 'node:test';
import {dictating, finishDictating, onDictated, startDictating, stopDictating} from '../../packages/app/src/dictating.ts';
import {draftOf, keepDraft} from '../../packages/app/src/drafts.ts';

/** The model as the message box has it: `say` tells what it heard so far, `stop` gives all of it. */
function model() {
  const heard = new Set();
  let id = 0;
  const speech = {
    start: () => Promise.resolve(++id),
    stop: () => Promise.resolve('Hello there, world.'),
    listen: fn => { heard.add(fn); return () => heard.delete(fn); },
  };
  const say = (text, done = false) => heard.forEach(fn => fn({id, text, loading: false, done}));
  return {speech, say};
}

const tick = () => new Promise(resolve => setTimeout(resolve, 0));

test('dictation goes on in the chat it began in while another is open, and ends from anywhere with its last words', async () => {
  const {speech, say} = model();
  keepDraft('a', 'Note:');
  const wrote = [];
  const off = onDictated((id, text) => wrote.push([id, text]));
  startDictating(speech, 'a');
  assert.deepEqual(dictating(), {channelId: 'a', starting: true, loading: false});
  await tick();
  assert.equal(dictating()?.starting, false);
  // Another chat is opened: its draft is not touched, the first one's grows.
  keepDraft('b', 'Other');
  say('Hello');
  say('Hello there');
  assert.equal(draftOf('a'), 'Note: Hello there');
  assert.equal(draftOf('b'), 'Other');
  // A second start while one goes does nothing.
  startDictating(speech, 'b');
  assert.equal(dictating()?.channelId, 'a');
  finishDictating();
  await tick();
  assert.equal(dictating(), null);
  assert.equal(draftOf('a'), 'Note: Hello there, world.');
  assert.deepEqual(wrote.at(-1), ['a', 'Note: Hello there, world.']);
  off();
  stopDictating();
  keepDraft('a', '');
  keepDraft('b', '');
});

test('stopped before the microphone opened, it closes it again and writes nothing', async () => {
  const {speech} = model();
  let closed = 0;
  speech.stop = () => { closed++; return Promise.resolve(''); };
  startDictating(speech, 'c');
  stopDictating();
  await tick();
  assert.equal(dictating(), null);
  assert.equal(closed, 1);
  assert.equal(draftOf('c'), '');
});
