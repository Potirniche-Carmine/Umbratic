import test from 'node:test';
import assert from 'node:assert/strict';
import {MOST_SENT, pieces, sendDictation} from '../../packages/app/src/phone/sending.ts';

/** A microphone that hears `per` bytes of sound each time it is asked, and a computer that writes how much it was sent. */
function phone({per = 'AAAAAAAA', fail = null, stopsAt = null} = {}) {
  const sent = [];
  let total = 0;
  let open = true;
  const feed = async (id, audio, end) => {
    sent.push({id, audio, end});
    if (fail && sent.length === fail) throw new Error("Dictation's model could not write what it heard.");
    total += audio.length;
    const done = end || (stopsAt !== null && sent.length >= stopsAt);
    return {id: id ?? 7, text: `${total} heard.`, loading: false, done, error: null};
  };
  return {
    sent,
    isOpen: () => open,
    take: async () => per,
    rest: async () => { open = false; return 'BBBBBBBB'; },
    feed,
  };
}

const until = async (check) => {
  for (let i = 0; i < 500 && !check(); i++) await new Promise(resolve => setTimeout(resolve, 2));
  assert.ok(check());
};

test('a phone sends what it hears as it records, and is told the words so far each time', async () => {
  const mic = phone();
  const heard = [];
  const sending = sendDictation({...mic, heard: said => heard.push(said.text), every: 1});
  await until(() => heard.length >= 3);
  // The first piece starts a dictation; the rest carry its number. None is the last until it is stopped.
  assert.equal(mic.sent[0].id, null);
  assert.ok(mic.sent.slice(1).every(piece => piece.id === 7 && !piece.end));
  assert.deepEqual(heard.slice(0, 3), ['8 heard.', '16 heard.', '24 heard.']);
  sending.finish();
  const all = await sending.done;
  // Stopped, the microphone closes and its last sound goes as the end; all the words are the answer.
  assert.equal(mic.isOpen(), false);
  const last = mic.sent.at(-1);
  assert.deepEqual([last.audio, last.end], ['BBBBBBBB', true]);
  assert.equal(all, `${mic.sent.reduce((sum, piece) => sum + piece.audio.length, 0)} heard.`);
});

test('stopped before anything was sent, all of it goes at once', async () => {
  const mic = phone();
  const sending = sendDictation({...mic, heard: () => assert.fail('nothing heard yet'), every: 1000});
  sending.finish();
  assert.equal(await sending.done, '8 heard.');
  assert.deepEqual(mic.sent, [{id: null, audio: 'BBBBBBBB', end: true}]);
});

test('why the computer could not write is the end of it, and cancelling drops the words', async () => {
  const failing = phone({fail: 2});
  const sending = sendDictation({...failing, heard: () => undefined, every: 1});
  await assert.rejects(sending.done, /could not write what it heard/);

  const mic = phone();
  const cancelled = sendDictation({...mic, heard: () => undefined, every: 1});
  await until(() => mic.sent.length >= 1);
  cancelled.cancel();
  assert.equal(await cancelled.done, '');
  const count = mic.sent.length;
  await new Promise(resolve => setTimeout(resolve, 20));
  assert.equal(mic.sent.length, count);
});

test('a dictation the computer ended closes the microphone with its words', async () => {
  const mic = phone({stopsAt: 2});
  const sending = sendDictation({...mic, heard: () => undefined, every: 1});
  assert.equal(await sending.done, '16 heard.');
  assert.equal(mic.isOpen(), false);
});

test('sound that waited on a slow link goes in pieces of whole samples', async () => {
  assert.equal(MOST_SENT % 8, 0);
  assert.deepEqual(pieces(''), ['']);
  assert.deepEqual(pieces('AAAAAAAABBBBBBBBCC', 8), ['AAAAAAAA', 'BBBBBBBB', 'CC']);
  // Five minutes of 16 kHz 16-bit sound, as base64, is sent in pieces the link carries, and only the last is the end.
  const long = 'A'.repeat(Math.ceil(5 * 60 * 16000 * 2 / 3) * 4);
  const mic = {...phone(), rest: async () => long};
  const sending = sendDictation({...mic, heard: () => undefined, every: 1000});
  sending.finish();
  await sending.done;
  assert.ok(mic.sent.length > 1 && mic.sent.every(piece => piece.audio.length <= MOST_SENT));
  assert.deepEqual(mic.sent.map(piece => piece.end), mic.sent.map((_, index) => index === mic.sent.length - 1));
  assert.equal(mic.sent.map(piece => piece.audio).join(''), long);
});
