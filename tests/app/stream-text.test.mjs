import test from 'node:test';
import assert from 'node:assert/strict';
import {StreamTexts} from '../../packages/app/src/streamText.ts';
import {coalesceEvents} from '../../packages/app/src/engine.ts';

test('StreamTexts rebuilds whole texts from whole and UTF-16 delta events including emoji', () => {
  const streams = new StreamTexts();
  assert.deepEqual(streams.take({channelId: 'c1', handle: 'lead', text: 'hi 😀'}), {
    ok: true,
    event: {channelId: 'c1', handle: 'lead', text: 'hi 😀'},
  });
  // "hi 😀" has UTF-16 length 5 (3 ASCII + 2 surrogate code units).
  assert.deepEqual(streams.take({channelId: 'c1', handle: 'lead', at: 5, add: ' world'}), {
    ok: true,
    event: {channelId: 'c1', handle: 'lead', text: 'hi 😀 world'},
  });
  // Independent key stays isolated.
  assert.deepEqual(streams.take({channelId: 'c1', handle: 'worker-1', text: 'ok'}), {
    ok: true,
    event: {channelId: 'c1', handle: 'worker-1', text: 'ok'},
  });
  // Empty text clears the key.
  assert.deepEqual(streams.take({channelId: 'c1', handle: 'lead', text: ''}), {
    ok: true,
    event: {channelId: 'c1', handle: 'lead', text: ''},
  });
  // A delta against a cleared key with non-zero `at` signals mismatch.
  assert.deepEqual(streams.take({channelId: 'c1', handle: 'lead', at: 5, add: 'x'}), {
    ok: false,
    channelId: 'c1',
  });
  // Reset drops all held keys.
  streams.reset();
  assert.deepEqual(streams.take({channelId: 'c1', handle: 'worker-1', at: 2, add: '!'}), {
    ok: false,
    channelId: 'c1',
  });
  // Malformed payloads are ignored.
  assert.equal(streams.take(null), null);
  assert.equal(streams.take({channelId: 'c1', handle: 'lead'}), null);
});

test('coalesceEvents keeps only the newest latest-state event per key while preserving order', () => {
  const out = coalesceEvents([
    {event: 'stream', data: {channelId: 'c1', handle: 'lead', text: 'a'}},
    {event: 'message', data: {id: 'm1'}},
    {event: 'stream', data: {channelId: 'c1', handle: 'lead', text: 'ab'}},
    {event: 'stream', data: {channelId: 'c1', handle: 'worker-1', text: 'w1'}},
    {event: 'snapshot', data: {v: 1}},
    {event: 'snapshot', data: {v: 2}},
  ]);
  assert.deepEqual(out, [
    {event: 'message', data: {id: 'm1'}},
    {event: 'stream', data: {channelId: 'c1', handle: 'lead', text: 'ab'}},
    {event: 'stream', data: {channelId: 'c1', handle: 'worker-1', text: 'w1'}},
    {event: 'snapshot', data: {v: 2}},
  ]);
});
