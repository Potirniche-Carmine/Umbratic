import assert from 'node:assert/strict';
import test from 'node:test';
import {keepNotes, keepSpeeds, listenNotes, listenSpeed, listenStream, noteOf, speedOf, streamOf, tellNote, tellSpeed, tellStream} from '../../packages/app/src/notes.ts';

test('what an agent says it is doing is kept in its own words, and gone when it stops', () => {
  let heard = 0;
  const stop = listenNotes(() => { heard++; });
  tellNote('w1', {handle: 'lead', working: true, note: 'Show uncommitted diff and recent history'});
  assert.equal(noteOf('w1', 'lead'), 'Show uncommitted diff and recent history');
  assert.equal(heard, 1);
  // The same note again is no news, and another channel's lead is another agent.
  tellNote('w1', {handle: 'lead', working: true, note: 'Show uncommitted diff and recent history'});
  assert.equal(heard, 1);
  assert.equal(noteOf('w2', 'lead'), '');
  assert.equal(noteOf(null, 'lead'), '');
  // An agent that is not at work is doing nothing, whatever its last note was.
  tellNote('w1', {handle: 'lead', working: false, note: 'Writing'});
  assert.equal(noteOf('w1', 'lead'), '');
  assert.equal(heard, 2);
  // Opening a channel replaces what was kept of it with what the engine says of it now.
  tellNote('w1', {handle: 'worker-1', working: true, note: 'Running npm test'});
  tellNote('w2', {handle: 'lead', working: true, note: 'Thinking'});
  keepNotes('w1', [{handle: 'reviewer', working: true, note: 'Reading a.rs'}, {handle: 'lead', working: false, note: ''}]);
  assert.deepEqual([noteOf('w1', 'worker-1'), noteOf('w1', 'reviewer'), noteOf('w1', 'lead'), noteOf('w2', 'lead')], ['', 'Reading a.rs', '', 'Thinking']);
  stop();
  const before = heard;
  tellNote('w2', {handle: 'lead', working: false, note: ''});
  assert.equal(heard, before);
});

test('live local-model speed is kept per agent, skips unchanged ticks, and clears when idle', () => {
  let leadHeard = 0;
  let workerHeard = 0;
  const offLead = listenSpeed('s1', 'lead', () => { leadHeard++; });
  const offWorker = listenSpeed('s1', 'worker-1', () => { workerHeard++; });
  tellSpeed('s1', {handle: 'lead', working: true, speed: 42});
  assert.equal(speedOf('s1', 'lead'), 42);
  assert.deepEqual([leadHeard, workerHeard], [1, 0]);
  tellSpeed('s1', {handle: 'lead', working: true, speed: 42});
  assert.equal(leadHeard, 1);
  tellSpeed('s1', {handle: 'lead', working: false, speed: 42});
  assert.equal(speedOf('s1', 'lead'), undefined);
  assert.equal(leadHeard, 2);
  keepSpeeds('s1', [{handle: 'worker-1', working: true, speed: 30}, {handle: 'lead', working: true, speed: 0}]);
  assert.equal(speedOf('s1', 'worker-1'), 30);
  assert.equal(speedOf('s1', 'lead'), undefined);
  assert.equal(workerHeard, 1);
  keepSpeeds('s1', []);
  assert.equal(speedOf('s1', 'worker-1'), undefined);
  assert.equal(workerHeard, 2);
  offLead();
  offWorker();
});

test('an answer being written is told once a frame, however fast it comes', async () => {
  let heard = 0;
  const stop = listenStream('w1', 'lead', () => { heard++; });
  for (let n = 1; n <= 20; n++) tellStream('w1', 'lead', 'word '.repeat(n));
  assert.equal(heard, 0);
  await new Promise(resolve => setTimeout(resolve, 40));
  assert.equal(heard, 1);
  assert.equal(streamOf('w1', 'lead'), 'word '.repeat(20));
  // The end is told at once.
  tellStream('w1', 'lead', '');
  assert.deepEqual([heard, streamOf('w1', 'lead')], [2, '']);
  stop();
});
