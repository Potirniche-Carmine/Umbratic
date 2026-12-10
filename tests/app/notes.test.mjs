import assert from 'node:assert/strict';
import test from 'node:test';
import {keepNotes, listenNotes, noteOf, tellNote} from '../../packages/app/src/notes.ts';

test('what an agent says it is doing is kept in its own words, and gone when it stops', () => {
  let heard = 0;
  const stop = listenNotes(() => { heard++; });
  tellNote('w1', {handle: 'lead', working: true, note: 'Show uncommitted diff and recent history'});
  assert.equal(noteOf('w1', 'lead'), 'Show uncommitted diff and recent history');
  assert.equal(heard, 1);
  // The same note again is no news, and another workstream's lead is another agent.
  tellNote('w1', {handle: 'lead', working: true, note: 'Show uncommitted diff and recent history'});
  assert.equal(heard, 1);
  assert.equal(noteOf('w2', 'lead'), '');
  assert.equal(noteOf(null, 'lead'), '');
  // An agent that is not at work is doing nothing, whatever its last note was.
  tellNote('w1', {handle: 'lead', working: false, note: 'Writing'});
  assert.equal(noteOf('w1', 'lead'), '');
  assert.equal(heard, 2);
  // Opening a workstream replaces what was kept of it with what the engine says of it now.
  tellNote('w1', {handle: 'worker-1', working: true, note: 'Running npm test'});
  tellNote('w2', {handle: 'lead', working: true, note: 'Thinking'});
  keepNotes('w1', [{handle: 'reviewer', working: true, note: 'Reading a.rs'}, {handle: 'lead', working: false, note: ''}]);
  assert.deepEqual([noteOf('w1', 'worker-1'), noteOf('w1', 'reviewer'), noteOf('w1', 'lead'), noteOf('w2', 'lead')], ['', 'Reading a.rs', '', 'Thinking']);
  stop();
  const before = heard;
  tellNote('w2', {handle: 'lead', working: false, note: ''});
  assert.equal(heard, before);
});
