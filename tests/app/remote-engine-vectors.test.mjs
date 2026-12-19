import test from 'node:test';
import assert from 'node:assert/strict';
import {readFileSync} from 'node:fs';
import {initiator, initiatorPhrase} from '../../packages/app/src/remote/noise.ts';
import {claimOf, devicePublic, sessionPublic, sign} from '../../packages/app/src/remote/keys.ts';
import {chunksOf} from '../../packages/app/src/remote/chunks.ts';
import {concat, fromBase64url, toBase64url, utf8} from '../../packages/app/src/remote/bytes.ts';
import {parsePhrase} from '../../packages/app/src/remote/phrase.ts';

// The engine's own vectors (crates/umbratic-engine/src/remote/noise.rs): the phone must make the same bytes.
const vectors = JSON.parse(readFileSync(new URL('./remote-vectors.json', import.meta.url), 'utf8'));
const b = text => fromBase64url(text);
const NO_AD = new Uint8Array(0);

test('the claim the phone sends is the engine\'s', () => {
  assert.equal(toBase64url(claimOf(b(vectors.claim.secret))), vectors.claim.claim);
});

test('the 16-word pairing phrases decode identically to the engine', () => {
  const ts = parsePhrase(vectors.phrases.tailscale.phrase, false);
  assert.equal(ts.ok, true);
  if (ts.ok) {
    assert.equal(ts.value.kind, 'tailscale');
    if (ts.value.kind === 'tailscale') {
      assert.equal(ts.value.relay, vectors.phrases.tailscale.relay);
      assert.equal(ts.value.pairingId, vectors.phrases.tailscale.pairingId);
      assert.equal(toBase64url(ts.value.secret), vectors.phrases.tailscale.secret);
    }
  }
  const relay = parsePhrase(vectors.phrases.relay.phrase, false);
  assert.equal(relay.ok, true);
  if (relay.ok) {
    assert.equal(relay.value.kind, 'relay');
    assert.equal(relay.value.pairingId, vectors.phrases.relay.pairingId);
    assert.equal(toBase64url(relay.value.secret), vectors.phrases.relay.secret);
  }
});

test('the phone signs the relay\'s challenge as the engine expects', () => {
  const {devicePrivate, devicePublic: expected, signature, text} = vectors.signature;
  assert.equal(toBase64url(devicePublic(b(devicePrivate))), expected);
  assert.equal(toBase64url(sign(b(devicePrivate), utf8(text))), signature);
});

for (const vector of vectors.handshakes) {
  test(`${vector.protocol}: the phone's frames are the engine's, both ways`, () => {
    assert.equal(toBase64url(sessionPublic(b(vector.phoneStatic))), vector.phoneStaticPublic);
    assert.equal(toBase64url(sessionPublic(b(vector.computerStatic))), vector.computerStaticPublic);
    const isPhrase = vector.protocol === 'Noise_XXpsk0_25519_AESGCM_SHA256';
    const phone = isPhrase
      ? initiatorPhrase({prologue: utf8(vector.prologue), s: b(vector.phoneStatic), e: b(vector.phoneEphemeral), psk: b(vector.psk)})
      : initiator({prologue: utf8(vector.prologue), s: b(vector.phoneStatic), rs: b(vector.computerStaticPublic),
          e: b(vector.phoneEphemeral), psk: vector.psk ? b(vector.psk) : null});
    const one = concat(Uint8Array.of(vector.kind), phone.writeMessage(utf8(vector.payload1)));
    assert.equal(toBase64url(one), vector.frame1);
    const two = b(vector.frame2);
    assert.equal(two[0], isPhrase ? 6 : 3);
    assert.equal(new TextDecoder().decode(phone.readMessage(two.subarray(1))), vector.payload2);
    if (isPhrase) {
      assert.equal(toBase64url(phone.remoteStatic), vector.computerStaticPublic);
      const three = concat(Uint8Array.of(7), phone.writeMessage(new Uint8Array(0)));
      assert.equal(toBase64url(three), vector.frame3);
    }
    const {send, receive} = phone.split();
    for (const step of vector.transport) {
      const frame = b(step.frame);
      assert.equal(frame[0], 4);
      if (step.from === 'phone') {
        const [chunk] = chunksOf(utf8(step.plaintext));
        assert.equal(toBase64url(concat(Uint8Array.of(4), send.encryptWithAd(NO_AD, chunk))), step.frame);
      } else {
        const opened = receive.decryptWithAd(NO_AD, frame.subarray(1));
        assert.equal(opened[0], 1);
        assert.equal(new TextDecoder().decode(opened.subarray(1)), step.plaintext);
      }
    }
  });
}
