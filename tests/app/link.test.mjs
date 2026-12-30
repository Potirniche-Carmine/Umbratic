import test from 'node:test';
import assert from 'node:assert/strict';
import {link, written} from '../../packages/app/src/link.ts';

// The same values as in `crates/umbratic-engine/src/link.rs`, `the_proofs_are_those_of_the_interface`.
const KEY = '11'.repeat(32), OURS = '22'.repeat(32), THEIRS = '33'.repeat(32);
const MEDIA_TOKEN = '7866ca48597d4f4561a1ff55834fd4e7344f2ee90dd56de3f363952ac0ea6775';
const FROM_ENGINE = '38a543aaf72702a2b023475bd7efdb42e93257c2294d9e9aa0c5fc0c0ec4bc34';
const FROM_INTERFACE = '581736cf3f1d6a484a27d28ea07d7b6172ff24751ca60a0bfaeccd313d3a1ac5';

function opened(key) {
  const original = globalThis.crypto;
  Object.defineProperty(globalThis, 'crypto', {configurable: true, value: {getRandomValues: bytes => bytes.fill(0x22)}});
  try { return link(key); } finally { Object.defineProperty(globalThis, 'crypto', {configurable: true, value: original}); }
}
const reply = change => JSON.stringify({umbratic: 2, salt: THEIRS, proof: FROM_ENGINE, ...change});

test('both ends prove they hold the key of this launch, as the engine works it out', () => {
  const session = opened(KEY);
  assert.equal(session.opening, JSON.stringify({umbratic: 2, salt: OURS}));
  assert.equal(session.mediaToken, MEDIA_TOKEN);
  assert.equal(session.begin(reply()), JSON.stringify({proof: FROM_INTERFACE}));
});

test('what is not the engine of this launch is told nothing', () => {
  assert.throws(() => link(''));
  assert.throws(() => link('zz'.repeat(32)));
  assert.throws(() => link('11'.repeat(16)));
  const session = opened(KEY);
  for (const wrong of ['not-json', 'null', reply({umbratic: 1}), reply({salt: '00'}), reply({proof: undefined}), reply({proof: FROM_INTERFACE}), reply({proof: FROM_ENGINE.slice(2)}), reply({salt: '44'.repeat(32)})]) {
    assert.equal(session.begin(wrong), null, wrong);
  }
  assert.equal(opened('44'.repeat(32)).begin(reply()), null);
});

test('a request is written as it is, but for half a character', () => {
  assert.equal(written({text: 'héllo 🙂'}), '{"text":"héllo 🙂"}');
  assert.deepEqual(JSON.parse(written({text: 'a\ud83d b', of: ['\ude42']})), {text: 'a\ufffd b', of: ['\ufffd']});
});
