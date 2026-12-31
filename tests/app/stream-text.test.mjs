import test from 'node:test';
import assert from 'node:assert/strict';
import {EventInbox} from '../../packages/app/src/eventInbox.ts';
import {StreamTexts} from '../../packages/app/src/streamText.ts';

const lead = {channelId: 'c1', handle: 'lead'}, worker = {channelId: 'c1', handle: 'worker-1'};

test('StreamTexts rebuilds whole texts from whole and UTF-16 delta events including emoji', () => {
  const streams = new StreamTexts();
  assert.deepEqual(streams.take({...lead, text: 'hi 😀'}), {...lead, text: 'hi 😀'});
  // "hi 😀" has UTF-16 length 5 (3 ASCII + 2 surrogate code units).
  assert.deepEqual(streams.take({...lead, at: 5, add: ' world'}), {...lead, text: 'hi 😀 world'});
  assert.deepEqual(streams.take({...worker, text: 'ok'}), {...worker, text: 'ok'}, 'each agent has its own');
  assert.deepEqual(streams.take({...lead, text: ''}), {...lead, text: ''});
  assert.equal(streams.take({...lead, at: 5, add: 'x'}), null, 'nothing is held after an empty text');
  streams.reset();
  assert.equal(streams.take({...worker, at: 2, add: '!'}), null, 'nor after a reset');
});

/** An inbox whose clock runs when told, and what it said in order. */
function inbox(resync = async () => undefined) {
  const told = []; let due = null;
  const box = new EventInbox(run => { due = run; return () => { due = null; }; }, resync);
  for (const event of ['stream', 'message', 'snapshot', 'step']) box.on(event, data => told.push([event, data]));
  return {box, told, tick: () => due?.()};
}

test('a batch keeps only the newest of what replaces itself, in order', () => {
  const {box, told, tick} = inbox();
  const step = {event: 'step', data: {id: 's1'}};
  for (const pushed of [
    {event: 'stream', data: {...lead, text: 'a'}}, step, {event: 'stream', data: {...lead, at: 1, add: 'b'}}, step,
    {event: 'stream', data: {...worker, text: 'w1'}}, {event: 'snapshot', data: {v: 1}}, {event: 'snapshot', data: {v: 2}},
  ]) box.take(pushed);
  assert.deepEqual(told, []);
  tick();
  assert.deepEqual(told, [['step', {id: 's1'}], ['stream', {...lead, text: 'ab'}], ['step', {id: 's1'}], ['stream', {...worker, text: 'w1'}], ['snapshot', {v: 2}]]);
});

test('a message is told at once, after what came before it', () => {
  const {box, told} = inbox();
  box.take({event: 'snapshot', data: {v: 1}});
  box.take({event: 'message', data: {id: 'm1'}});
  assert.deepEqual(told.map(([event]) => event), ['snapshot', 'message']);
});

test('a gap in a stream asks for the chat again, once; falling behind drops what waits', () => {
  const asked = [], {box, told, tick} = inbox(async id => { asked.push(id); });
  let behind = 0; box.onBehind(() => behind++);
  box.take({event: 'stream', data: {...lead, at: 9, add: 'x'}});
  box.take({event: 'stream', data: {...worker, at: 9, add: 'x'}});
  assert.deepEqual(asked, ['c1']);
  box.take({event: 'snapshot', data: {v: 1}});
  box.take({event: 'behind'});
  tick();
  assert.equal(behind, 1);
  assert.deepEqual(told, []);
});
