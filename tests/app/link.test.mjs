import test from 'node:test';
import assert from 'node:assert/strict';
import {link} from '../../packages/app/src/link.ts';

// Shared deterministic vector verified identically by `crates/umbratic-engine/src/link.rs::tests::deterministic_wire_vector_matches_typescript_link`.
const KEY_HEX = '11'.repeat(32);
const INTERFACE_SALT_HEX = '22'.repeat(32);
const ENGINE_SALT_HEX = '33'.repeat(32);
const RUST_MEDIA_TOKEN = '7866ca48597d4f4561a1ff55834fd4e7344f2ee90dd56de3f363952ac0ea6775';
const RUST_ENGINE_FRAME_0 =
  '7a44d14041a57dc22379ec67f6ea73e98c8cd54972d979405ab9d806a7e7d9d92a6dc208439749dfb64bc308d2e14fd6f5e40a42961c3348760c508c0068e3aabb818ee0';

function withFixedRandom(byte, fn) {
  const original = globalThis.crypto;
  Object.defineProperty(globalThis, 'crypto', {
    configurable: true,
    value: {
      getRandomValues(target) {
        target.fill(byte);
        return target;
      },
    },
  });
  try {
    return fn();
  } finally {
    Object.defineProperty(globalThis, 'crypto', {configurable: true, value: original});
  }
}

test('link.ts opens the exact AES-256-GCM frame sealed by link.rs (cross-language parity)', () => {
  const session = withFixedRandom(0x22, () => link(KEY_HEX));
  assert.equal(session.opening, JSON.stringify({umbratic: 1, salt: INTERFACE_SALT_HEX}));
  assert.equal(session.mediaToken, RUST_MEDIA_TOKEN);
  assert.equal(session.hasMedia, false);
  assert.equal(session.begin(JSON.stringify({umbratic: 1, salt: ENGINE_SALT_HEX, media: true})), true);
  assert.equal(session.hasMedia, true);

  assert.deepEqual(session.open(RUST_ENGINE_FRAME_0), {event: 'message', data: 'héllo 🙂'});

  // Replaying frame 0 or sending tampered/garbage ciphertext must throw.
  assert.throws(() => session.open(RUST_ENGINE_FRAME_0));
  const tampered = (RUST_ENGINE_FRAME_0[0] === '0' ? '1' : '0') + RUST_ENGINE_FRAME_0.slice(1);
  assert.throws(() => session.open(tampered));
  assert.throws(() => session.open('not-hex'));
});

test('link.ts rejects invalid keys, bad handshakes, and sealing before begin()', () => {
  assert.throws(() => link(''));
  assert.throws(() => link('zz'.repeat(32)));
  assert.throws(() => link('11'.repeat(16)));

  const session = link(KEY_HEX);
  assert.throws(() => session.seal({id: 1}));
  assert.equal(session.begin('not-json'), false);
  assert.equal(session.begin(JSON.stringify({umbratic: 2, salt: ENGINE_SALT_HEX})), false);
  assert.equal(session.begin(JSON.stringify({umbratic: 1, salt: '00'})), false);

  // Wrong launch key cannot open Rust's frame.
  const wrong = withFixedRandom(0x22, () => link('44'.repeat(32)));
  assert.equal(wrong.begin(JSON.stringify({umbratic: 1, salt: ENGINE_SALT_HEX})), true);
  assert.throws(() => wrong.open(RUST_ENGINE_FRAME_0));
});
