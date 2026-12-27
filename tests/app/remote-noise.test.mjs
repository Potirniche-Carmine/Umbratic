import test from 'node:test';
import assert from 'node:assert/strict';
import {readFileSync} from 'node:fs';
import {initiator, responder} from '../../packages/app/src/remote/noise.ts';
import {claimOf, devicePublic, sessionPublic, sign, verify} from '../../packages/app/src/remote/keys.ts';
import {decodeUtf8, encodeUtf8, fromBase64url, toBase64url, utf8} from '../../packages/app/src/remote/bytes.ts';
import {randomBytes, setRandomSource} from '../../packages/app/src/remote/random.ts';

// Published vectors: cacophony's, the two protocols remote control uses (see "source" in the file).
const {source, vectors} = JSON.parse(readFileSync(new URL('./noise-vectors.json', import.meta.url), 'utf8'));
const hex = text => Uint8Array.from(Buffer.from(text, 'hex'));
const toHex = bytes => Buffer.from(bytes).toString('hex');

test('the vectors are the published ones for IK and IKpsk2', () => {
  assert.match(source, /cacophony/);
  assert.deepEqual(vectors.map(v => v.protocol_name).sort(), ['Noise_IK_25519_AESGCM_SHA256', 'Noise_IKpsk2_25519_AESGCM_SHA256']);
});

for (const vector of vectors) {
  test(`${vector.protocol_name} matches every published message and the handshake hash`, () => {
    const psk = vector.init_psks?.[0];
    const i = initiator({prologue: hex(vector.init_prologue), s: hex(vector.init_static), rs: hex(vector.init_remote_static),
      e: hex(vector.init_ephemeral), psk: psk ? hex(psk) : null});
    const r = responder({prologue: hex(vector.resp_prologue), s: hex(vector.resp_static), e: hex(vector.resp_ephemeral),
      psk: vector.resp_psks?.[0] ? hex(vector.resp_psks[0]) : null});
    const [m1, m2, ...rest] = vector.messages;
    const one = i.writeMessage(hex(m1.payload));
    assert.equal(toHex(one), m1.ciphertext);
    assert.equal(toHex(r.readMessage(one)), m1.payload);
    assert.equal(toHex(r.remoteStatic), toHex(devicePublicX(vector.init_static)));
    const two = r.writeMessage(hex(m2.payload));
    assert.equal(toHex(two), m2.ciphertext);
    assert.equal(toHex(i.readMessage(two)), m2.payload);
    assert.equal(toHex(i.hash), vector.handshake_hash);
    assert.equal(toHex(r.hash), vector.handshake_hash);
    const a = i.split(), b = r.split();
    // After the handshake the messages alternate: initiator, responder, initiator, ...
    rest.forEach((message, index) => {
      const [from, to] = index % 2 === 0 ? [a, b] : [b, a];
      const sealed = from.send.encryptWithAd(new Uint8Array(0), hex(message.payload));
      assert.equal(toHex(sealed), message.ciphertext);
      assert.equal(toHex(to.receive.decryptWithAd(new Uint8Array(0), sealed)), message.payload);
    });
  });
}

function devicePublicX(secretHex) { return sessionPublic(hex(secretHex)); }

test('a round trip with fresh keys, with and without a psk, and tampering refused', () => {
  for (const psk of [null, randomBytes(32)]) {
    const is = randomBytes(32), rsSecret = randomBytes(32);
    const prologue = utf8('umbratic-remote-v1\nabc');
    const i = initiator({prologue, s: is, rs: sessionPublic(rsSecret), psk});
    const r = responder({prologue, s: rsSecret, psk});
    const one = i.writeMessage(utf8('{"v":1}'));
    assert.equal(decodeUtf8(r.readMessage(one)), '{"v":1}');
    assert.deepEqual(r.remoteStatic, sessionPublic(is));
    const two = r.writeMessage(utf8('hi'));
    const bad = Uint8Array.from(two); bad[40] ^= 1;
    const copy = initiator({prologue, s: is, rs: sessionPublic(rsSecret), psk});
    assert.throws(() => copy.readMessage(bad));
    assert.equal(decodeUtf8(i.readMessage(two)), 'hi');
    const a = i.split(), b = r.split();
    const sealed = a.send.encryptWithAd(new Uint8Array(0), utf8('x'));
    const flipped = Uint8Array.from(sealed); flipped[0] ^= 1;
    assert.throws(() => b.receive.decryptWithAd(new Uint8Array(0), flipped));
    assert.equal(decodeUtf8(b.receive.decryptWithAd(new Uint8Array(0), sealed)), 'x');
  }
});

test('a wrong psk or prologue fails the handshake', () => {
  const rsSecret = randomBytes(32), is = randomBytes(32);
  const i = initiator({prologue: utf8('a'), s: is, rs: sessionPublic(rsSecret), psk: randomBytes(32)});
  const r = responder({prologue: utf8('a'), s: rsSecret, psk: randomBytes(32)});
  r.readMessage(i.writeMessage(new Uint8Array(0)));
  assert.throws(() => i.readMessage(r.writeMessage(new Uint8Array(0))));
  const j = initiator({prologue: utf8('a'), s: is, rs: sessionPublic(rsSecret)});
  const q = responder({prologue: utf8('b'), s: rsSecret});
  assert.throws(() => q.readMessage(j.writeMessage(new Uint8Array(0))));
});

test('base64url, UTF-8 by hand, claim and signatures', () => {
  for (const length of [0, 1, 2, 3, 16, 31, 32, 64]) {
    const bytes = randomBytes(length);
    const text = toBase64url(bytes);
    assert.equal(text, Buffer.from(bytes).toString('base64url'));
    assert.deepEqual(fromBase64url(text), bytes);
  }
  for (const bad of ['a', 'ab=', 'a+b/', 'ab c', 'AB', 'éa']) assert.equal(fromBase64url(bad), null, bad);
  const text = 'héllo \u{1f600} 世';
  assert.deepEqual(encodeUtf8(text), Uint8Array.from(Buffer.from(text, 'utf8')));
  assert.equal(decodeUtf8(Uint8Array.from(Buffer.from(text, 'utf8'))), text);
  assert.deepEqual(encodeUtf8('a\ud800b'), Uint8Array.from(Buffer.from('a�b', 'utf8')));
  for (const bad of [[0xff], [0xc0, 0x80], [0xe0, 0x80], [0xed, 0xa0, 0x80], [0xf4, 0x90, 0x80, 0x80], [0xe2, 0x82]]) {
    assert.throws(() => decodeUtf8(Uint8Array.from(bad)), String(bad));
  }
  // HKDF-SHA256(salt empty, ikm, info "umbratic relay claim", 32), checked with Node's own HKDF.
  const secret = hex('11'.repeat(32));
  return import('node:crypto').then(({hkdfSync}) => {
    assert.equal(toHex(claimOf(secret)), Buffer.from(hkdfSync('sha256', secret, new Uint8Array(0), 'umbratic relay claim', 32)).toString('hex'));
    const key = randomBytes(32);
    const message = utf8('umbratic-relay-v1\nid\nphone\nnonce');
    const signature = sign(key, message);
    assert.equal(signature.length, 64);
    assert.ok(verify(devicePublic(key), message, signature));
    assert.ok(!verify(devicePublic(key), utf8('other'), signature));
  });
});

test('async WebCrypto CipherState matches sync AES-GCM across large and pipelined payloads', async () => {
  const rsSecret = randomBytes(32), is = randomBytes(32);
  const prologue = utf8('umbratic-remote-v1\nasync-test');
  const i = initiator({prologue, s: is, rs: sessionPublic(rsSecret)});
  const r = responder({prologue, s: rsSecret});
  r.readMessage(i.writeMessage(new Uint8Array(0)));
  i.readMessage(r.writeMessage(new Uint8Array(0)));
  const a = i.split(), b = r.split();
  a.send.prepareSubtle();
  b.receive.prepareSubtle();
  const payloads = [utf8('hello'), new Uint8Array(24 * 1024).fill(0x5a), utf8('héllo world 😀'.repeat(1024))];
  // Pipeline multiple encryptions and decryptions concurrently while preserving strict Noise nonces.
  const sealed = await Promise.all(payloads.map(p => a.send.encryptWithAdAsync(new Uint8Array(0), p)));
  const opened = await Promise.all(sealed.map(c => b.receive.decryptWithAdAsync(new Uint8Array(0), c)));
  for (let idx = 0; idx < payloads.length; idx++) {
    assert.deepEqual(opened[idx], payloads[idx]);
  }
  // Cross-check async encrypt with sync decrypt on the reverse channel.
  const revPayload = utf8('cross-check '.repeat(1500));
  const revSealed = await b.send.encryptWithAdAsync(new Uint8Array(0), revPayload);
  assert.deepEqual(a.receive.decryptWithAd(new Uint8Array(0), revSealed), revPayload);
});

test('random bytes come from the source that is set, and never from nowhere', () => {
  setRandomSource(bytes => bytes.fill(7));
  assert.deepEqual(randomBytes(3), Uint8Array.of(7, 7, 7));
  setRandomSource(null);
  const original = Object.getOwnPropertyDescriptor(globalThis, 'crypto');
  Object.defineProperty(globalThis, 'crypto', {configurable: true, value: {}});
  try {
    assert.throws(() => randomBytes(32), /no secure random/);
  } finally {
    Object.defineProperty(globalThis, 'crypto', original);
  }
  assert.equal(randomBytes(32).length, 32);
});
